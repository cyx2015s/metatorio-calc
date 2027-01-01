//! The live Factorio editor. File reservations, window close, job
//! cancellation and tab enumeration are owned by the containing workspace.
use super::*;
use metatorio_activity_io::host::ActivityHost;
use metatorio_runtime::analysis::inspection::Inspectors;
use metatorio_workspace::{Editor, GameDocumentTicket};

pub struct FactorioEditor {
    pub events: crate::events::Events,
    documents: Arc<DocumentHost>,
    activities: Arc<ActivityHost>,
    pub(super) inspections: Arc<Inspectors>,
    pub(super) compilers: Result<crate::profiles::Compilers, String>,
    pub(crate) runtime: Editor<Runtime>,
    // Workspace tools wait for the complete scan and activation.
    pub(super) restoring: tokio::sync::RwLock<()>,
    /// Shared numeric reads and one-shot cleanup serialize by tagged scope.
    pub(crate) solve_jobs: solve_jobs::SolveJobs<ScopedSolution>,
    pub(crate) autoplan_jobs: solve_jobs::SolveJobs<()>,
    pub(crate) context_loads: metatorio_workspace::jobs::KeyLocks<String>,
    pub(crate) contexts: Arc<Mutex<ContextRegistry>>,
    // Bindings and disk versions belong to one mounted workspace.
    pub(super) project_files: Arc<Mutex<project_io::Files>>,
    /// MCP `dispatch` 的幂等缓存：request_id → 上次返回的载荷。
    #[cfg(any(feature = "mcp", test))]
    pub(crate) dispatch_cache: DispatchCache,
    /// 异步自动规划的状态（MCP 的 `auto_plan` 工具用）：按 (project, factory)
    /// 记录「运行中 / 完成（含求解结果）/ 失败」，供 agent 稍后查询。
    #[cfg(any(feature = "mcp", test))]
    pub(super) auto_plans: Mutex<HashMap<solve_jobs::SolveKey, background::PlanSlot>>,
}

#[cfg(test)]
impl Default for FactorioEditor {
    fn default() -> Self {
        Self::with_extensions(metatorio_bundle::BUNDLED.install().unwrap()).unwrap()
    }
}

impl FactorioEditor {
    pub fn configured(distribution: metatorio_extensions::Distribution) -> Result<Self, String> {
        let installation = distribution.catalog.configured();
        let games = installation.games?;
        let inspections = distribution.configured_inspections(&games)?;
        Self::mount(
            DocumentHost::new(games),
            installation.loaders,
            inspections,
            distribution.configured_profiles(),
        )
    }

    pub fn with_extensions(extensions: crate::extensions::Extensions) -> Result<Self, String> {
        let (games, loaders, inspections, compilers) = extensions.into_parts();
        Self::mount(
            DocumentHost::new(games),
            Ok(loaders),
            inspections,
            Ok(compilers),
        )
    }

    pub fn from_runtime(runtime: Runtime) -> Result<Self, String> {
        let games = runtime.games().clone();
        let adapters = metatorio_extensions::portable_loaders(&games)?;
        let inspections = Inspectors::for_runtime(&runtime);
        let documents = DocumentHost::for_editor::<metatorio_runtime::factorio::Project>(Ok(games));
        Self::attach(
            documents,
            Ok(adapters),
            inspections,
            Ok(Default::default()),
            runtime,
        )
    }

    pub fn mount(
        documents: DocumentHost,
        loaders: Result<crate::activities::loaders::Loaders, String>,
        inspections: Inspectors,
        compilers: Result<crate::profiles::Compilers, String>,
    ) -> Result<Self, String> {
        let games = documents.games()?;
        if !games.contains_document::<metatorio_runtime::factorio::Project>() {
            return Err("安装中没有 Factorio 工程读取器".into());
        }
        let loader = inspections.project_loader();
        if !games.same_instance(loader.games()) {
            return Err("游戏与原型加载器来自不同安装".into());
        }
        let runtime = Runtime::with_loader(loader);
        Self::attach(documents, loaders, inspections, compilers, runtime)
    }

