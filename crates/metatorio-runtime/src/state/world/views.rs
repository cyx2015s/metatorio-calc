//! Derived output only. Nothing here is involved in committing edits or
//! restoring a World. Drop the caches at any time without affecting state.
use super::*;
use std::sync::Weak;

type Slots<T> = OnceLock<HashMap<Entity, OnceLock<T>>>;

#[derive(Default)]
pub(in crate::state) struct Views {
    projects: Slots<ProjectDocument>,
    factories: Slots<FactoryDocument>,
    universes: Slots<UniverseDocument>,
    document: OnceLock<Arc<AppDocument>>,
    // Reuse an already exported frame while another reader pins it. History
    // never retains exports, and a detached/mutated Arc no longer upgrades.
    readers: Vec<(u64, Weak<AppDocument>)>,
}

impl fmt::Debug for Views {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Views { .. }")
    }
}
impl PartialEq for Views {
    fn eq(&self, _: &Self) -> bool {
        true
    }
}

impl Views {
    pub(in crate::state) fn advance(&mut self, from: u64, to: u64) {
        let mut readers = std::mem::take(&mut self.readers);
        readers.retain(|(_, doc)| doc.strong_count() > 0);
        if let Some(view) = self.document.take()
            && Arc::strong_count(&view) > 1
        {
            readers.push((from, Arc::downgrade(&view)));
        }
        *self = Self::default();
        if let Some(at) = readers.iter().position(|&(key, _)| key == to)
            && let Some(view) = readers.swap_remove(at).1.upgrade()
        {
            let _ = self.document.set(view);
        }
        if readers.len() > history::CAPACITY {
            readers.remove(0);
        }
        self.readers = readers;
    }
}

fn view<'a, T: Node>(w: &World, slots: &'a Slots<T>, entity: Entity) -> &'a T {
    slots.get_or_init(|| {
        w.iter::<T::Id>()
            .map(|(e, _)| (e, OnceLock::new()))
            .collect()
    })[&entity]
        .get_or_init(|| T::read(w, entity))
}

impl RuntimeState {
    fn projection(&self) -> &Arc<AppDocument> {
        self.views
            .document
            .get_or_init(|| Arc::new(self.world.export()))
    }

    /// Cold file/IPC projection. No mutable path back into the document.
    ///
    /// ```compile_fail
    /// let mut state = metatorio_runtime::RuntimeState::default();
    /// state.document().projects.clear();
    /// ```
    pub fn document(&self) -> &AppDocument {
        self.projection()
    }

    pub fn document_snapshot(&self) -> Arc<AppDocument> {
        self.projection().clone()
    }

    /// Compatibility views are built per requested scope. Reading one
    /// factory never requires a full project, much less the whole workspace.
    pub fn project(&self, project: ProjectId) -> Result<&ProjectDocument, RuntimeError> {
        let id = self.world.owner(project, None)?;
        Ok(view(self.world(), &self.views.projects, id))
    }
    pub fn factory(
        &self,
        project: ProjectId,
        factory: FactoryId,
    ) -> Result<&FactoryDocument, RuntimeError> {
        let id = self
            .world
            .owner(project, Some(AnalysisScope::Factory(factory)))?;
        Ok(view(self.world(), &self.views.factories, id))
    }
    pub fn universe(
        &self,
        project: ProjectId,
        universe: UniverseId,
    ) -> Result<&UniverseDocument, RuntimeError> {
        let id = self
            .world
            .owner(project, Some(AnalysisScope::Universe(universe)))?;
        Ok(view(self.world(), &self.views.universes, id))
    }
}
