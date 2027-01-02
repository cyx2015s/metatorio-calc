//! The live Factorio editor. File reservations, window close, job
//! cancellation and tab enumeration are owned by the containing workspace.
use super::*;
use metatorio_activity_io::host::ActivityHost;
use metatorio_runtime::analysis::inspection::Inspectors;
use metatorio_workspace::Editor;

pub struct FactorioEditor {
    pub events: crate::events::Events,
    documents: Arc<DocumentHost>,
    activities: Arc<ActivityHost>,
    pub(super) inspections: Arc<Inspectors>,
    pub(super) compilers: Result<metatorio_extensions::profiles::Compilers, String>,
    pub(crate) runtime: Editor<Runtime>,
    /// Shared numeric reads and one-shot cleanup serialize by tagged scope.
    pub(crate) solve_jobs: solve_jobs::SolveJobs<ScopedSolution>,
    pub(crate) autoplan_jobs: solve_jobs::SolveJobs<()>,
    pub(crate) context_loads: metatorio_workspace::jobs::KeyLocks<String>,
    pub(crate) contexts: Arc<Mutex<ContextRegistry>>,
    pub(super) startup: Option<(String, tokio::sync::OnceCell<()>)>,
    // Bindings and disk versions belong to one mounted workspace.
    pub(super) project_files: Arc<Mutex<project_io::Files>>,
}

#[cfg(test)]
impl Default for FactorioEditor {
    fn default() -> Self {
        Self::with_extensions(metatorio_bundle::BUNDLED.install().unwrap()).unwrap()
    }
}

impl FactorioEditor {
    pub fn with_extensions(extensions: metatorio_extensions::Extensions) -> Result<Self, String> {
        let (games, loaders, inspections, compilers) = extensions.into_parts();
        let documents = Arc::new(DocumentHost::new(games));
        let activities = Arc::new(ActivityHost::new(documents.tasks().clone(), Ok(loaders)));
        Self::mount(documents, activities, inspections, Ok(compilers))
    }

    pub fn from_runtime(runtime: Runtime) -> Result<Self, String> {
        let games = runtime.games().clone();
        let adapters = metatorio_extensions::portable_loaders(&games)?;
        let inspections = Inspectors::for_runtime(&runtime);
        let documents = DocumentHost::for_editor::<metatorio_runtime::factorio::Project>(Ok(games));
        let activities = Arc::new(ActivityHost::new(documents.tasks().clone(), Ok(adapters)));
        Self::attach(
            Arc::new(documents),
            activities,
            inspections,
            Ok(Default::default()),
            runtime,
        )
    }

    pub fn mount(
        documents: Arc<DocumentHost>,
        activities: Arc<ActivityHost>,
        inspections: Inspectors,
        compilers: Result<metatorio_extensions::profiles::Compilers, String>,
    ) -> Result<Self, String> {
        if !activities.tasks().same_instance(documents.tasks()) {
            return Err("活动目录与文档来自不同工作区".into());
        }
        let games = documents.games()?;
        if !games.contains_document::<metatorio_runtime::factorio::Project>() {
            return Err("安装中没有 Factorio 工程读取器".into());
        }
        let loader = inspections.project_loader();
        if !games.same_instance(loader.games()) {
            return Err("游戏与原型加载器来自不同安装".into());
        }
        let runtime = Runtime::with_loader(loader);
        Self::attach(documents, activities, inspections, compilers, runtime)
    }

    fn attach(
        documents: Arc<DocumentHost>,
        activities: Arc<ActivityHost>,
        inspections: Inspectors,
        compilers: Result<metatorio_extensions::profiles::Compilers, String>,
        runtime: Runtime,
    ) -> Result<Self, String> {
        let project_files = Arc::new(Mutex::new(project_io::Files::default()));
        let files = project_files.clone();
        let contexts = Arc::new(Mutex::new(ContextRegistry::default()));
        let catalogs = contexts.clone();
        let runtime = documents.mount(metatorio_factorio_catalog::ID, runtime, move |runtime| {
            project_io::Projects {
                runtime,
                files,
                catalogs,
            }
        })?;
        Ok(Self {
            documents,
            events: Default::default(),
            activities,
            inspections: Arc::new(inspections),
            compilers,
            runtime,
            project_files,
            solve_jobs: Default::default(),
            autoplan_jobs: solve_jobs::SolveJobs::for_auto_plan(),
            context_loads: Default::default(),
            contexts,
            startup: None,
        })
    }

    pub fn activities(&self) -> &Arc<ActivityHost> {
        &self.activities
    }

    pub(super) fn catalog_passes(&self) -> metatorio_factorio_catalog::CatalogPasses {
        self.inspections.catalog_passes().clone()
    }

    /// Capture a consistent read, releasing the document before returning.
    /// Callers cannot use a read to submit or publish changes.
    pub fn read<T>(&self, read: impl FnOnce(&Runtime) -> T) -> Result<T, String> {
        let editor = self.runtime.lock()?;
        Ok(read(&editor))
    }

    pub fn try_read<T>(&self, read: impl FnOnce(&Runtime) -> T) -> Result<Option<T>, String> {
        Ok(self.runtime.available()?.map(|runtime| read(&runtime)))
    }

    pub fn profile_compilers(&self) -> Result<&metatorio_extensions::profiles::Compilers, String> {
        self.compilers.as_ref().map_err(Clone::clone)
    }

    pub fn games(&self) -> Result<metatorio_games::Games, String> {
        self.documents.games()
    }

    pub fn documents(&self) -> &Arc<DocumentHost> {
        &self.documents
    }

    pub(crate) fn changed(&self, revision: Option<u64>) {
        self.documents
            .changed(metatorio_factorio_catalog::ID, revision)
    }
    pub(super) fn tasks(&self) -> &metatorio_tasks::Tasks {
        self.documents.tasks()
    }

    /// Mount an existing workspace in this host. Its provider set is authoritative:
    /// catalogs, task snapshots and loader exports must agree about the installation.
    pub fn with_workspace(self, mut runtime: Runtime) -> Result<Self, String> {
        runtime
            .install_loader(self.inspections.project_loader())
            .map_err(|e| e.to_string())?;
        *self.runtime.lock()? = runtime;
        Ok(self)
    }

    /// Configure a fresh host before it is shared with any background job.
    pub fn with_solve_timeout(mut self, timeout_ms: Option<u64>) -> Self {
        if let Some(ms) = timeout_ms {
            let timeout = std::time::Duration::from_millis(ms);
            self.solve_jobs = self.solve_jobs.with_timeout(timeout);
            self.autoplan_jobs = self.autoplan_jobs.with_timeout(timeout);
        }
        self
    }
}

/// For integration fixtures injecting a concurrent edit or pausing a solver.
/// Production adapters can only read and submit guarded commands.
#[cfg(feature = "test-harness")]
#[doc(hidden)]
impl FactorioEditor {
    pub fn test_runtime(&self) -> &Editor<Runtime> {
        &self.runtime
    }

    pub async fn pause_loading(&self, id: &str) -> impl Drop + use<> {
        self.context_loads.lock(id.to_owned()).await
    }
    pub async fn occupy_solver<T: Send + 'static>(
        &self,
        key: solve_jobs::SolveKey,
        work: impl FnOnce() -> Result<T, String> + Send + 'static,
    ) -> Result<T, String> {
        self.solve_jobs.run_once(key, work).await
    }
}
