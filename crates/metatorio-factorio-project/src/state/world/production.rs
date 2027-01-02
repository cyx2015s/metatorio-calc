//! Direct edits to single production rows, their order and plan results.
use super::*;
use metatorio_core::{IdWithQuality, mechanic::MechanicComponents};
use read::ReadRow;

impl<'a> ReadRow<'a> {
    /// Install on a fresh, keyed entity.
    pub(super) fn put(self, w: &mut World, entity: Entity) {
        w.insert(entity, Enabled(self.enabled));
        if let Some(location) = self.location {
            w.insert(entity, location.clone());
        }
        mechanism::write_components(w, entity, self.content);
    }

    /// The caller publishes order and quality counts after a successful
    /// initial edit, or once for a complete template or planning batch.
    pub(super) fn spawn(self, w: &mut World, parent: Entity, rev: u64) -> Entity {
        let entity = spawn_key(w, parent, self.id, rev);
        self.put(w, entity);
        entity
    }
}

fn missing((project, scope, mechanic): row::Key) -> RuntimeError {
    RuntimeError::MechanicNotFound {
        project,
        scope,
        mechanic,
    }
}

/// Consequences of a single edit to a local row, including dependent repairs.
/// Describes the configuration, not overall production feasibility.
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, PartialEq, serde::Serialize)]
pub struct LocalEditPreview {
    /// Re-selecting the same machine can repair obsolete dependent slots.
    pub changed: bool,
    /// The resulting machine, only if the machine or its quality changed.
    pub machine: Option<IdWithQuality>,
    /// Number of modules removed from the machine's own slots.
    pub removed_modules: usize,
    pub cleared_fields: Vec<String>,
    /// The configuration check stops at the first conflict. Drafts may keep
    /// the conflicting fields until the user chooses their replacements.
    pub issues: Vec<String>,
}

