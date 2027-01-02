//! The file and domain components come straight from the selected
//! checkpoint. Only session stamps are monotone. Transplant the current
//! stamps of survivors and replay the exact invalidations of this edge.
use super::*;
use metatorio_ecs::Replay;
use std::any::TypeId;

mod project;

fn carry<T: Clone + PartialEq + Send + Sync + 'static>(
    next: &mut World,
    live: &World,
    checkpoint: &World,
) {
    for (e, value) in live.changed_pages::<T>(checkpoint) {
        if next.contains(e) && next.get::<T>(e) != Some(value) {
            next.insert(e, value.clone());
        }
    }
}

impl DocumentWorld {
    pub(in crate::state) fn replay() -> Replay {
        Replay::new([TypeId::of::<Changed>(), TypeId::of::<Dependencies>()])
    }

    pub(in crate::state) fn restore(
        &self,
        live: &Self,
        cursor: &Self,
        replay: &mut Replay,
        redo: bool,
        authored: u64,
        rev: u64,
    ) -> Self {
        let (before, after) = if redo { (cursor, self) } else { (self, cursor) };
        let mut root = live.root;
        // A branch may carry a sparse map of field stamps that predates
        // this command. Restoring just the authored entries would lose
        // other keys after an owner was removed and revived.
        if after
            .w
            .changed_pages::<Defaults>(&before.w)
            .next()
            .is_some()
        {
            *replay = Self::replay();
        }
        let w = replay.restore(&live.w, &cursor.w, &self.w, |w, map| {
            if let Some(map) = map {
                root = map.resolve(self.root);
                carry::<Changed>(w, &live.w, &self.w);
                carry::<Dependencies>(w, &live.w, &self.w);
                carry::<Defaults>(w, &live.w, &self.w);
            }
            Self::restamp(w, before, after, authored, rev, |w, id| {
                w.counterpart(&after.w, id)
            });
            let Some(map) = map else { return };
            for (_, id) in map.iter() {
                if live.w.contains(id) {
                    continue;
                }
                Self::revive(w, id, rev);
            }
        });
        Self {
            w,
            root,
            instance: live.instance,
            issued: live.issued.clone(),
        }
    }

    fn revive(w: &mut World, id: Entity, rev: u64) {
        if w.get::<ProjectId>(id).is_some() || w.get::<FactoryId>(id).is_some() {
            invalidate_inventory(w, id, rev);
        } else {
            w.insert(id, Changed(rev));
        }
    }

    fn restamp(
        w: &mut World,
        before: &Self,
        after: &Self,
        authored: u64,
        rev: u64,
        current: impl Fn(&World, Entity) -> Option<Entity>,
    ) {
        for (e, stamp) in after.w.changed_pages::<Changed>(&before.w) {
            if stamp.0 == authored
                && let Some(now) = current(w, e)
            {
                w.insert(now, Changed(rev));
            }
        }
        for (e, deps) in after.w.changed_pages::<Dependencies>(&before.w) {
            if (deps.inventory == authored
                || deps.inputs == authored
                || deps.solve == authored
                || deps.planning == authored)
                && let Some(now) = current(w, e)
            {
                let active = invalidation(w, now);
                if deps.inventory == authored {
                    active.inventory = rev;
                }
                if deps.inputs == authored {
                    active.inputs = rev;
                }
                if deps.solve == authored {
                    active.solve = rev;
                }
                if deps.planning == authored {
                    active.planning = rev;
                }
            }
        }
        for (e, keys) in after.w.changed_pages::<Defaults>(&before.w) {
            if let Some(now) = current(w, e) {
                for (&key, &stamp) in &keys.0 {
                    if stamp == authored {
                        set_default_revision(w, now, key, rev);
                    }
                }
            }
        }
    }

    pub(in crate::state) fn project_ids(&self) -> impl Iterator<Item = ProjectId> + '_ {
        nodes::<ProjectId>(&self.w, self.root).map(|e| *part(&self.w, e))
    }

    pub(in crate::state) fn scope_ids(
        &self,
        project: ProjectId,
    ) -> impl Iterator<Item = FactoryId> + '_ {
        self.project(project)
            .into_iter()
            .flat_map(move |p| scope_nodes(&self.w, p))
            .map(|(scope, _)| scope)
    }

    pub(in crate::state) fn context(&self, id: ProjectId) -> Option<&str> {
        part::<rows::CatalogId>(&self.w, self.project(id)?)
            .0
            .as_deref()
    }
    pub(in crate::state) fn project_changed(&self, p: ProjectId, rev: u64) -> bool {
        self.project(p)
            .is_some_and(|id| guard::changed(&self.w, id) == rev)
    }

    pub(in crate::state) fn focus(&self, before: &Self, rev: u64) -> Option<HistoryFocus> {
        let changed = |e| guard::changed(&self.w, e) == rev;
        if let Some(e) = nodes::<ProjectId>(&self.w, self.root).find(|&e| changed(e)) {
            let project = *part(&self.w, e);
            // A project edit may invalidate both kinds of factory. Follow a
            // single edited scope only, never whichever kind is visited first.
            let target = before.project(project).and_then(|_| {
                let mut edits = scope_nodes(&self.w, e).filter(|&(_, id)| changed(id));
                let (scope, _) = edits.next()?;
                edits.next().is_none().then_some(scope)
            });
            return Some(HistoryFocus { project, target });
        }
        let project = before.project_ids().find(|&p| self.project(p).is_none())?;
        Some(HistoryFocus {
            project,
            target: None,
        })
    }

    pub(in crate::state) fn attach_inspectors(
        &mut self,
        registry: Arc<InspectionRegistry>,
    ) -> Result<bool, RuntimeError> {
        let mut changed = false;
        let mut rebind = |w: &mut World, id, owner| -> Result<(), RuntimeError> {
            let mut next = InspectionSettings::read(w, id);
            let previous = next.clone();
            registry.bind(&mut next)?;
            changed |= next != previous;
            registry.write(w, id, owner, &next);
            Ok(())
        };
        for project in nodes::<ProjectId>(&self.w, self.root).collect::<Vec<_>>() {
            rebind(&mut self.w, project, None)?;
            let scopes = nodes::<FactoryId>(&self.w, project).collect::<Vec<_>>();
            for id in scopes {
                rebind(&mut self.w, id, Some(project))?;
            }
        }
        self.w.insert(self.root, registry);
        self.instance = Self::next_instance();
        Ok(changed)
    }
}
