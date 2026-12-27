//! Direct edits to single production rows, their order and plan results.
use super::*;
use crate::document::{FrozenRows, UniverseMechanicEntry};
use metatorio_core::{IdWithQuality, mechanic::MechanicComponents};
use rows::Place;

fn missing((project, scope, mechanic): row::Key) -> RuntimeError {
    match scope {
        AnalysisScope::Factory(factory) => RuntimeError::MechanicNotFound {
            project,
            factory,
            mechanic,
        },
        AnalysisScope::Universe(universe) => RuntimeError::UniverseMechanicNotFound {
            project,
            universe,
            mechanic,
        },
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
        let rebound = mark_retargeted::<MechanicId>(self.state.world(), w, owner, self.rev);
        if values || rebound {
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
        self.row = Some((key.0, key.1, index));
    }

    // A single command edits a private branch of the committed row. Borrow
    // the old roles from that frame, even when replacing a whole local kind.
    pub(in crate::state) fn edit_local(
        &mut self,
        key: row::Key,
        edit: impl FnOnce(
            &mut World,
            Entity,
            &RuntimeState,
            MechanicComponents<'_>,
        ) -> Result<bool, RuntimeError>,
    ) -> Result<bool, RuntimeError> {
        let (owner, index, id) = self.row_owner(key)?;
        let previous = self
            .state
            .production(id)
            .ok_or_else(|| RuntimeError::InvalidValue("轨道货运不支持普通机制编辑".into()))?;
        if !edit(&mut self.world.w, id, self.state, previous)? {
            return Ok(false);
        }
        quality::change_row(self.state.world(), &mut self.world.w, owner, id);
        self.row_changed(key, owner, index, id);
        Ok(true)
    }

    pub(in crate::state) fn set_local(
        &mut self,
        key: row::Key,
        parsed: Mechanic,
        store: Option<&PrototypeStore>,
    ) -> Result<bool, RuntimeError> {
        self.edit_local(key, |w, id, _, previous| {
            if let Some(store) = store {
                if part::<Enabled>(w, id).0 {
                    crate::validate::configured_machine(store, key.2, &parsed)?;
                } else {
                    crate::validate::check_profile_row(store, key.2, &parsed)?;
                }
            }
            if previous == parsed.components() {
                return Ok(false);
            }
            mechanism::write(w, id, &parsed);
            Ok(true)
        })
    }

    pub(in crate::state) fn set_location(
        &mut self,
        key: row::Key,
        location: Location,
    ) -> Result<bool, RuntimeError> {
        let (owner, index, id) = self.row_owner(key)?;
        let slot = match self.world.w.get_mut::<Place>(id).expect("located row") {
            Place::Local(at) => at,
            Place::Export(cargo) | Place::Drop(cargo) => {
                if matches!(location, Location::Space) {
                    return Err(RuntimeError::InvalidValue(
                        "轨道货运的地点必须是星球".into(),
                    ));
                }
                &mut cargo.location
            }
        };
        if !replace(slot, location) {
            return Ok(false);
        }
        self.row_changed(key, owner, index, id);
        Ok(true)
    }

    pub(in crate::state) fn set_transport_item(
        &mut self,
        key: row::Key,
        item: IdWithQuality,
    ) -> Result<bool, RuntimeError> {
        let (owner, index, id) = self.row_owner(key)?;
        let w = &mut self.world.w;
        let (Place::Export(cargo) | Place::Drop(cargo)) =
            w.get_mut::<Place>(id).expect("located row")
        else {
            return Err(RuntimeError::InvalidValue("机制不是轨道货运".into()));
        };
        if !replace(&mut cargo.item, item) {
            return Ok(false);
        }
        quality::change_row(self.state.world(), w, owner, id);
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

    pub(in crate::state) fn insert_mechanic<T: Node<Id = MechanicId>>(
        &mut self,
        p: ProjectId,
        s: AnalysisScope,
        entry: &T,
        at: Option<usize>,
    ) -> Result<Entity, RuntimeError> {
        let owner = self.world.owner(p, Some(s))?;
        let id = append(&mut self.world.w, owner, entry, self.rev, at);
        quality::add_row(&mut self.world.w, owner, id);
        self.rows_changed(s, owner, true);
        Ok(id)
    }

    pub(in crate::state) fn remove_mechanic(&mut self, key: row::Key) -> Result<(), RuntimeError> {
        let (owner, i, id) = self.row_owner(key).map_err(|error| match key.1 {
            AnalysisScope::Factory(_) => RuntimeError::InvalidOperation("找不到物品"),
            AnalysisScope::Universe(_) => error,
        })?;
        quality::remove_row(&mut self.world.w, owner, id);
        match key.1 {
            AnalysisScope::Factory(_) => erase::<MechanicEntry>(&mut self.world.w, owner, i),
            AnalysisScope::Universe(_) => {
                erase::<UniverseMechanicEntry>(&mut self.world.w, owner, i)
            }
        }
        self.rows_changed(key.1, owner, true);
        Ok(())
    }

    pub(in crate::state) fn move_mechanic(
        &mut self,
        key: row::Key,
        pos: usize,
    ) -> Result<bool, RuntimeError> {
        let (owner, i, _) = self.row_owner(key).map_err(|error| match key.1 {
            AnalysisScope::Factory(_) => RuntimeError::InvalidOperation("找不到物品"),
            AnalysisScope::Universe(_) => error,
        })?;
        let changed = move_child::<MechanicId>(&mut self.world.w, owner, i, pos);
        if changed {
            self.rows_changed(key.1, owner, false);
        }
        Ok(changed)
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