    fn attach(
        mut documents: DocumentHost,
        loaders: Result<crate::activities::loaders::Loaders, String>,
        inspections: Inspectors,
        compilers: Result<crate::profiles::Compilers, String>,
        runtime: Runtime,
    ) -> Result<Self, String> {
        let project_files = Arc::new(Mutex::new(project_io::Files::default()));
        let files = project_files.clone();
        let contexts = Arc::new(Mutex::new(ContextRegistry::default()));
        let catalogs = contexts.clone();
        let runtime = documents.mount(
            metatorio_runtime::factorio::ID,
            runtime,
            move |id| icons::catalog(&catalogs, id),
            move |runtime, tabs| {
                let state = runtime.state();
                let view = state.read_snapshot();
                let mut history = state
                    .history_status()
                    .projects
                    .into_iter()
                    .collect::<HashMap<_, _>>();
                let files = project_io::files_for(&files, runtime)?;
                let session = format!(
                    "{}:{}",
                    runtime.workspace_id().wire_session(),
                    state.revision()
                );
                for (project, _) in state.project_bindings() {
                    let actions = history.remove(&project).unwrap_or_default();
                    tabs.push(GameDocumentTicket {
                        id: project.0.to_string(),
                        game: metatorio_runtime::factorio::ID.to_owned(),
                        title: view.project_name(project).unwrap_or_default().to_owned(),
                        session: session.clone(),
                        modified: state.is_modified(project),
                        can_undo: actions.undo.is_some(),
                        can_redo: actions.redo.is_some(),
                        file: files.info(project),
                        warnings: vec![],
                        unavailable: vec![],
                        data_name: None,
                    });
                }
                Ok(())
            },
        )?;
        let activities = Arc::new(ActivityHost::new(documents.tasks().clone(), loaders));
        Ok(Self {
            documents: Arc::new(documents),
            events: Default::default(),
            activities,
            inspections: Arc::new(inspections),
            compilers,
            runtime,
            project_files,
            restoring: Default::default(),
            solve_jobs: Default::default(),
            autoplan_jobs: solve_jobs::SolveJobs::for_auto_plan(),
            context_loads: Default::default(),
            contexts,
            #[cfg(any(feature = "mcp", test))]
            dispatch_cache: Default::default(),
            #[cfg(any(feature = "mcp", test))]
            auto_plans: Default::default(),
        })
    }

    pub fn activities(&self) -> &Arc<ActivityHost> {
        &self.activities
    }

    pub(super) fn catalog_passes(&self) -> metatorio_runtime::factorio::CatalogPasses {
        self.inspections.catalog_passes().clone()
    }

    pub fn try_read<T>(&self, read: impl FnOnce(&Runtime) -> T) -> Result<Option<T>, String> {
        Ok(self.runtime.available()?.map(|runtime| read(&runtime)))
    }
    #[cfg(feature = "mcp")]
    pub(crate) async fn wait_for_startup(&self) {
        // Wait without holding any business lock or a permit during the call.
        drop(self.restoring.read().await);
    }

    pub fn profile_compilers(&self) -> Result<&crate::profiles::Compilers, String> {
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
            .changed(metatorio_runtime::factorio::ID, revision)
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

    /// Initialize an unshared host from a local dump and an optional project
    /// copy. The installed passes may depend on per-session configuration.
    /// Build the catalog with this group, before importing legacy data that
    /// uses its quality order and milestones. Neither path is a save binding.
    pub fn with_local_dump(
        self,
        dump: &Path,
        expected: Option<&str>,
        project: Option<&Path>,
    ) -> Result<Self, String> {
        let (id, store) = load_context_dump_with(dump, expected, &self.catalog_passes())
            .map_err(|e| format!("{} · {e}", dump.display()))?;
        let mut runtime = self.runtime.lock()?;
        runtime
            .install_context(id.clone(), store)
            .map_err(|e| e.to_string())?;
        runtime.set_active_context(Some(id));
        if let Some(path) = project {
            runtime
                .load_document_file(path)
                .map_err(|e| format!("{} · {e}", path.display()))?;
        }
        drop(runtime);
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