impl read::ReadScope<'_> {
    /// A first picker sees the still-unbound layout. Every subsequent
    /// choice uses the real edit rules, including inferred equipment and
    /// its dependent inlets. Never resolve the same action in a client.
    pub fn template_options(
        self,
        store: &PrototypeStore,
        location: Option<&Location>,
        new: metatorio_factorio_catalog::preset::NewMechanic,
        picker: crate::validate::MechanicPicker,
    ) -> Result<Option<crate::validate::MechanicOptions>, RuntimeError> {
        if new.fields.is_empty() {
            crate::validate::validate_destination(Some(store), location, new.kind)?;
            let content = new
                .kind
                .defaults()
                .ok_or(RuntimeError::UnsupportedMechanic)?;
            return picker.options(store, content);
        }
        self.trial_template(store, location, new, |content| {
            // An item picker sees an empty slot, but the route must already
            // connect valid endpoints. No placeholder may reach a preview.
            if matches!(
                picker,
                crate::validate::MechanicPicker::Prototype(
                    metatorio_factorio_catalog::preset::PrototypeRole::Item
                )
            ) && let Some(key) = content.process
                && content.item.is_some_and(|item| item.id.is_empty())
            {
                let default = self.factory_environment().default_location();
                key.get(store)
                    .and_then(|mode| {
                        mode.check_instance(
                            store,
                            location.or(default.as_ref()),
                            content.machine,
                            content.item,
                            content.peer,
                        )
                    })
                    .map_err(RuntimeError::InvalidValue)?;
            } else {
                mechanism::check_instance(store, self.w, self.id, content, location)?;
            }
            picker.options(store, content)
        })
    }

    /// Apply an insertion to private component columns. No document key,
    /// child link, quality count, change stamp or history entry is created.
    /// The callback cannot borrow the temporary entity beyond this call.
    pub fn inspect_template<T>(
        self,
        store: &PrototypeStore,
        location: Option<&Location>,
        new: metatorio_factorio_catalog::preset::NewMechanic,
        inspect: impl FnOnce(MechanicComponents<'_>) -> T,
    ) -> Result<T, RuntimeError> {
        self.trial_template(store, location, new, |content| {
            mechanism::check_instance(store, self.w, self.id, content, location)?;
            Ok(inspect(content))
        })
    }

    fn trial_template<T>(
        self,
        store: &PrototypeStore,
        location: Option<&Location>,
        new: metatorio_factorio_catalog::preset::NewMechanic,
        inspect: impl FnOnce(MechanicComponents<'_>) -> Result<T, RuntimeError>,
    ) -> Result<T, RuntimeError> {
        crate::validate::validate_initial(Some(store), location, &new)?;
        let content = new
            .kind
            .defaults()
            .ok_or(RuntimeError::UnsupportedMechanic)?;
        if new.fields.is_empty() {
            return inspect(content);
        }
        let mut trial = self.w.clone();
        let id = trial.spawn();
        if let Some(location) = location {
            trial.insert(id, location.clone());
        }
        mechanism::write_components(&mut trial, id, content);
        // Zero is only a diagnostic address. There is no MechanicId or
        // owner link on the trial entity and no key in the returned data.
        consistency::populate(
            &mut trial,
            id,
            self.id,
            MechanicId(0),
            new.fields,
            Some(store),
        )?;
        let content = read::content_reader(&trial)(id);
        metatorio_factorio_model::validate::draft_components(store, MechanicId(0), content)?;
        inspect(content)
    }

    pub fn preview_local_edit(
        self,
        store: &PrototypeStore,
        mechanic: MechanicId,
        action: MechanicAction,
    ) -> Result<LocalEditPreview, RuntimeError> {
        let inherit = matches!(action, MechanicAction::Inherit(_));
        self.inspect_local_edit(store, mechanic, action, |old, new| {
            let slots = |row: MechanicComponents<'_>| row.modules.map_or(0, |v| v.modules.len());
            let mut cleared_fields = Vec::new();
            let mut cleared = |label: &str, was: bool, is: bool| {
                if was && !is {
                    cleared_fields.push(label.to_owned());
                }
            };
            let named = |v: Option<&String>| v.is_some_and(|s| !s.is_empty());
            if !inherit {
                cleared("工作流体", named(old.fluid), named(new.fluid));
            }
            cleared("设备", old.machine.is_some(), new.machine.is_some());
            cleared("运输物品", old.item.is_some(), new.item.is_some());
            cleared("对端地点", old.peer.is_some(), new.peer.is_some());
            cleared(
                "输入温度",
                old.input.copied().flatten().is_some(),
                new.input.copied().flatten().is_some(),
            );
            cleared(
                "输出温度",
                old.output.copied().flatten().is_some(),
                new.output.copied().flatten().is_some(),
            );
            cleared(
                "热网温度",
                old.heat.copied().flatten().is_some(),
                new.heat.copied().flatten().is_some(),
            );
            cleared(
                "燃料",
                old.references().fuel.is_some(),
                new.references().fuel.is_some(),
            );
            LocalEditPreview {
                changed: old != new,
                machine: new.machine.filter(|&v| Some(v) != old.machine).cloned(),
                removed_modules: slots(old).saturating_sub(slots(new)),
                cleared_fields,
                issues: metatorio_factorio_model::validate::configured_components(
                    store, mechanic, new,
                )
                .err()
                .map(|error| error.to_string())
                .into_iter()
                .collect(),
            }
        })
    }

    /// Inspect the local production row a single field edit would produce.
    /// Supply the catalog pinned alongside this frame. This uses the same
    /// dependent edits as a commit, without publishing or validating a whole
    /// solve. The caller must still use the original guard when submitting.
    pub fn inspect_local_edit<T>(
        self,
        store: &PrototypeStore,
        mechanic: MechanicId,
        action: MechanicAction,
        inspect: impl FnOnce(MechanicComponents<'_>, MechanicComponents<'_>) -> T,
    ) -> Result<T, RuntimeError> {
        let (_, id) = lookup(self.w, self.id, mechanic)
            .ok_or(RuntimeError::InvalidOperation("找不到要预览的机制"))?;
        let old = read::content_reader(self.w)(id);
        crate::validate::validate_mechanic(store, &action)?;
        let mut trial = self.w.clone();
        consistency::apply_field(&mut trial, id, self.id, mechanic, action, Some(store))?;
        Ok(inspect(old, read::content_reader(&trial)(id)))
    }
}

impl Edit<'_> {
    fn row_owner(&self, key: row::Key) -> Result<(Entity, usize, Entity), RuntimeError> {
        let owner = self.world.owner(key.0, Some(key.1))?;
        let (index, id) = lookup(self.ecs(), owner, key.2).ok_or_else(|| missing(key))?;
        Ok((owner, index, id))
    }

    pub(super) fn rows_changed(&mut self, owner: Entity, values: bool) {
        let w = &mut self.world.w;
        if values {
            invalidation(w, owner).solve = self.rev;
        }
        rows::reset_rows(w, owner);
        self.touch(owner);
    }

    /// Stamp the row and its scope once, after all dependent edits succeed.
    fn row_changed(&mut self, key: row::Key, owner: Entity, index: usize, id: Entity) {
        self.world.w.insert(id, Changed(self.rev));
        self.rows_changed(owner, true);
        self.row = Some((key.0, key.1, row::Row::Mechanic(index)));
    }

    // A single command edits a private branch of the committed row. Borrow
    // the old roles from that frame, even when replacing a whole local kind.
    pub(in crate::state) fn edit_production(
        &mut self,
        key: row::Key,
        edit: impl FnOnce(&mut World, Entity, Entity, &World) -> Result<bool, RuntimeError>,
    ) -> Result<bool, RuntimeError> {
        let (owner, index, id) = self.row_owner(key)?;
        if !edit(&mut self.world.w, id, owner, self.state.world())? {
            return Ok(false);
        }
        quality::change_row(self.state.world(), &mut self.world.w, owner, id);
        self.row_changed(key, owner, index, id);
        Ok(true)
    }

    /// Re-seed the same entity with the same template that insertion
    /// would use. Keep identity, order, enabled, site and third-party data.
    pub(in crate::state) fn replace_mechanic(
        &mut self,
        project: ProjectId,
        scope: FactoryId,
        replacement: crate::MechanicReplacement,
        store: Option<&PrototypeStore>,
    ) -> Result<Outcome, RuntimeError> {
        let crate::MechanicReplacement {
            mechanic,
            with: new,
            location,
        } = replacement;
        let changed =
            self.edit_production((project, scope, mechanic), |w, id, owner, previous| {
                let before = read::row_reader(previous)(id);
                if let Some(site) = location {
                    w.insert(id, site);
                }
                // A process selection installs its own set of roles. Keep the
                // old payload and endpoint available until it has done so.
                if new.kind != metatorio_core::mechanic::MechanicKind::Process
                    || before.content.process.is_none()
                {
                    let content = new
                        .kind
                        .defaults()
                        .ok_or(RuntimeError::UnsupportedMechanic)?;
                    mechanism::write_components(w, id, content);
                }
                consistency::configure(w, id, owner, mechanic, new.fields, store)?;
                let after = read::row_reader(w)(id);
                Ok(before.content != after.content || before.location != after.location)
            })?;
        Ok(Outcome::solve_if(changed, project, scope))
    }

    pub(in crate::state) fn set_location(
        &mut self,
        key: row::Key,
        location: Option<Location>,
        store: Option<&PrototypeStore>,
    ) -> Result<bool, RuntimeError> {
        let (owner, index, id) = self.row_owner(key)?;
        if self.ecs().get::<Location>(id) == location.as_ref() {
            return Ok(false);
        }
        if let Some(store) = store {
            let row = read::content_reader(self.ecs())(id);
            // A missing provider should not trap an old row at its former site.
            if row.process.is_none_or(|key| {
                metatorio_core::Processes::active(store)
                    .by_key(key)
                    .is_some()
            }) {
                mechanism::check_instance(store, self.ecs(), owner, row, location.as_ref())?;
            }
        }
        if let Some(location) = location {
            self.world.w.insert(id, location);
        } else {
            self.world.w.remove::<Location>(id);
        }
        self.row_changed(key, owner, index, id);
        Ok(true)
    }

    fn check_active_row(
        &self,
        store: &PrototypeStore,
        owner: Entity,
        id: Entity,
    ) -> Result<(), RuntimeError> {
        let row = read::row_reader(self.ecs())(id);
        mechanism::check_instance(store, self.ecs(), owner, row.content, row.location)?;
        crate::validate::check_profile_content(store, row)
    }

    pub(in crate::state) fn set_enabled(
        &mut self,
        key: row::Key,
        enabled: bool,
        store: Option<&PrototypeStore>,
    ) -> Result<bool, RuntimeError> {
        let (scope, index, e) = self.row_owner(key)?;
        if part::<Enabled>(self.ecs(), e).0 == enabled {
            return Ok(false);
        }
        if enabled {
            if let Some(store) = store {
                self.check_active_row(store, scope, e)?;
            } else if self.ecs().get::<mechanism::Process>(e).is_some() {
                return Err(RuntimeError::InvalidOperation("启用生产方式需要游戏数据"));
            }
        }
        self.world.w.insert(e, Enabled(enabled));
        self.row_changed(key, scope, index, e);
        Ok(true)
    }

    pub(in crate::state) fn duplicate_mechanic(
        &mut self,
        key: row::Key,
        store: Option<&PrototypeStore>,
    ) -> Result<MechanicId, RuntimeError> {
        let (owner, index, source) = self.row_owner(key)?;
        if part::<Enabled>(self.ecs(), source).0
            && let Some(store) = store
        {
            self.check_active_row(store, owner, source)?;
        }
        let next: MechanicId = self.allocate_id();
        let w = &mut self.world.w;
        let id = w
            .duplicate_group(&[source])
            .expect("live row")
            .get(source)
            .unwrap();
        w.insert(id, next);
        w.insert(id, Changed(self.rev));
        link::<MechanicId>(w, owner, id, Some(index + 1));
        quality::add_row(w, owner, id);
        self.rows_changed(owner, true);
        Ok(next)
    }

    pub(in crate::state) fn insert_mechanic(
        &mut self,
        p: ProjectId,
        s: FactoryId,
        location: Option<&Location>,
        new: metatorio_factorio_catalog::preset::NewMechanic,
        store: Option<&PrototypeStore>,
    ) -> Result<Outcome, RuntimeError> {
        let content = new
            .kind
            .defaults()
            .ok_or(RuntimeError::UnsupportedMechanic)?;
        let owner = self.world.owner(p, Some(s))?;
        let row = ReadRow {
            id: self.allocate_id(),
            enabled: true,
            location,
            content,
        };
        let w = &mut self.world.w;
        let id = row.spawn(w, owner, self.rev);
        consistency::configure(w, id, owner, row.id, new.fields, store)?;
        // Freeze and index only the final configuration. This is a structural
        // change, never a single-row patch against a nonexistent prior row.
        link::<MechanicId>(w, owner, id, None);
        quality::add_row(w, owner, id);
        self.rows_changed(owner, true);
        let mut outcome = Outcome::solve(p, s);
        outcome.created.mechanic(row.id);
        Ok(outcome)
    }

    pub(in crate::state) fn remove_mechanic(&mut self, key: row::Key) -> Result<(), RuntimeError> {
        let (owner, i, id) = self.row_owner(key)?;
        quality::remove_row(&mut self.world.w, owner, id);
        erase::<MechanicId>(&mut self.world.w, owner, i);
        self.rows_changed(owner, true);
        Ok(())
    }

    pub(in crate::state) fn move_mechanic(
        &mut self,
        key: row::Key,
        pos: usize,
    ) -> Result<bool, RuntimeError> {
        let (owner, i, _) = self.row_owner(key)?;
        let changed = move_child::<MechanicId>(&mut self.world.w, owner, i, pos);
        if changed {
            self.rows_changed(owner, false);
        }
        Ok(changed)
    }

    pub(in crate::state) fn set_mechanic_order(
        &mut self,
        project: ProjectId,
        scope: FactoryId,
        mechanics: Vec<MechanicId>,
    ) -> Result<bool, RuntimeError> {
        let owner = self.world.owner(project, Some(scope))?;
        if !reorder_all(&mut self.world.w, owner, mechanics, "机制", |id| {
            missing((project, scope, id))
        })? {
            return Ok(false);
        }
        self.rows_changed(owner, false);
        Ok(true)
    }

    pub(in crate::state) fn filter_rows(
        &mut self,
        p: ProjectId,
        target: FactoryId,
        apply: impl FnOnce(&mut Vec<(Entity, MechanicId)>),
    ) -> Result<(), RuntimeError> {
        let owner = self.world.owner(p, Some(target))?;
        let w = &mut self.world.w;
        let mut rows: Vec<_> = nodes::<MechanicId>(w, owner)
            .map(|e| (e, *part(w, e)))
            .collect();
        let len = rows.len();
        apply(&mut rows);
        let removed = len != rows.len();
        if removed {
            let keep = rows
                .iter()
                .map(|r| r.0)
                .collect::<std::collections::HashSet<_>>();
            let dead = nodes::<MechanicId>(w, owner)
                .filter(|id| !keep.contains(id))
                .collect::<Vec<_>>();
            for id in dead {
                assert!(w.despawn(id));
            }
        }
        set_order::<MechanicId>(w, owner, rows.into_iter().map(|v| v.0).collect());
        if removed {
            quality::rebuild(w, owner, true, false);
        }
        self.rows_changed(owner, removed);
        Ok(())
    }
}
