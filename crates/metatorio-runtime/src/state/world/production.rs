//! Direct edits to single production rows, their order and plan results.
use super::*;
use crate::document::{FrozenRows, UniverseMechanicEntry};
use mechanism::Transport;
use metatorio_core::{IdWithQuality, mechanic::MechanicComponents};
use read::{ReadContent, ReadRow};

impl<'a> ReadRow<'a> {
    pub(super) fn local_row(id: MechanicId, enabled: bool, fields: MechanicComponents<'a>) -> Self {
        Self {
            id,
            enabled,
            location: None,
            content: ReadContent::Local(fields),
        }
    }

    /// Install on a fresh, keyed entity. A local row and a shipment
    /// cannot replace one another during subsequent edits.
    pub(super) fn put(self, w: &mut World, entity: Entity) {
        w.insert(entity, Enabled(self.enabled));
        if let Some(location) = self.location {
            w.insert(entity, location.clone());
        }
        match self.content {
            ReadContent::Local(fields) => mechanism::write_components(w, entity, fields),
            ReadContent::RocketExport(item) => {
                w.insert(entity, Transport::RocketExport);
                w.insert(entity, mechanism::Item::new(item.clone()));
            }
            ReadContent::OrbitalDrop(item) => {
                w.insert(entity, Transport::OrbitalDrop);
                w.insert(entity, mechanism::Item::new(item.clone()));
            }
        }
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

    pub(super) fn rows_changed(&mut self, target: AnalysisScope, owner: Entity, values: bool) {
        let w = &mut self.world.w;
        if values {
            invalidation(w, owner).solve = self.rev;
        }
        match target {
            AnalysisScope::Factory(_) => {
                w.insert(owner, FrozenRows::<MechanicEntry>::default());
            }
            AnalysisScope::Universe(_) => {
                w.insert(owner, FrozenRows::<UniverseMechanicEntry>::default());
            }
        }
        self.touch(owner);
    }

    /// Stamp the row and its scope once, after all dependent edits succeed.
    fn row_changed(&mut self, key: row::Key, owner: Entity, index: usize, id: Entity) {
        self.world.w.insert(id, Changed(self.rev));
        self.rows_changed(key.1, owner, true);
        self.row = Some((key.0, key.1, row::Row::Mechanic(index)));
    }

    // A single command edits a private branch of the committed row. Borrow
    // the old roles from that frame, even when replacing a whole local kind.
    pub(in crate::state) fn edit_production(
        &mut self,
        key: row::Key,
        edit: impl FnOnce(
            &mut World,
            Entity,
            Entity,
            Option<MechanicComponents<'_>>,
        ) -> Result<bool, RuntimeError>,
    ) -> Result<bool, RuntimeError> {
        let (owner, index, id) = self.row_owner(key)?;
        let previous = self.state.production(id);
        if !edit(&mut self.world.w, id, owner, previous)? {
            return Ok(false);
        }
        quality::change_row(self.state.world(), &mut self.world.w, owner, id);
        self.row_changed(key, owner, index, id);
        Ok(true)
    }

    pub(in crate::state) fn set_location(
        &mut self,
        key: row::Key,
        location: Location,
    ) -> Result<bool, RuntimeError> {
        let (owner, index, id) = self.row_owner(key)?;
        if matches!(location, Location::Space) && self.ecs().get::<Transport>(id).is_some() {
            return Err(RuntimeError::InvalidValue(
                "轨道货运的地点必须是星球".into(),
            ));
        }
        if part::<Location>(self.ecs(), id) == &location {
            return Ok(false);
        }
        self.world.w.insert(id, location);
        self.row_changed(key, owner, index, id);
        Ok(true)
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
            crate::validate::check_profile_content(
                store,
                read::ReadScope::at(&self.world, scope).row(index),
            )?;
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
            crate::validate::check_profile_content(
                store,
                read::ReadScope::at(&self.world, owner).row(index),
            )?;
        }
        // Ordinary clones follow the source. Located clones append.
        let at = matches!(key.1, AnalysisScope::Factory(_)).then_some(index + 1);
        let next: MechanicId = self.allocate_id();
        let w = &mut self.world.w;
        let id = w
            .duplicate_group(&[source])
            .expect("live row")
            .get(source)
            .unwrap();
        w.insert(id, next);
        w.insert(id, Changed(self.rev));
        link::<MechanicId>(w, owner, id, at);
        quality::add_row(w, owner, id);
        self.rows_changed(key.1, owner, true);
        Ok(next)
    }

    pub(in crate::state) fn add_local(
        &mut self,
        p: ProjectId,
        s: AnalysisScope,
        location: Option<&Location>,
        new: crate::NewMechanic,
        store: Option<&PrototypeStore>,
    ) -> Result<Outcome, RuntimeError> {
        let fields = new
            .kind
            .defaults()
            .ok_or(RuntimeError::UnsupportedMechanic)?;
        self.insert_mechanic(
            p,
            s,
            location,
            ReadContent::Local(fields),
            new.fields,
            store,
        )
    }

    pub(in crate::state) fn insert_mechanic(
        &mut self,
        p: ProjectId,
        s: AnalysisScope,
        location: Option<&Location>,
        content: ReadContent<'_>,
        fields: Vec<MechanicAction>,
        store: Option<&PrototypeStore>,
    ) -> Result<Outcome, RuntimeError> {
        debug_assert_eq!(location.is_some(), matches!(s, AnalysisScope::Universe(_)));
        if store.is_none()
            && let ReadContent::RocketExport(item) | ReadContent::OrbitalDrop(item) = content
        {
            crate::validate::cargo(None, location.expect("cargo site"), item)?;
        }
        let owner = self.world.owner(p, Some(s))?;
        let row = ReadRow {
            id: self.allocate_id(),
            enabled: true,
            location,
            content,
        };
        let w = &mut self.world.w;
        let id = row.spawn(w, owner, self.rev);
        if !fields.is_empty() {
            consistency::configure(w, id, owner, row.id, fields, store)?;
        }
        // Freeze and index only the final configuration. This is a structural
        // change, never a single-row patch against a nonexistent prior row.
        link::<MechanicId>(w, owner, id, None);
        quality::add_row(w, owner, id);
        self.rows_changed(s, owner, true);
        let mut outcome = Outcome::solve(p, s);
        outcome.created.mechanic(row.id);
        Ok(outcome)
    }

    pub(in crate::state) fn remove_mechanic(&mut self, key: row::Key) -> Result<(), RuntimeError> {
        let (owner, i, id) = self.row_owner(key)?;
        quality::remove_row(&mut self.world.w, owner, id);
        erase::<MechanicId>(&mut self.world.w, owner, i);
        self.rows_changed(key.1, owner, true);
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
            self.rows_changed(key.1, owner, false);
        }
        Ok(changed)
    }

    pub(in crate::state) fn set_mechanic_order(
        &mut self,
        project: ProjectId,
        scope: AnalysisScope,
        mechanics: Vec<MechanicId>,
    ) -> Result<bool, RuntimeError> {
        let owner = self.world.owner(project, Some(scope))?;
        if !reorder_all(&mut self.world.w, owner, mechanics, "机制", |id| {
            missing((project, scope, id))
        })? {
            return Ok(false);
        }
        self.rows_changed(scope, owner, false);
        Ok(true)
    }

    pub(in crate::state) fn filter_rows(
        &mut self,
        p: ProjectId,
        target: AnalysisScope,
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
        self.rows_changed(target, owner, removed);
        Ok(())
    }
}
