//! The file and domain components come straight from the selected
//! checkpoint. Only session stamps are monotone. Transplant the current
//! stamps of survivors and replay the exact invalidations of this edge.
use super::*;
use metatorio_ecs::Replay;
use std::any::TypeId;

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
            Self::restamp(w, before, after, authored, rev);
            let Some(map) = map else { return };
            for (_, id) in map.iter() {
                if live.w.contains(id) {
                    continue;
                }
                if w.get::<ProjectId>(id).is_some()
                    || w.get::<FactoryId>(id).is_some()
                    || w.get::<UniverseId>(id).is_some()
                {
                    invalidate(w, id, rev);
                } else {
                    w.insert(id, Changed(rev));
                }
            }
        });
        Self {
            w,
            root,
            instance: live.instance,
            issued: live.issued.clone(),
            frames: OnceLock::new(),
        }
    }

    fn restamp(w: &mut World, before: &Self, after: &Self, authored: u64, rev: u64) {
        for (e, stamp) in after.w.changed_pages::<Changed>(&before.w) {
            if stamp.0 == authored
                && let Some(now) = w.counterpart(&after.w, e)
            {
                w.insert(now, Changed(rev));
            }
        }
        for (e, deps) in after.w.changed_pages::<Dependencies>(&before.w) {
            if (deps.inputs == authored || deps.solve == authored || deps.planning == authored)
                && let Some(now) = w.counterpart(&after.w, e)
            {
                let active = invalidation(w, now);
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
            if let Some(now) = w.counterpart(&after.w, e) {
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
    ) -> impl Iterator<Item = AnalysisScope> + '_ {
        let w = &self.w;
        self.project(project).into_iter().flat_map(move |p| {
            nodes::<FactoryId>(w, p)
                .map(|e| AnalysisScope::Factory(*part(w, e)))
                .chain(nodes::<UniverseId>(w, p).map(|e| AnalysisScope::Universe(*part(w, e))))
        })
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

    pub(in crate::state) fn focus(&self, before: &Self, rev: u64) -> HistoryFocus {
        let changed = |e| guard::changed(&self.w, e) == rev;
        for e in nodes::<ProjectId>(&self.w, self.root).filter(|&e| changed(e)) {
            let project = *part(&self.w, e);
            let mut universes = nodes::<UniverseId>(&self.w, e).filter(|&u| changed(u));
            let universe = universes
                .next()
                .filter(|_| universes.next().is_none())
                .map(|u| *part(&self.w, u));
            let factory = if universe.is_none() && before.project(project).is_some() {
                let mut factories = nodes::<FactoryId>(&self.w, e).filter(|&f| changed(f));
                factories
                    .next()
                    .filter(|_| factories.next().is_none())
                    .map(|f| *part(&self.w, f))
            } else {
                None
            };
            return HistoryFocus {
                project: Some(project),
                factory,
                universe,
            };
        }
        HistoryFocus {
            project: before.project_ids().find(|&p| self.project(p).is_none()),
            factory: None,
            universe: None,
        }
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
            let scopes = nodes::<FactoryId>(&self.w, project)
                .chain(nodes::<UniverseId>(&self.w, project))
                .collect::<Vec<_>>();
            for id in scopes {
                rebind(&mut self.w, id, Some(project))?;
            }
        }
        self.w.insert(self.root, registry);
        self.instance = Self::next_instance();
        Ok(changed)
    }
}
