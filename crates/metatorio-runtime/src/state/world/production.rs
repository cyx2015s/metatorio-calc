//! Direct edits to single production rows, their order and plan results.
use super::*;
use crate::document::{FrozenRows, UniverseMechanicEntry};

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

    pub(in crate::state) fn read_row(&self, key: row::Key) -> Result<row::Row, RuntimeError> {
        self.world
            .row(key.0, key.1, key.2)
            .ok_or_else(|| missing(key))
    }

    fn rows_changed(&mut self, target: AnalysisScope, owner: Entity, values: bool) {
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

    pub(in crate::state) fn write_row(
        &mut self,
        key: row::Key,
        value: &row::Row,
    ) -> Result<(), RuntimeError> {
        let (owner, index, id) = self.row_owner(key)?;
        let rev = self.rev;
        quality::replace_row(&mut self.world.w, owner, id, |w| match value {
            row::Row::Factory(_, v) => v.put(w, id, owner, None, rev),
            row::Row::Universe(_, v) => v.put(w, id, owner, None, rev),
        });
        self.world.w.insert(id, Changed(rev));
        self.rows_changed(key.1, owner, true);
        self.row = Some((key.0, key.1, index));
        Ok(())
    }

    pub(in crate::state) fn edit_located(
        &mut self,
        key: row::Key,
        apply: impl FnOnce(&mut UniverseMechanicEntry) -> Result<bool, RuntimeError>,
    ) -> Result<bool, RuntimeError> {
        let mut row = self.read_row(key)?;
        let row::Row::Universe(_, entry) = &mut row else {
            unreachable!()
        };
        if !apply(entry)? {
            return Ok(false);
        }
        self.write_row(key, &row)?;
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
            self.check_enabled(key, store)?;
        }
        let w = &mut self.world.w;
        w.insert(e, Enabled(enabled));
        w.insert(e, Changed(self.rev));
        self.rows_changed(key.1, scope, true);
        self.row = Some((key.0, key.1, index));
        Ok(true)
    }

    fn check_enabled(&self, key: row::Key, store: &PrototypeStore) -> Result<(), RuntimeError> {
        match self.read_row(key)? {
            row::Row::Factory(_, v) => {
                crate::validate::check_profile_row(store, key.2, &v.mechanic)
            }
            row::Row::Universe(_, v) => {
                crate::validate::check_located_profile_row(store, key.2, &v.mechanic)
            }
        }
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
            self.check_enabled(key, store)?;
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

    pub(in crate::state) fn install_plan_rows<T: Node<Id = MechanicId>>(
        &mut self,
        p: ProjectId,
        target: AnalysisScope,
        old: &[T],
        next: &[T],
    ) -> Result<(), RuntimeError> {
        if old == next {
            return Ok(());
        }
        let owner = self.world.owner(p, Some(target))?;
        let same = if old.len() == next.len() {
            let mut edits = old
                .iter()
                .zip(next)
                .enumerate()
                .filter(|(_, (a, b))| a != b);
            if let Some((index, (a, b))) = edits.next()
                && a.key() == b.key()
                && edits.next().is_none()
            {
                self.row = Some((p, target, index));
                false
            } else {
                ordered(old, Node::key) == ordered(next, Node::key)
            }
        } else {
            false
        };
        replace_rows(&mut self.world.w, owner, old, next, self.rev);
        if !same {
            quality::rebuild(&mut self.world.w, owner, true, false);
        }
        self.rows_changed(target, owner, !same);
        Ok(())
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
