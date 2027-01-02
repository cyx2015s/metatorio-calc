//! A task captures a World revision and its catalog under the editor lock.
//! Settings resolution and every row read run on the worker.
use super::*;
use metatorio_factorio_project::state::read::{ReadScope, ReadSnapshot};
/// Inputs independent of a particular document projection. Lazy graph and
/// access cache handles remain usable even if the host replaces this catalog.
struct Source {
    project: ProjectId,
    view: ReadSnapshot,
    games: metatorio_games::Games,
    version: InputVersion,
    context_id: String,
    context_generation: u64,
    installed: InstalledContext,
    accessibilities: Arc<Mutex<access::Cache>>,
}

impl Source {
    fn resolve(
        self,
        target: Option<FactoryId>,
    ) -> Result<(ReadSnapshot, ProjectSnapshot), RuntimeError> {
        let selected = self
            .view
            .resolved_inputs(self.project, target, &self.installed.store)?;
        let accessibility_options = selected.accessibility_options(&self.installed.store)?;
        let accessibility = self
            .accessibilities
            .lock()
            .unwrap()
            .find(&self.installed.store, &accessibility_options);
        let inputs = ProjectSnapshot(Arc::new(ProjectInputs {
            games: self.games,
            session: self.version.session,
            project: self.project,
            revision: self.version.revision,
            context_epoch: self.version.context_epoch,
            context_generation: self.context_generation,
            installed: self.installed,
            resolved_context_id: self.context_id,
            accessibility_options,
            accessibility: accessibility.map_or_else(OnceLock::new, OnceLock::from),
            selected,
        }));
        Ok((self.view, inputs))
    }
}

/// A settings/page read can be scoped to a factory, or to its project.
pub struct SettingsTask {
    source: Source,
    target: Option<FactoryId>,
}
impl SettingsTask {
    pub fn view(&self) -> &ReadSnapshot {
        &self.source.view
    }
    pub fn scope_key(&self) -> Option<(ProjectId, FactoryId)> {
        Some((self.source.project, self.target?))
    }
    pub fn scope(&self) -> Option<ReadScope<'_>> {
        self.view().scope(self.source.project, self.target?)
    }
    pub fn store(&self) -> &Arc<PrototypeStore> {
        &self.source.installed.store
    }
    pub fn resolve(self) -> Result<ProjectSnapshot, RuntimeError> {
        self.resolve_with(|_, inputs| inputs)
    }
    pub fn resolve_with<R>(
        self,
        read: impl FnOnce(&ReadSnapshot, ProjectSnapshot) -> R,
    ) -> Result<R, RuntimeError> {
        let (view, inputs) = self.source.resolve(self.target)?;
        Ok(read(&view, inputs))
    }
}

/// Only a factory capture has a numerical generation and can enter a solve queue.
pub struct FactoryTask {
    source: Source,
    factory: FactoryId,
    generation: u64,
    sessions: Arc<EditSessions>,
}
impl FactoryTask {
    pub fn scope_key(&self) -> (ProjectId, FactoryId) {
        (self.source.project, self.factory)
    }
    pub fn version(&self) -> InputVersion {
        self.source.version
    }
    pub fn numerical_key(&self) -> (WorkspaceId, u64, u64) {
        (
            self.version().session,
            self.generation,
            self.source.context_generation,
        )
    }
    pub fn games(&self) -> &metatorio_games::Games {
        &self.source.games
    }
    pub fn store(&self) -> &Arc<PrototypeStore> {
        &self.source.installed.store
    }
    pub fn resolve(self) -> Result<FactorySnapshot, RuntimeError> {
        let (view, inputs) = self.source.resolve(Some(self.factory))?;
        Ok(FactorySnapshot {
            inputs,
            capture: Arc::new(Capture {
                factory: self.factory,
                view,
                sessions: self.sessions,
                frame: OnceLock::new(),
            }),
        })
    }
}

struct Capture {
    factory: FactoryId,
    view: ReadSnapshot,
    sessions: Arc<EditSessions>,
    frame: OnceLock<FactoryFrame>,
}

/// Immutable factory in one document revision. Planning and inspection share
/// the full row table. A numerical solve can read just the active rows or RHS.
#[derive(Clone)]
pub struct FactorySnapshot {
    inputs: ProjectSnapshot,
    capture: Arc<Capture>,
}

impl std::fmt::Debug for FactorySnapshot {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("FactorySnapshot")
            .field("project", &self.project)
            .field("factory", &self.factory_id())
            .field("revision", &self.revision)
            .finish_non_exhaustive()
    }
}

impl FactorySnapshot {
    pub fn factory_id(&self) -> FactoryId {
        self.capture.factory
    }
    pub fn scope(&self) -> ReadScope<'_> {
        self.capture
            .view
            .scope(self.project, self.factory_id())
            .expect("factory validated in captured World")
    }
    pub fn frame(&self) -> &FactoryFrame {
        self.capture
            .frame
            .get_or_init(|| self.scope().factory_frame())
    }
    pub fn name(&self) -> &str {
        self.scope().name()
    }
    pub fn inputs(&self) -> (&ProjectSnapshot, FactoryId) {
        (&self.inputs, self.factory_id())
    }
    pub fn into_inputs(self) -> ProjectSnapshot {
        self.inputs
    }
    pub(super) fn edit_sessions(&self) -> &EditSessions {
        &self.capture.sessions
    }
}
impl std::ops::Deref for FactorySnapshot {
    type Target = ProjectSnapshot;
    fn deref(&self) -> &Self::Target {
        &self.inputs
    }
}
impl Runtime {
    fn source(&self, project: ProjectId) -> Result<Source, RuntimeError> {
        let binding = self.state.project_context(project)?;
        let (id, installed, context_generation) = self.installed(binding)?;
        Ok(Source {
            project,
            view: self.state.read_snapshot(),
            games: self.games.clone(),
            version: self.input_version(),
            context_id: id.to_owned(),
            context_generation,
            installed: InstalledContext {
                store: self.project_store(project, installed.store.clone())?,
                generation: installed.generation,
            },
            accessibilities: self.accessibilities.clone(),
        })
    }

    pub fn factory_task(
        &self,
        project: ProjectId,
        factory: FactoryId,
    ) -> Result<FactoryTask, RuntimeError> {
        let source = self.source(project)?;
        let generation = self
            .state
            .solve_version(project, factory)
            .ok_or(RuntimeError::FactoryNotFound { project, factory })?;
        Ok(FactoryTask {
            source,
            factory,
            generation,
            sessions: self.edit_sessions.clone(),
        })
    }

    pub fn settings_task(
        &self,
        project: ProjectId,
        target: Option<FactoryId>,
    ) -> Result<SettingsTask, RuntimeError> {
        let source = self.source(project)?;
        if let Some(factory) = target
            && source.view.scope(project, factory).is_none()
        {
            return Err(RuntimeError::FactoryNotFound { project, factory });
        }
        Ok(SettingsTask { source, target })
    }
}

#[cfg(test)]
mod tests;
