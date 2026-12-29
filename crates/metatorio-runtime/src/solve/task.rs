//! Pin the document generation and installed catalog in one short read.
//! Worker threads materialize the selected scope and effective settings.
//! Only a graph query needs to compile the shared dependencies.
use super::*;
use crate::{
    UniverseId,
    analysis::{AnalysisScope, AnalysisSnapshot},
    state::read::ReadSnapshot,
};

/// Inputs independent of a particular document projection. Lazy graph and
/// access cache handles remain usable even if the host replaces this catalog.
struct Source {
    games: metatorio_games::Games,
    version: InputVersion,
    context_id: String,
    context_generation: u64,
    installed: InstalledContext,
    edit_sessions: Arc<EditSessions>,
    accessibilities: Arc<Mutex<access::Cache>>,
}

impl Source {
    fn assemble(
        self,
        project: ProjectId,
        target: Option<AnalysisScope>,
        selected: ResolvedSettings,
        solve_generation: Option<u64>,
    ) -> ProjectSnapshot {
        let accessibility_options = selected.accessibility_options();
        let accessibility = self
            .accessibilities
            .lock()
            .unwrap()
            .find(&self.installed.store, &accessibility_options);
        ProjectSnapshot(Arc::new(ProjectInputs {
            games: self.games,
            session: self.version.session,
            target,
            solve_generation,
            edit_sessions: self.edit_sessions,
            project,
            revision: self.version.revision,
            accessibility_epoch: self.version.accessibility_epoch,
            context_generation: self.context_generation,
            installed: self.installed,
            resolved_context_id: self.context_id,
            accessibility_options,
            accessibility: accessibility.map_or_else(OnceLock::new, OnceLock::from),
            selected,
        }))
    }
}

type Projection<T> = dyn FnOnce(&ReadSnapshot, ProjectSnapshot) -> Result<T, RuntimeError> + Send;

/// Move-only work. The World is retained only until materialization, never
/// for the duration of an LP solve or in the solver's result cache.
pub struct SnapshotTask<T> {
    source: Source,
    view: ReadSnapshot,
    project: ProjectId,
    target: Option<AnalysisScope>,
    generation: Option<u64>,
    build: Box<Projection<T>>,
}

impl<T> SnapshotTask<T> {
    pub fn view(&self) -> &ReadSnapshot {
        &self.view
    }

    /// Address captured with the World. A worker queue can check it
    /// before looking up a result, without materializing the table.
    pub fn scope_key(&self) -> Option<(ProjectId, AnalysisScope)> {
        Some((self.project, self.target?))
    }

    /// Borrow the precise table selected when this task was captured.
    /// Project-wide computations have no table.
    pub fn scope(&self) -> Option<crate::state::read::ReadScope<'_>> {
        self.view.scope(self.project, self.target?)
    }
    pub fn version(&self) -> InputVersion {
        self.source.version
    }

    /// For comparisons within the same project and scope, with the same
    /// installed store. Settings-only requests have no numerical key.
    pub fn numerical_key(&self) -> Option<(WorkspaceId, u64, u64)> {
        Some((
            self.version().session,
            self.generation?,
            self.source.context_generation,
        ))
    }

    pub fn games(&self) -> &metatorio_games::Games {
        &self.source.games
    }

    pub fn store(&self) -> &Arc<PrototypeStore> {
        &self.source.installed.store
    }

    /// Call outside the runtime mutex, preferably on a blocking worker.
    pub fn resolve(self) -> Result<T, RuntimeError> {
        self.resolve_with(|_, output| output)
    }

    /// Inspect the exact World that produced these inputs. The borrow
    /// cannot escape, even when a caller selects only part of a table.
    pub fn resolve_with<R>(
        self,
        read: impl FnOnce(&ReadSnapshot, T) -> R,
    ) -> Result<R, RuntimeError> {
        let selected =
            self.view
                .resolved_inputs(self.project, self.target, &self.source.installed.store)?;
        let inputs = self
            .source
            .assemble(self.project, self.target, selected, self.generation);
        let output = (self.build)(&self.view, inputs)?;
        Ok(read(&self.view, output))
    }
}

