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
    pub fn resolve(self) -> Result<FixedSnapshot<T>, RuntimeError> {
        let version = self.version();
        let selected =
            self.view
                .resolved_inputs(self.project, self.target, &self.source.installed.store)?;
        let inputs = self
            .source
            .assemble(self.project, self.target, selected, self.generation);
        Ok(FixedSnapshot {
            version,
            value: (self.build)(&self.view, inputs)?,
        })
    }
}

/// Worker results carry their publication ticket until consumed.
pub struct FixedSnapshot<T> {
    version: InputVersion,
    value: T,
}

impl<T> std::ops::Deref for FixedSnapshot<T> {
    type Target = T;
    fn deref(&self) -> &T {
        &self.value
    }
}

impl<T> FixedSnapshot<T> {
    pub fn into_inner(self) -> T {
        self.value
    }
}

impl FixedSnapshot<SolveSnapshot> {
    pub fn current(&self, runtime: &Runtime) -> bool {
        PlanSource::Factory(self).current(runtime, Some(self.version))
    }

    pub fn publish(
        &self,
        runtime: &mut Runtime,
        mechanics: Vec<Mechanic>,
    ) -> Result<DispatchResult, RuntimeError> {
        runtime.write_plan(self, mechanics, self.current(runtime))
    }
}

impl FixedSnapshot<UniverseSnapshot> {
    pub fn publish(
        &self,
        runtime: &mut Runtime,
        mechanics: Vec<metatorio_core::LocatedMechanic>,
    ) -> Result<DispatchResult, RuntimeError> {
        runtime.write_universe_plan(
            self,
            mechanics,
            PlanSource::Universe(self).current(runtime, Some(self.version)),
        )
    }
}

impl FixedSnapshot<AnalysisSnapshot> {
    pub fn current(&self, runtime: &Runtime) -> bool {
        self.value.current_at(runtime, Some(self.version))
    }

    pub fn inspections_current(&self, runtime: &Runtime) -> bool {
        self.version == runtime.input_version() || self.value.inspections_current(runtime)
    }

    /// Pin report dependencies at one instant. Call the returned check after
    /// unlocking: inspector fields can have custom Clone, PartialEq and Serialize.
    /// Committing a plan still checks inputs in the transaction itself.
    pub fn report_check<'a>(
        &'a self,
        runtime: &Runtime,
        inspections: bool,
    ) -> impl FnOnce() -> bool + use<'a> {
        self.value
            .check_at(runtime, Some(self.version), inspections)
    }

    /// Retain the immutable worker origin for every page of the price book.
    pub fn recipe_quotes(
        self,
        progress: impl FnMut(usize, usize),
    ) -> Result<crate::analysis::RecipeQuotes, RuntimeError> {
        let mut book = self.value.recipe_quotes(progress)?;
        book.version = Some(self.version);
        Ok(book)
    }

    pub fn candidate_recipe_prices(
        self,
        progress: impl FnMut(usize, usize),
    ) -> Result<crate::analysis::RecipeQuotes, RuntimeError> {
        let mut book = self.value.candidate_recipe_prices(progress)?;
        book.version = Some(self.version);
        Ok(book)
    }

    pub fn prepare_cleanup(
        self,
        action: crate::message::CleanupAction,
    ) -> Result<PreparedCleanup, RuntimeError> {
        let mut plan = self.value.prepare_cleanup(action)?;
        plan.version = Some(self.version);
        Ok(plan)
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
