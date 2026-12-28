//! Mutating a mounted workspace goes through the host that owns its catalog.
//! Unmounted states can still be loaded and prepared without a game installation.
use super::{
    AppDocument, AppMessage, DispatchResult, ProjectId, Runtime, RuntimeError, RuntimeState,
};
use crate::{
    message::HistoryAction,
    settings::InspectionRegistry,
    state::{ComponentEdit, DisplayAnnotation, Entity, RowAnnotation, read::ReadSnapshot},
};

impl Runtime {
    /// Borrow the live document. Use [`Self::dispatch`] for edits. A bare
    /// state does not know which catalog supplies implicit quality levels.
    ///
    /// ```
    /// use metatorio_runtime::{Runtime, RuntimeState};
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

    /// Mount a prepared document with its history. Keep this host's stores,
    /// active context and inspector registrations. Validate every checkpoint
    /// before retiring the old workspace, even when file IDs coincide.
    pub fn replace_workspace(&mut self, mut next: RuntimeState) -> Result<(), RuntimeError> {
        // An empty registration set also belongs to this host. A workspace
        // prepared elsewhere cannot implicitly install its providers here.
        next.attach_inspectors(self.state.inspection_registry())?;
        next.renew_document_instance();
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
        self.state.close_project(project)
    }

    /// A failed or superseded save must not recreate a closed project.
    pub fn mark_unsaved(&mut self, project: ProjectId) {
        if self.state.read_project(project).is_some() {
            self.state.dirty_projects.insert(project);
        }
    }

    pub fn undo(&mut self) -> Result<DispatchResult, RuntimeError> {
        self.dispatch(AppMessage::History(HistoryAction::Undo))
    }

    pub fn redo(&mut self) -> Result<DispatchResult, RuntimeError> {
        self.dispatch(AppMessage::History(HistoryAction::Redo))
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