/// A frozen production frame and the World inputs used to interpret it.
/// The scope and capture are inseparable: editing a detached frame can
/// never authorize a publication against this capture.
///
/// ```compile_fail
/// fn reroute(mut capture: metatorio_runtime::SolveSnapshot) {
///     capture.frame.id = metatorio_runtime::FactoryId(2);
/// }
/// ```
/// ```compile_fail
/// fn change_price(mut capture: metatorio_runtime::UniverseSnapshot) {
///     capture.frame().external_inputs[0].penalty = 1.;
/// }
/// ```
/// ```compile_fail
/// fn change_rules(mut capture: metatorio_runtime::SolveSnapshot) {
///     capture.selected.settings.quality_limit = None;
/// }
/// ```
#[derive(Debug, Clone)]
pub struct ScopeSnapshot<T> {
    inputs: ProjectSnapshot,
    // Publication metadata, not numerical dependencies. Keep only the
    // keys: resolved field values already live in inputs.selected.
    name: Arc<str>,
    local: Vec<crate::SettingKey>,
    frame: T,
}

pub type SolveSnapshot = ScopeSnapshot<FactoryFrame>;
pub type UniverseSnapshot = ScopeSnapshot<UniverseFrame>;

impl<T> ScopeSnapshot<T> {
    fn capture(
        inputs: ProjectSnapshot,
        scope: crate::state::read::ReadScope<'_>,
        frame: T,
    ) -> Self {
        Self {
            inputs,
            frame,
            name: Arc::from(scope.name()),
            local: scope
                .local_fields()
                .filter(|k| k.impact().planning())
                .collect(),
        }
    }

    pub(super) fn matches_header(&self, live: crate::state::read::ReadScope<'_>) -> bool {
        live.name() == self.name()
            && live
                .local_fields()
                .filter(|k| k.impact().planning())
                .eq(self.local.iter().copied())
    }

    // Numerical unit tests exercise a modified model with the exact
    // same session and template. No mutable frame leaves this module
    // in a normal build.
    #[cfg(test)]
    pub(super) fn trial(&mut self) -> &mut T {
        &mut self.frame
    }

    #[cfg(test)]
    pub(super) fn trial_settings(&mut self) -> &mut crate::ProjectSettings {
        &mut Arc::get_mut(&mut self.inputs.0)
            .expect("unique trial")
            .selected
            .settings
    }

    pub fn frame(&self) -> &T {
        &self.frame
    }
    /// For labels and exports only. Numeric jobs don't request this.
    pub fn name(&self) -> &str {
        &self.name
    }
    pub fn into_inputs(self) -> ProjectSnapshot {
        self.inputs
    }
}

impl<T> std::ops::Deref for ScopeSnapshot<T> {
    type Target = ProjectSnapshot;
    fn deref(&self) -> &Self::Target {
        &self.inputs
    }
}

impl Runtime {
    fn source(&self, binding: Option<&str>) -> Result<Source, RuntimeError> {
        let (id, installed, context_generation) = self.installed(binding)?;
        Ok(Source {
            games: self.games.clone(),
            version: self.input_version(),
            context_id: id.to_owned(),
            context_generation,
            installed: installed.clone(),
            edit_sessions: self.edit_sessions.clone(),
            accessibilities: self.accessibilities.clone(),
        })
    }

    fn capture<T>(
        &self,
        project: ProjectId,
        target: Option<AnalysisScope>,
        build: impl FnOnce(&ReadSnapshot, ProjectSnapshot) -> Result<T, RuntimeError> + Send + 'static,
    ) -> Result<SnapshotTask<T>, RuntimeError> {
        let binding = self.state.project_context(project)?;
        let generation = target
            .map(|scope| {
                self.state.solve_version(project, scope).ok_or(match scope {
                    AnalysisScope::Factory(factory) => {
                        RuntimeError::FactoryNotFound { project, factory }
                    }
                    AnalysisScope::Universe(universe) => {
                        RuntimeError::UniverseNotFound { project, universe }
                    }
                })
            })
            .transpose()?;
        let source = self.source(binding)?;
        Ok(SnapshotTask {
            source,
            view: self.state.read_snapshot(),
            project,
            target,
            generation,
            build: Box::new(build),
        })
    }

