//! Mutating a mounted workspace goes through the host that owns its catalog.
//! Unmounted states can still be loaded and prepared without a game installation.
use super::{
    AppDocument, AppMessage, DispatchResult, ProjectId, Runtime, RuntimeError, RuntimeState,
};
use metatorio_factorio_project::{
    message::HistoryAction,
    settings::InspectionRegistry,
    state::{ComponentEdit, DisplayAnnotation, Entity, RowAnnotation, read::ReadSnapshot},
};

impl Runtime {
    /// Borrow the live document. Use [`Self::dispatch`] for edits. A bare
    /// state does not know which catalog supplies implicit quality levels.
    ///
    /// ```
    /// use metatorio_runtime::Runtime;
    /// use metatorio_factorio_project::RuntimeState;
    /// let r = Runtime::new();
    /// let _: &RuntimeState = r.state();
    /// ```
    ///
    /// ```compile_fail
    /// let mut r = metatorio_runtime::Runtime::new();
    /// let _ = r.state().undo();
    /// ```
    ///
    /// ```compile_fail
    /// let mut r = metatorio_runtime::Runtime::new();
    /// r.state = Default::default();
    /// ```
    pub fn state(&self) -> &RuntimeState {
        &self.state
    }

    /// Native game proposals retain the exact installation and frozen
    /// catalog without replaying imports or inheriting any active writer.
    pub(crate) fn document_branch(&self) -> Self {
        Self {
            games: self.games.clone(),
            catalog_passes: self.catalog_passes.clone(),
            state: self.state.document_branch(),
            contexts: self.contexts.clone(),
            project_catalogs: self.project_catalogs.fork(),
            active_context: self.active_context.clone(),
            active_generation: self.active_generation,
            removed_generations: self.removed_generations.clone(),
            context_epoch: self.context_epoch,
            // The bounded cache keys by frozen store and complete choices.
            // Keep it across history branches. Local generation counters
            // are not authority to reuse an edit session or publish a result.
            accessibilities: self.accessibilities.clone(),
            edit_sessions: Default::default(),
            session: Default::default(),
        }
    }

    pub(crate) fn seal_document_branch(&mut self) {
        self.state.seal_document_branch();
    }

    /// Mount a prepared document with its history. Keep this host's stores,
    /// active context and inspector registrations. Validate every checkpoint
    /// before retiring the old workspace, even when file IDs coincide.
    pub fn replace_workspace(&mut self, mut next: RuntimeState) -> Result<(), RuntimeError> {
        // An empty registration set also belongs to this host. A workspace
        // prepared elsewhere cannot implicitly install its providers here.
        next.attach_inspectors(self.state.inspection_registry())?;
        next.renew_document_instance();
        self.project_catalogs.clear();
        self.state = next;
        Ok(())
    }

    pub fn attach_inspectors(&mut self, registry: &InspectionRegistry) -> Result<(), RuntimeError> {
        self.state.attach_inspectors(registry)
    }

    /// Add decoded projects to the current workspace, allocating fresh file IDs.
    pub fn import_projects(&mut self, document: AppDocument) -> Result<(), RuntimeError> {
        self.state.import_projects(document)
    }

    /// Complete a close request after the host handles any save decision.
    pub fn close_project(&mut self, project: ProjectId) -> Result<DispatchResult, RuntimeError> {
        let result = self.state.close_project(project)?;
        self.project_catalogs.remove(project);
        Ok(result)
    }

    /// A failed or superseded save must not recreate a closed project.
    pub fn mark_unsaved(&mut self, project: ProjectId) {
        self.state.mark_unsaved(project);
    }

    pub fn undo(&mut self) -> Result<DispatchResult, RuntimeError> {
        self.dispatch(AppMessage::History {
            project: None,
            action: HistoryAction::Undo,
        })
    }

    pub fn redo(&mut self) -> Result<DispatchResult, RuntimeError> {
        self.dispatch(AppMessage::History {
            project: None,
            action: HistoryAction::Redo,
        })
    }

    /// Edit session-only components against the view on which the user acted.
    pub fn edit_components(
        &mut self,
        base: &ReadSnapshot,
        label: &'static str,
        apply: impl FnOnce(&mut ComponentEdit<'_>) -> Result<(), RuntimeError>,
    ) -> Result<DispatchResult, RuntimeError> {
        self.state.edit_components(base, label, apply)
    }

    /// Persist a display annotation on one mechanic in the mounted project.
    pub fn set_row_annotation<T: DisplayAnnotation>(
        &mut self,
        base: &ReadSnapshot,
        row: Entity,
        next: Option<RowAnnotation<T>>,
    ) -> Result<DispatchResult, RuntimeError> {
        self.state.set_row_annotation(base, row, next)
    }
}
