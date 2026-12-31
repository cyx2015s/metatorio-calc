//! Direct edits to single production rows, their order and plan results.
use super::*;
use mechanism::Transport;
use metatorio_core::{IdWithQuality, mechanic::MechanicComponents};
use read::{ReadContent, ReadRow};

impl<'a> ReadRow<'a> {
    /// Install on a fresh, keyed entity.
    pub(super) fn put(self, w: &mut World, entity: Entity) {
        w.insert(entity, Enabled(self.enabled));
        if let Some(location) = self.location {
            w.insert(entity, location.clone());
        }
        self.content.install(w, entity);
    }

    /// The caller publishes order and quality counts after a successful
    /// initial edit, or once for a complete template or planning batch.
    pub(super) fn spawn(self, w: &mut World, parent: Entity, rev: u64) -> Entity {
        let entity = spawn_key(w, parent, self.id, rev);
        self.put(w, entity);
        entity
    }
}

impl ReadContent<'_> {
    fn install(self, w: &mut World, entity: Entity) {
        match self {
            ReadContent::Local(fields) => mechanism::write_components(w, entity, fields),
            ReadContent::Cargo(transport, item, platform) => {
                w.insert(entity, transport);
                w.insert(entity, mechanism::CargoPlatform(platform.clone()));
                w.insert(entity, mechanism::Item::new(item.clone()));
            }
        }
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
        new: crate::NewMechanic,
        picker: crate::validate::MechanicPicker,
    ) -> Result<Option<crate::validate::MechanicOptions>, RuntimeError> {
        if new.fields.is_empty() {
            crate::validate::validate_destination(
                Some(store),
                scope_key(self.w, self.id),
                location,
                new.kind,
            )?;
            let content = new
                .kind
                .initial()
                .ok_or(RuntimeError::UnsupportedMechanic)?;
            return picker.for_content(store, content);
        }
        self.inspect_template(store, location, new, |content| {
            picker.for_content(store, content)
        })?
    }

    /// Apply an insertion to private component columns. No document key,
    /// child link, quality count, change stamp or history entry is created.
    /// The callback cannot borrow the temporary entity beyond this call.
    pub fn inspect_template<T>(
        self,
        store: &PrototypeStore,
        location: Option<&Location>,
        new: crate::NewMechanic,
        inspect: impl FnOnce(ReadContent<'_>) -> T,
    ) -> Result<T, RuntimeError> {
        crate::validate::validate_initial(Some(store), scope_key(self.w, self.id), location, &new)?;
        let content = new
            .kind
            .initial()
            .ok_or(RuntimeError::UnsupportedMechanic)?;
        if new.fields.is_empty() {
            return Ok(inspect(content));
        }
        let mut trial = self.w.clone();
        let id = trial.spawn();
        if let Some(location) = location {
            trial.insert(id, location.clone());
        }
        content.install(&mut trial, id);
        // Zero is only a diagnostic address. There is no MechanicId or
        // owner link on the trial entity and no key in the returned data.
        consistency::configure(
            &mut trial,
            id,
            self.id,
            MechanicId(0),
            new.fields,
            Some(store),
        )?;
        Ok(inspect(read::content_reader(&trial)(id)))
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
                issues: crate::validate::configured_components(store, mechanic, new)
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
        let old = mechanism::query(self.w, id)
            .ok_or(RuntimeError::InvalidOperation("轨道货运没有本地生产配置"))?;
        crate::validate::validate_mechanic(store, &action)?;
        let mut trial = self.w.clone();
        consistency::apply_field(&mut trial, id, self.id, mechanic, action, Some(store))?;
        Ok(inspect(
            old,
            mechanism::query(&trial, id).expect("edited local roles"),
        ))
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
                let content = new
                    .kind
                    .initial()
                    .ok_or(RuntimeError::UnsupportedMechanic)?;
                // Replacing the payload preserves both endpoints. An explicit
                // SetPlatform in this same command can still move the far end.
                let content = match (before.content, content) {
                    (
                        ReadContent::Cargo(_, _, platform),
                        ReadContent::Cargo(direction, item, _),
                    ) => ReadContent::Cargo(direction, item, platform),
                    _ => content,
                };
                if matches!(content, ReadContent::Cargo(..)) {
                    let site = location
                        .as_ref()
                        .or(before.location)
                        .ok_or(RuntimeError::InvalidOperation("轨道货运必须指定地面地点"))?;
                    crate::validate::cargo_site(site)?;
                    crate::validate::validate_location(store, site)?;
                    if let Some(site) = location {
                        w.insert(id, site);
                    }
                } else if location.is_some() {
                    return Err(RuntimeError::InvalidOperation(
                        "替换本地机制时保留原地点，改动地点请使用 SetMechanicLocation",
                    ));
                }
                // Local and cargo templates share Item, but the role can
                // disappear entirely (e.g. orbital drop -> generator).
                match (before.content, content) {
                    (ReadContent::Local(_), ReadContent::Cargo(..)) => {
                        mechanism::clear_local(w, id)
                    }
                    (ReadContent::Cargo(..), ReadContent::Local(_)) => {
                        w.remove::<Transport>(id);
                        w.remove::<mechanism::CargoPlatform>(id);
                        w.remove::<mechanism::Item>(id);
                    }
                    _ => {}
                }
                content.install(w, id);
                consistency::configure(w, id, owner, mechanic, new.fields, store)?;
                let after = read::row_reader(w)(id);
                if let Some(store) = store
                    && let ReadContent::Local(row) = after.content
                    && row.process.is_none()
                {
                    mechanism::installation(store, w, owner, None, after.location)?;
                }
                if let ReadContent::Cargo(_, _, platform) = after.content {
                    metatorio_core::OrbitalLink {
                        ground: after.location.expect("validated cargo position"),
                        platform,
                    }
                    .check()
                    .map_err(RuntimeError::InvalidValue)?;
                }
                Ok(before.content != after.content || before.location != after.location)
            })?;
        Ok(Outcome::solve_if(changed, project, scope))
    }

    // An unresolved old process stays editable if its plugin is missing.
    fn check_process_site(
        &self,
        store: &PrototypeStore,
        owner: Entity,
        id: Entity,
        site: Option<&Location>,
    ) -> Result<(), RuntimeError> {
        let key = self
            .ecs()
            .get::<mechanism::Process>(id)
            .map(mechanism::Process::value);
        if key.is_none_or(|k| metatorio_core::Processes::active(store).by_key(k).is_some()) {
            mechanism::installation(store, self.ecs(), owner, key, site)?;
        }
        Ok(())
    }

    pub(in crate::state) fn set_location(
        &mut self,
        key: row::Key,
        location: Option<Location>,
        store: Option<&PrototypeStore>,
    ) -> Result<bool, RuntimeError> {
        let (owner, index, id) = self.row_owner(key)?;
        if let Some(platform) = self.ecs().get::<mechanism::CargoPlatform>(id) {
            metatorio_core::OrbitalLink {
                ground: location
                    .as_ref()
                    .ok_or(RuntimeError::InvalidOperation("轨道货运必须指定地面地点"))?,
                platform: &platform.0,
            }
            .check()
            .map_err(RuntimeError::InvalidValue)?;
        }
        if self.ecs().get::<Location>(id) == location.as_ref() {
            return Ok(false);
        }
        if let Some(store) = store
            && self.ecs().get::<Transport>(id).is_none()
        {
            self.check_process_site(store, owner, id, location.as_ref())?;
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
        if row.local().is_some() {
            self.check_process_site(store, owner, id, row.location)?;
        }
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
        if enabled && let Some(store) = store {
            self.check_active_row(store, scope, e)?;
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
        new: crate::NewMechanic,
        store: Option<&PrototypeStore>,
    ) -> Result<Outcome, RuntimeError> {
        let content = new
            .kind
            .initial()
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