    /// Request a numeric answer only. Planning, layout, and analysis use
    /// `factory_task` when they also need the editable factory contents.
    pub fn factory_calculation(
        &self,
        project: ProjectId,
        factory: FactoryId,
    ) -> Result<SnapshotTask<FactoryCalculation>, RuntimeError> {
        let target = AnalysisScope::Factory(factory);
        self.capture(project, Some(target), move |view, inputs| {
            let scope = view
                .scope(project, target)
                .ok_or(RuntimeError::FactoryNotFound { project, factory })?;
            Ok(FactoryCalculation::read(scope, inputs, factory))
        })
    }

    pub fn factory_task(
        &self,
        project: ProjectId,
        factory: FactoryId,
    ) -> Result<SnapshotTask<SolveSnapshot>, RuntimeError> {
        self.capture(
            project,
            Some(AnalysisScope::Factory(factory)),
            move |view, inputs| view.factory(inputs, factory),
        )
    }

    /// A numeric reader pins the resolved inputs and just the matching
    /// matrix plus new right-hand side when the structure is unchanged.
    pub fn universe_calculation(
        &self,
        project: ProjectId,
        universe: UniverseId,
    ) -> Result<SnapshotTask<UniverseCalculation>, RuntimeError> {
        let target = AnalysisScope::Universe(universe);
        self.capture(project, Some(target), move |view, inputs| {
            let scope = view
                .scope(project, target)
                .ok_or(RuntimeError::UniverseNotFound { project, universe })?;
            Ok(UniverseCalculation::read(scope, inputs, universe))
        })
    }

    pub fn universe_task(
        &self,
        project: ProjectId,
        universe: UniverseId,
    ) -> Result<SnapshotTask<UniverseSnapshot>, RuntimeError> {
        self.capture(
            project,
            Some(AnalysisScope::Universe(universe)),
            move |view, inputs| view.universe(inputs, universe),
        )
    }

    pub fn analysis_task(
        &self,
        project: ProjectId,
        target: AnalysisScope,
    ) -> Result<SnapshotTask<AnalysisSnapshot>, RuntimeError> {
        self.capture(project, Some(target), move |view, inputs| {
            Ok(match target {
                AnalysisScope::Factory(factory) => {
                    AnalysisSnapshot::Factory(view.factory(inputs, factory)?)
                }
                AnalysisScope::Universe(universe) => {
                    AnalysisSnapshot::Universe(view.universe(inputs, universe)?)
                }
            })
        })
    }

    pub fn settings_task(
        &self,
        project: ProjectId,
        target: Option<AnalysisScope>,
    ) -> Result<SnapshotTask<ProjectSnapshot>, RuntimeError> {
        let mut task = self.capture(project, target, |_, inputs| Ok(inputs))?;
        task.generation = None;
        Ok(task)
    }
}

impl ReadSnapshot {
    fn factory(
        &self,
        inputs: ProjectSnapshot,
        factory: FactoryId,
    ) -> Result<SolveSnapshot, RuntimeError> {
        let scope = self
            .scope(inputs.project, AnalysisScope::Factory(factory))
            .ok_or(RuntimeError::FactoryNotFound {
                project: inputs.project,
                factory,
            })?;
        Ok(ScopeSnapshot::capture(
            inputs,
            scope,
            scope.factory_frame().expect("factory"),
        ))
    }
    fn universe(
        &self,
        inputs: ProjectSnapshot,
        universe: UniverseId,
    ) -> Result<UniverseSnapshot, RuntimeError> {
        let scope = self
            .scope(inputs.project, AnalysisScope::Universe(universe))
            .ok_or(RuntimeError::UniverseNotFound {
                project: inputs.project,
                universe,
            })?;
        Ok(ScopeSnapshot::capture(
            inputs,
            scope,
            scope.universe_frame().expect("universe"),
        ))
    }
}

#[cfg(test)]
mod tests;
