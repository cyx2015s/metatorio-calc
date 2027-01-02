#[cfg(test)]
use metatorio_core::DualVar;
use std::sync::{Mutex, OnceLock};
use std::{collections::HashMap, sync::Arc};

mod access;
mod answer;
mod catalog;
pub use answer::ScopedSolution;
mod calculation;
use metatorio_core::PlanColumn;
use metatorio_factorio_model::{FactoryEnvironment, FactoryFrame};
use metatorio_factorio_project::ResolvedSettings;
mod cleanup;
mod modules;
pub use modules::{BestModulesTask, PreparedBestModules};
mod edit;
mod task;
pub use task::{FactorySnapshot, FactoryTask, SettingsTask};
mod files;
mod review;
use metatorio_factorio_engine::{
    AutoPlanProgress, AutoPlanReport, SolveResult, SolveStatus, planning,
};
pub use review::{MachineReview, MachineReviewSnapshot};
mod prepare;
mod publication;
mod workspace;
pub use edit::EditGuard;
pub use prepare::{NewProjectTask, PreparedProject};
pub use publication::{CommittedAutoPlan, PreparedAutoPlan};

pub use cleanup::PreparedCleanup;

use metatorio_core::{Accessibility, AccessibilityOptions, Accessible, GameState, IdWithQuality};
use metatorio_data::store::PrototypeStore;
use metatorio_data::{LabComponent, PrototypeBaseComponent};
use serde::{Deserialize, Serialize};

use crate::factorio::ProjectLoader;
use metatorio_factorio_candidates::Enumeration;
use metatorio_factorio_candidates::MeasuredGrades;
use metatorio_factorio_catalog::CatalogPasses;
use metatorio_factorio_model::RuntimeError;
use metatorio_factorio_model::id::{FactoryId, MechanicId, ProjectId};
use metatorio_factorio_project::document::{AppDocument, InfiniteTechLevel, ProjectSettings};
use metatorio_factorio_project::message::{
    AppMessage, PlanningAction, ProjectAction, RuntimeCommand,
};
use metatorio_factorio_project::state::{DispatchResult, RuntimeState};

/// Opaque identity of one runtime and its installed document World.
/// Only for comparing in-process snapshots, never for project files or IPC.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub struct WorkspaceId {
    host: u64,
    world: u64,
}

/// An in-process read/commit guard. Changing or reinstalling game data
/// invalidates a solve even when the document bytes did not change.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct InputVersion {
    session: WorkspaceId,
    pub revision: u64,
    pub context_epoch: u64,
}

impl InputVersion {
    pub fn workspace_id(&self) -> WorkspaceId {
        self.session
    }
}

/// 纯运行时命令的执行结果。
#[derive(Debug, Clone, PartialEq)]
pub enum CommandEffect {
    /// 求解、自动规划或清理后的当前表。
    Solve(ScopedSolution),
    /// 无任何产出（既不改文档，也不发射事件）。
    Nothing,
}

/// 面向前端的产能视图：区分**自动推算**与**用户指定**（用户值有虚线边框）。
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ProductivityView {
    /// 每个配方产能项：source = "auto"（自动推算）| "user"（用户指定）。
    pub recipes: Vec<RecipeProductivityView>,
    /// 自动推算的采矿产出加成。
    pub auto_mining: f64,
    /// 最终采矿产出加成（用户覆盖后）。
    pub mining: f64,
    /// 用户对无限科技的研究次数覆盖（2.b）。
    pub infinite_levels: Vec<InfiniteTechLevel>,
    /// 是否忽略自动推算（2.c）。
    pub ignore: bool,
}

/// 单个配方产能项。
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RecipeProductivityView {
    pub recipe: String,
    pub value: f64,
    pub source: String,
}

/// The installed immutable catalog. Lookup projections, including
/// reachability, live as long as this catalog. Drafts cannot substitute it.
///
/// ```compile_fail,E0594
/// fn mix(mut a: metatorio_runtime::ProjectSnapshot, b: metatorio_runtime::ProjectSnapshot) {
///     a.store = b.store.clone();
/// }
/// ```
#[derive(Debug, Clone)]
pub struct InstalledContext {
    pub store: Arc<PrototypeStore>,
    generation: u64,
}

impl InstalledContext {
    pub fn graph(&self) -> metatorio_core::GraphData<'_> {
        metatorio_core::build_graph(&self.store)
    }
}

/// Non-owning cache key for the store installed by `Runtime::install_context`.
/// Each install gets its own outer Arc, even for clones of a sealed catalog.
/// Provider changes and default-context switches have separate generations.
#[derive(Debug, Clone)]
pub struct StoreIdentity(std::sync::Weak<PrototypeStore>);

impl StoreIdentity {
    pub fn of(store: &Arc<PrototypeStore>) -> Self {
        Self(Arc::downgrade(store))
    }

    fn is_live(&self) -> bool {
        self.0.strong_count() > 0
    }
}

impl PartialEq for StoreIdentity {
    fn eq(&self, other: &Self) -> bool {
        self.0.ptr_eq(&other.0)
    }
}

impl Eq for StoreIdentity {}

/// 独立于 GUI 框架的应用运行时。外层宿主可通过互斥锁持有该结构，
/// 并将其产出的命令与事件转发给前端或 MCP 调用方。
///
/// 运行时按稳定的上下文 ID 持有多份游戏原型仓库（`contexts`）。
/// 每个项目可通过 `ProjectDocument::context_id` 固定所属上下文；未固定时回落到当前激活上下文。
#[derive(Debug)]
pub struct Runtime {
    games: metatorio_games::Games,
    catalog_passes: CatalogPasses,
    state: RuntimeState,
    session: edit::Session,
    /// 上下文 id → 原型仓库。用 `Arc` 持有，使「取快照去锁外求解」是
    /// O(1) 的指针拷贝，而不是克隆数百 MB 的 store。
    contexts: HashMap<String, InstalledContext>,
    project_catalogs: catalog::Cache,
    active_context: Option<String>,
    active_generation: u64,
    // Pinned drafts must notice an offline -> installed -> offline cycle
    // for their own store. Unbound drafts follow the default generation.
    removed_generations: HashMap<String, u64>,
    /// Shared only between equal effective research inputs and the same store.
    accessibilities: Arc<Mutex<access::Cache>>,
    /// Catalog and service changes need a stamp even when the World is unchanged.
    context_epoch: u64,
    edit_sessions: Arc<EditSessions>,
}

impl Default for Runtime {
    fn default() -> Self {
        Self::with_games(crate::factorio::bundled()).expect("invalid built-in Factorio imports")
    }
}

impl Runtime {
    /// Create a runtime with an explicit, immutable host installation.
    /// The document does not get to choose or install executable code.
    pub fn with_games(games: metatorio_games::Games) -> Result<Self, RuntimeError> {
        let loader = ProjectLoader::for_games(&games).map_err(RuntimeError::InvalidValue)?;
        Ok(Self::with_loader(&loader))
    }

    /// Reuse the exact prepared installation, including private host imports.
    /// Repeating prepare would give configurable passes a different identity.
    pub fn with_loader(loader: &ProjectLoader) -> Self {
        Self::empty(
            loader.games().clone(),
            loader.catalog_passes().clone(),
            RuntimeState::with_inspectors(loader.settings().clone()),
        )
    }

    fn empty(
        games: metatorio_games::Games,
        catalog_passes: CatalogPasses,
        state: RuntimeState,
    ) -> Self {
        Self {
            games,
            catalog_passes,
            state,
            session: Default::default(),
            contexts: HashMap::new(),
            project_catalogs: Default::default(),
            active_context: None,
            active_generation: 0,
            removed_generations: HashMap::new(),
            accessibilities: Default::default(),
            context_epoch: 0,
            edit_sessions: Default::default(),
        }
    }

    pub fn games(&self) -> &metatorio_games::Games {
        &self.games
    }

    /// Clone this handle before decoding a dump off-lock. Installation
    /// verifies its receipt against the then-current requirements.
    pub fn catalog_passes(&self) -> &CatalogPasses {
        &self.catalog_passes
    }

    /// Reinstallation invalidates in-flight computations even for A → B → A.
    /// Reuse [Self::install_loader] for catalogs loaded by a separate host
    /// or with host-specific import hooks. Binding newly recognized settings
    /// can normalize their saved representation as in [Self::attach_inspectors].
    pub fn install_games(&mut self, games: metatorio_games::Games) -> Result<(), RuntimeError> {
        if self.games.same_instance(&games) {
            return Ok(());
        }
        if self.games.same_imports::<crate::factorio::Project>(&games) {
            self.activate(games);
            return Ok(());
        }
        let loader = ProjectLoader::for_games(&games).map_err(RuntimeError::InvalidValue)?;
        self.install_loader(&loader)
    }

    /// Validate inactive catalogs too: a change of active context or a
    /// history step can expose them without a further load. Binding settings
    /// checks the whole undo/redo stack and is the last fallible operation.
    pub fn install_loader(&mut self, loader: &ProjectLoader) -> Result<(), RuntimeError> {
        if self.games.same_instance(loader.games())
            && self.catalog_passes.same_instance(loader.catalog_passes())
            && self
                .state
                .inspection_registry()
                .equivalent(loader.settings())
        {
            return Ok(());
        }
        for (id, installed) in &self.contexts {
            loader
                .catalog_passes()
                .check_context(id, &installed.store)
                .map_err(RuntimeError::InvalidValue)?;
        }
        self.state.attach_inspectors(loader.settings())?;
        self.catalog_passes = loader.catalog_passes().clone();
        self.activate(loader.games().clone());
        Ok(())
    }

    fn activate(&mut self, games: metatorio_games::Games) {
        self.games = games;
        let generation = self.next_context_epoch();
        for installed in self.contexts.values_mut() {
            installed.generation = generation;
        }
        self.edit_sessions = Default::default();
    }

    pub fn new() -> Self {
        Self::default()
    }

    pub fn with_inspectors(
        registry: metatorio_factorio_project::settings::InspectionRegistry,
    ) -> Self {
        Self {
            state: RuntimeState::with_inspectors(registry),
            ..Default::default()
        }
    }

    pub fn from_document(document: AppDocument) -> Result<Self, RuntimeError> {
        Self::with_document_and_inspectors(document, Default::default())
    }

    pub fn with_document_and_inspectors(
        document: AppDocument,
        registry: metatorio_factorio_project::settings::InspectionRegistry,
    ) -> Result<Self, RuntimeError> {
        Ok(Self {
            state: RuntimeState::with_document_and_inspectors(document, registry)?,
            ..Default::default()
        })
    }

    pub fn input_version(&self) -> InputVersion {
        InputVersion {
            session: self.workspace_id(),
            revision: self.state.revision(),
            context_epoch: self.context_epoch,
        }
    }

    fn next_context_epoch(&mut self) -> u64 {
        self.context_epoch = self
            .context_epoch
            .checked_add(1)
            .expect("context epoch exhausted");
        self.context_epoch
    }

    pub fn dispatch(&mut self, message: AppMessage) -> Result<DispatchResult, RuntimeError> {
        if matches!(
            message,
            AppMessage::Edit {
                action: metatorio_factorio_project::ScopeAction::Solve(
                    metatorio_factorio_project::SolveAction::AutoPlan
                ),
                ..
            }
        ) {
            planning::check_available(&self.games).map_err(RuntimeError::InvalidValue)?;
        }
        if let AppMessage::History { project, action } = message {
            // A historical project may not exist in the current revision.
            // Resolve its pinned catalog against the same live installation.
            let active = self.active_context.as_deref();
            let contexts = &self.contexts;
            let catalogs = &self.project_catalogs;
            return self.state.step_history(project, action, |restored| {
                let id = restored.context_id().or(active)?;
                let base = contexts.get(id)?.store.clone();
                // Broken or absent installations never prevent undo. They
                // cannot supply a verified implicit quality for this step.
                catalogs
                    .resolve(restored.id(), base, restored.process_plans())
                    .ok()
            });
        }
        if let AppMessage::Settings {
            project,
            target,
            action: metatorio_factorio_project::SettingAction::SetDefaultMilestones,
        } = &message
        {
            let store = self.context_arc(*project)?;
            // Research ingredients, invisible labs and visible lab inputs
            // have distinct meanings. Only the last group seeds progression.
            let packs: std::collections::BTreeSet<_> = store
                .query::<LabComponent>()
                .filter(|(lab, _)| {
                    !lab.component::<PrototypeBaseComponent>()
                        .is_some_and(|base| base.hidden)
                })
                .flat_map(|(_, lab)| &lab.inputs)
                .collect();
            let milestones = packs
                .into_iter()
                .map(|name| metatorio_factorio_project::Milestone {
                    node: Accessible::item(name.clone()),
                    unlocked: true,
                })
                .collect();
            return self
                .state
                .assign_prepared::<metatorio_factorio_project::settings::fields::Milestones>(
                    *project,
                    *target,
                    milestones,
                    &store,
                    "默认里程碑",
                );
        }
        if let AppMessage::Project {
            project,
            action: ProjectAction::ConfigureProcesses { .. },
        } = &message
        {
            return self.configure(*project, message);
        }
        if let Some(task) = self.best_modules_task(&message) {
            return task?.resolve()?.commit(self);
        }
        // 设置编辑在 World 里区分删除旧引用和写入新引用，使用同一份原型校验。
        // 其它编辑先校验原型名，找到目标后再检查该设备实际支持的字段。
        // 项目还没绑定/载入上下文时跳过（此时无从校验，也不应阻塞）。
        let store = match &message {
            AppMessage::Application(
                metatorio_factorio_project::ApplicationAction::NewProject { .. },
            ) => self
                .active_context()
                .and_then(|id| self.context_arc_by_id(id)),
            AppMessage::Project {
                action: ProjectAction::SetContext { context },
                project,
            } => context
                .as_deref()
                .or(self.active_context())
                .and_then(|id| self.context_arc_by_id(id))
                .map(|base| self.project_store(*project, base))
                .transpose()?,
            _ => message
                .project()
                .filter(|p| self.context_generation(*p).is_some())
                .map(|p| self.context_arc(p))
                .transpose()?,
        };
        self.state
            .dispatch_in(message, store.as_deref(), self.active_context.as_deref())
    }

    /// 按稳定上下文 ID 注册已加载的原型仓库。
    pub fn install_context(
        &mut self,
        context_id: String,
        prototype: PrototypeStore,
    ) -> Result<(), RuntimeError> {
        self.catalog_passes
            .check_context(&context_id, &prototype)
            .map_err(RuntimeError::InvalidValue)?;
        let store = Arc::new(prototype);
        let generation = self.next_context_epoch();
        self.project_catalogs.clear();
        self.removed_generations.remove(&context_id);
        self.contexts
            .insert(context_id, InstalledContext { store, generation });
        Ok(())
    }

    /// 从内存移除指定上下文的仓库（不影响磁盘缓存）。
    pub fn remove_context(&mut self, context_id: &str) {
        let removed = self.contexts.remove(context_id).is_some();
        if removed {
            self.project_catalogs.clear();
        }
        let active = self.active_context.as_deref() == Some(context_id);
        if !removed && !active {
            return;
        }
        let generation = self.next_context_epoch();
        if removed {
            // Only open projects may have outstanding valid edit guards.
            let pinned: std::collections::HashSet<_> = self
                .state
                .project_bindings()
                .filter_map(|(_, context)| context)
                .collect();
            self.removed_generations
                .retain(|id, _| pinned.contains(id.as_str()));
            if pinned.contains(context_id) {
                self.removed_generations
                    .insert(context_id.to_owned(), generation);
            }
        }
        if active {
            self.active_generation = generation;
            self.active_context = None;
        }
    }

    /// 未固定上下文的项目所使用的默认激活上下文。
    pub fn set_active_context(&mut self, context_id: Option<String>) {
        if self.active_context != context_id {
            self.active_generation = self.next_context_epoch();
        }
        self.active_context = context_id;
    }

    pub fn active_context(&self) -> Option<&str> {
        self.active_context.as_deref()
    }

    /// 当前已加载到内存中的全部上下文 ID。
    pub fn context_ids(&self) -> impl Iterator<Item = &str> {
        self.contexts.keys().map(String::as_str)
    }

    /// Identity of the installed prototype store. Unlike a project's edit
    /// generation, this does not change when the active context switches.
    pub fn installation_generation(&self, id: &str) -> Option<u64> {
        self.contexts.get(id).map(|installed| installed.generation)
    }

    pub fn store_identity(&self, id: &str) -> Option<StoreIdentity> {
        self.contexts.get(id).map(|i| StoreIdentity::of(&i.store))
    }

    /// 获取指定上下文 ID 在内存中的原型仓库（若已加载）。
    pub fn context_store_by_id(&self, id: &str) -> Option<&PrototypeStore> {
        self.contexts
            .get(id)
            .map(|installed| installed.store.as_ref())
    }

    /// [`Self::context_store_by_id`] 的 `Arc` 版本（取快照用，O(1)）。
    pub fn context_arc_by_id(&self, id: &str) -> Option<Arc<PrototypeStore>> {
        self.contexts
            .get(id)
            .map(|installed| installed.store.clone())
    }

    // Pinned projects follow only the installed store. A project following
    // the default must also notice A -> B -> A even if A was never unloaded.
    fn installed(
        &self,
        binding: Option<&str>,
    ) -> Result<(&str, &InstalledContext, u64), RuntimeError> {
        let (id, active) = match binding {
            Some(id) => (id, 0),
            None => (
                self.active_context
                    .as_deref()
                    .ok_or(RuntimeError::DataNotLoaded)?,
                self.active_generation,
            ),
        };
        let (key, installed) = self
            .contexts
            .get_key_value(id)
            .ok_or_else(|| RuntimeError::ContextNotFound(id.to_owned()))?;
        Ok((key.as_str(), installed, active.max(installed.generation)))
    }

    /// Read document, history and store identities under the same lock.
    /// These process-local generations never enter project files or history.
    pub fn sync_document(&self, base: Option<u64>) -> metatorio_factorio_project::DocumentSync {
        self.sync_task(base)()
    }

    /// Pin the publication and its host identities together. A full IPC frame
    /// may then be materialized without holding the application mutex.
    pub fn sync_task(
        &self,
        base: Option<u64>,
    ) -> impl FnOnce() -> metatorio_factorio_project::DocumentSync + Send + use<> {
        let session = self.workspace_id().wire_session();
        let mut qualities = Vec::new();
        let mut online = Vec::new();
        let mut offline = Vec::new();
        for (project, binding) in self.state.project_bindings() {
            if let Ok((_, installed, generation)) = self.installed(binding) {
                online.push((project, generation));
                if installed.store.quality_order().len() > 1
                    && let Ok(store) = self.project_store(project, installed.store.clone())
                {
                    qualities.push((project, store));
                }
            } else {
                offline.push((project, self.offline_generation(binding)));
            }
        }
        let task = self.state.sync_task(base, qualities);
        move || {
            let mut sync = task();
            sync.session = session;
            sync.context_generations = online;
            sync.offline_generations = offline;
            sync
        }
    }

    fn offline_generation(&self, binding: Option<&str>) -> u64 {
        match binding {
            None => self.active_generation,
            Some(id) => self
                .removed_generations
                .get(id)
                .copied()
                .unwrap_or_default(),
        }
    }

    fn edit_generation(&self, binding: Option<&str>) -> u64 {
        self.installed(binding)
            .map(|(_, _, generation)| generation)
            .unwrap_or_else(|_| self.offline_generation(binding))
    }

    pub fn context_generation(&self, project: ProjectId) -> Option<u64> {
        self.installed(self.state.project_context(project).ok()?)
            .ok()
            .map(|(_, _, generation)| generation)
    }

    /// 计算并缓存项目的可达性结果（选择器过滤 / 自动规划过滤共用）。
    ///
    /// 里程碑来自 `ProjectSettings.milestones`，`unlocked` 是**强制覆盖**：
    /// - `unlocked = true` → 强制可达（并入根种子，最终结果保证可达）；
    /// - `unlocked = false` → 强制不可达（剪枝，最终结果保证不可达）；
    /// - `all_accessible`：无视一切，全可达。
    pub fn project_accessibility(
        &self,
        project_id: ProjectId,
    ) -> Result<Accessibility, RuntimeError> {
        let snapshot = self.project_settings_snapshot(project_id)?;
        let result = snapshot.resolve_accessibility().clone();
        self.cache_accessibility_if_current(&snapshot);
        Ok(result)
    }

    /// 面向前端的产能视图：自动推算 + 用户覆盖，按来源区分。
    ///
    /// 重计算可锁外执行：见 [`Runtime::project_settings_snapshot`] + [`productivity_view`]。
    pub fn project_productivity(
        &mut self,
        project_id: ProjectId,
    ) -> Result<ProductivityView, RuntimeError> {
        let snapshot = self.project_settings_snapshot(project_id)?;
        let view = productivity_view(&snapshot);
        self.cache_accessibility_if_current(&snapshot);
        Ok(view)
    }

    /// 里程碑节点按依赖关系**拓扑排序**（依赖在前），供 UI 按序展示。
    /// `unlocked` 状态随节点保留；依赖环内的节点按原序附加。
    ///
    /// 重计算可锁外执行：见 [`Runtime::project_settings_snapshot`] + [`ordered_milestones`]。
    pub fn ordered_project_milestones(
        &mut self,
        project_id: ProjectId,
    ) -> Result<Vec<metatorio_factorio_project::document::Milestone>, RuntimeError> {
        let snapshot = self.project_settings_snapshot(project_id)?;
        Ok(ordered_milestones(&snapshot))
    }

    /// 同步构造完整输入。持有宿主锁时用 [Runtime::factory_task]，解锁后再解析。
    pub fn factory_snapshot(
        &self,
        project_id: ProjectId,
        factory_id: FactoryId,
    ) -> Result<FactorySnapshot, RuntimeError> {
        self.factory_task(project_id, factory_id)?.resolve()
    }

    /// The same selection as a solve, without building a graph or
    /// requiring an online catalog to inspect the document.
    pub fn effective_settings(
        &self,
        project: ProjectId,
        target: FactoryId,
    ) -> Result<metatorio_factorio_project::ResolvedSettings, RuntimeError> {
        match self.context_generation(project) {
            Some(_) => {
                self.state
                    .resolved_inputs(project, Some(target), &*self.context_arc(project)?)
            }
            None => self.state.resolved_settings(project, Some(target)),
        }
    }

    /// Report the quality actually used by expansion, including references
    /// implicit in old projects. A missing catalog has no verifiable limit.
    /// No accessibility graph, speculative edit or disk mutation is needed.
    pub fn effective_quality_limit(
        &self,
        project: ProjectId,
        target: Option<FactoryId>,
    ) -> Result<Option<String>, RuntimeError> {
        self.quality_limit_task(project, target)()
    }

    /// Pin the document and its bound catalog together. Run the sparse
    /// quality scan after releasing the host lock, just like `sync_task`.
    pub fn quality_limit_task(
        &self,
        project: ProjectId,
        target: Option<FactoryId>,
    ) -> impl FnOnce() -> Result<Option<String>, RuntimeError> + Send + use<> {
        let source = self.state.project_context(project).and_then(|binding| {
            self.installed(binding)
                .ok()
                .map(|(_, context, _)| {
                    self.project_store(project, context.store.clone())
                        .map(|store| (self.state.read_snapshot(), store))
                })
                .transpose()
        });
        move || {
            let Some((snapshot, store)) = source? else {
                return Ok(None);
            };
            let order = store.quality_order();
            let (all, limit) = snapshot.quality_inputs(project, target, &store)?;
            Ok(order.get(max_quality_index(order, all, limit)).cloned())
        }
    }

    /// Use an already resolved view without a second scan of the project's rows.
    /// The settings and the store must belong to the same game context.
    pub fn resolved_quality_limit<'a>(
        resolved: &metatorio_factorio_project::ResolvedSettings,
        store: &'a PrototypeStore,
    ) -> Option<&'a str> {
        let order = store.quality_order();
        let settings = &resolved.settings;
        let index = max_quality_index(
            order,
            settings.all_accessible,
            settings.quality_limit.as_deref(),
        );
        order.get(index).map(String::as_str)
    }

    /// Read project defaults. A factory or universe must use settings_snapshot
    /// with its explicit target instead.
    pub fn project_settings_snapshot(
        &self,
        project_id: ProjectId,
    ) -> Result<ProjectSnapshot, RuntimeError> {
        self.settings_snapshot(project_id, None)
    }

    /// A scoped calculation takes only the effective settings and its own
    /// production rows. Unrelated factories stay in the editor history.
    pub fn settings_snapshot(
        &self,
        project: ProjectId,
        target: Option<FactoryId>,
    ) -> Result<ProjectSnapshot, RuntimeError> {
        self.settings_task(project, target)?.resolve()
    }

    /// Synchronous numeric read. Hosts sharing a runtime lock should capture
    /// [Runtime::calculation] first and resolve it on a worker.
    pub fn solve(
        &self,
        project: ProjectId,
        target: FactoryId,
    ) -> Result<ScopedSolution, RuntimeError> {
        let input = self.factory_snapshot(project, target)?;
        let solved = input.solve()?;
        self.cache_accessibility_if_current(&input);
        Ok(solved)
    }

    /// Publish the plan once, then solve the committed table. Asynchronous
    /// hosts instead capture [Runtime::factory_task] and check the write.
    pub fn auto_plan(
        &mut self,
        project: ProjectId,
        target: FactoryId,
    ) -> Result<ScopedSolution, RuntimeError> {
        let prepared = self
            .factory_snapshot(project, target)?
            .prepare_auto_plan(|_| {})?;
        let report = prepared.publish(self)?.report;
        let mut result = self.solve(project, target)?;
        result.attach_plan(report);
        Ok(result)
    }

    /// Execute a numerical request directly in a detached runtime.
    pub fn run_command(&mut self, command: &RuntimeCommand) -> Result<CommandEffect, RuntimeError> {
        match command {
            RuntimeCommand::Recompute { project, target } => {
                self.solve(*project, *target).map(CommandEffect::Solve)
            }
            RuntimeCommand::AutoPlan { project, target } => {
                self.auto_plan(*project, *target).map(CommandEffect::Solve)
            }
            RuntimeCommand::Cleanup {
                project,
                target,
                action,
            } => {
                let snapshot = self.factory_snapshot(*project, *target)?;
                let (written, witnesses) = snapshot.prepare_cleanup(*action)?.apply(self)?;
                if !written.commands.contains(&RuntimeCommand::Recompute {
                    project: *project,
                    target: *target,
                }) {
                    return Ok(CommandEffect::Nothing);
                }
                let mut result = self.solve(*project, *target)?;
                if let Some(count) = witnesses {
                    result.record_witnesses(count);
                }
                Ok(CommandEffect::Solve(result))
            }
        }
    }
}

/// 项目级读取快照：与 [`FactorySnapshot`] 同构，但不需要工厂。
///
/// 供可达性 / 产能 / 里程碑排序等**只读重计算**在锁外执行——这些计算在
/// 大型 mod 上下文里可能需要首次构建依赖图，不应占着 runtime 锁。
///
/// Even after detaching a task, its resolved settings, sources and guards
/// stay together. Edit the World to request a different set of inputs.
///
/// ```compile_fail,E0594
/// fn retarget(mut s: metatorio_runtime::ProjectSnapshot) {
///     s.selected.settings.all_accessible = true;
/// }
/// ```
#[derive(Debug, Clone)]
pub struct ProjectSnapshot(Arc<ProjectInputs>);

impl std::ops::Deref for ProjectSnapshot {
    type Target = ProjectInputs;
    fn deref(&self) -> &Self::Target {
        &self.0
    }
}

/// One immutable set of project inputs shared by a task and its clones.
#[derive(Debug)]
pub struct ProjectInputs {
    pub games: metatorio_games::Games,
    session: WorkspaceId,
    pub project: ProjectId,
    /// 快照依据的文档版本。
    pub revision: u64,
    /// Catalog or service changes outside document history.
    pub context_epoch: u64,
    /// 本次读取实际使用的数据目录。跟随全局的项目仍将 context_id 保存为 None。
    pub resolved_context_id: String,
    /// 当前项目实际使用的游戏数据的代次。
    pub context_generation: u64,
    installed: InstalledContext,
    /// 当可达性缓存未命中时，基于项目配置派生的计算选项。
    accessibility_options: AccessibilityOptions,
    /// A hit from the bounded cache or a private result computed by a worker.
    /// Only completion under the original guard can publish it to the runtime.
    accessibility: OnceLock<Accessibility>,
    /// Selected once from this version of the World, including inherited
    /// settings, sibling quality floors and host-defined inspector fields.
    pub selected: ResolvedSettings,
}

#[derive(Default, Debug)]
struct EditSessions {
    factory: metatorio_solver::EditSession,
    prepared: calculation::FactorySlot,
}

impl std::ops::Deref for ProjectInputs {
    type Target = InstalledContext;
    fn deref(&self) -> &Self::Target {
        &self.installed
    }
}

impl ProjectSnapshot {
    pub(crate) fn has_project_bindings(&self) -> bool {
        metatorio_core::Processes::active(&self.store)
            .needs_bindings(&self.accessibility_options.connections)
    }

    pub fn workspace_id(&self) -> WorkspaceId {
        self.session
    }

    /// 快照是否已携带热可达性缓存。
    pub fn has_cached_accessibility(&self) -> bool {
        self.accessibility.get().is_some()
    }

    /// The only reachability basis for this capture and all its clones.
    /// Heavy initialization happens on demand, never in the cache publisher.
    pub fn resolve_accessibility(&self) -> &Accessibility {
        self.accessibility
            .get_or_init(|| self.graph().compute(&self.accessibility_options))
    }

    /// A cancelled worker must not start a cold graph build. If cancellation
    /// arrived during the build, stop before expanding any production rows.
    fn prepare_solve(&self) -> Result<(), RuntimeError> {
        check_solve_cancelled()?;
        if !self.has_cached_accessibility() {
            self.resolve_accessibility();
            check_solve_cancelled()?;
        }
        Ok(())
    }
}

/// 纯函数：面向前端的产能视图（自动推算 + 用户覆盖，按来源区分）。
pub fn productivity_view(snapshot: &ProjectSnapshot) -> ProductivityView {
    let accessibility = snapshot.resolve_accessibility();
    let store = &snapshot.store;
    let settings = &snapshot.selected.settings;
    let levels: Vec<(String, u32)> = settings
        .infinite_levels
        .iter()
        .map(|level| (level.tech.clone(), level.level))
        .collect();
    // 纯自动基准（不含用户无限等级）——用于展示"自动推算"。
    let pure_auto = metatorio_core::productivity::compute_productivity(
        store,
        accessibility,
        &[],
        settings.ignore_productivity,
    );
    // 最终（含用户无限等级 2.b）。
    let with_levels = metatorio_core::productivity::compute_productivity(
        store,
        accessibility,
        &levels,
        settings.ignore_productivity,
    );

    // 合并展示列表：with_levels 基准，用户 2.a 替换同名项。
    let mut recipes: Vec<RecipeProductivityView> = with_levels
        .recipe_productivity
        .iter()
        .map(|(recipe, value)| RecipeProductivityView {
            recipe: recipe.clone(),
            value: *value,
            source: "auto".to_string(),
        })
        .collect();
    for user in &settings.recipe_productivity {
        if let Some(entry) = recipes.iter_mut().find(|r| r.recipe == user.recipe) {
            entry.value = user.productivity;
            entry.source = "user".to_string();
        } else {
            recipes.push(RecipeProductivityView {
                recipe: user.recipe.clone(),
                value: user.productivity,
                source: "user".to_string(),
            });
        }
    }
    recipes.sort_by(|a, b| a.recipe.cmp(&b.recipe));

    // 采矿：用户设定的固定值（非 0）替换自动推算值。
    let mining = if settings.mining_productivity != 0.0 {
        settings.mining_productivity
    } else {
        with_levels.mining_productivity
    };

    ProductivityView {
        recipes,
        auto_mining: pure_auto.mining_productivity,
        mining,
        infinite_levels: settings.infinite_levels.clone(),
        ignore: settings.ignore_productivity,
    }
}

/// 纯函数：里程碑按依赖关系**拓扑排序**（依赖在前），`unlocked` 随节点保留；
/// 依赖环内的节点按原序附加。
pub fn ordered_milestones(
    snapshot: &ProjectSnapshot,
) -> Vec<metatorio_factorio_project::document::Milestone> {
    let settings = &snapshot.selected.settings;
    let nodes: Vec<Accessible> = settings.milestones.iter().map(|m| m.node.clone()).collect();
    let order = snapshot.graph().milestone_order(&nodes);
    order
        .into_iter()
        .map(|node| {
            settings
                .milestones
                .iter()
                .find(|m| m.node == node)
                .cloned()
                .unwrap_or(metatorio_factorio_project::document::Milestone {
                    node,
                    unlocked: true,
                })
        })
        .collect()
}

use metatorio_factorio_model::check_solve_cancelled;
impl ProjectSnapshot {
    // The version travels with every projection, including synchronous
    // snapshots, reports, paged quotes and prepared writes.
    pub(crate) fn version(&self) -> InputVersion {
        InputVersion {
            session: self.session,
            revision: self.revision,
            context_epoch: self.context_epoch,
        }
    }

    /// Effective production rules before local surface effects. Sibling rows
    /// have already contributed to the quality floor during World resolution.
    pub fn base_game_state(&self) -> GameState {
        let access = self.resolve_accessibility();
        let mut game = production_game(&self.store, &self.selected.settings, access);
        game.connections = self.accessibility_options.connections.clone();
        metatorio_factorio_candidates::launch::preferences(
            &self.store,
            &mut game,
            access,
            self.selected.planning.ignore_surface_conditions,
        );
        game
    }

    /// Use the already selected project layer, including the quality floor
    /// contributed by sibling factories. A draft row cannot replace it.
    pub fn factory_game_state(&self, environment: &FactoryEnvironment) -> GameState {
        let game = self.base_game_state();
        metatorio_factorio_candidates::with_factory_environment(&self.store, environment, game)
    }
}

impl FactorySnapshot {
    pub fn game_state(&self) -> GameState {
        self.factory_game_state(self.scope().factory_environment())
    }
}

/// Full physical choices, before compact grouping or pricing. Addressed
/// operations remain distinct, including operations with identical recipes.
pub fn factory_candidates(snapshot: &FactorySnapshot) -> Result<Vec<PlanColumn>, RuntimeError> {
    let input = snapshot.factory_inputs();
    let (entries, _) = input.enumerate(
        MeasuredGrades::saved(&input.frame().budgets),
        &mut Enumeration::exhaustive(),
    )?;
    Ok(entries.into_iter().map(|r| r.mechanic).collect())
}
/// 一次求解结果里每机制的用量。
///
/// `SolveStatus::Solved.mechanics` 只含真实机制（含取值为 0 的），所以每个
/// 进了 LP 的机制都会有一条记录；没进 LP 的（disabled 等）不出现。清理
/// （Cleanup）的判据是「用量**恰为 0**」——单纯形后端给顶点解，未用到的变量就是
/// 精确的 0，不用阈值。
///
/// 求解不是 `Solved` 时返回 `None`：此时没有任何"这个机制用没用"的信息，
/// 调用方必须**拒绝清理**，否则拿空表会把机制删光。
pub fn mechanic_usage(result: &SolveResult) -> Option<HashMap<MechanicId, f64>> {
    let SolveStatus::Solved { mechanics, .. } = &result.status else {
        return None;
    };
    let mut used: HashMap<MechanicId, f64> = HashMap::new();
    for solution in mechanics {
        *used.entry(solution.mechanic).or_default() += solution.amount.max(0.0);
    }
    Some(used)
}

fn max_quality_index(order: &[String], all_accessible: bool, limit: Option<&str>) -> usize {
    if all_accessible {
        order.len().saturating_sub(1)
    } else {
        limit
            .and_then(|quality| order.iter().position(|q| q == quality))
            .unwrap_or(0)
    }
}

fn production_game(
    prototype: &PrototypeStore,
    settings: &ProjectSettings,
    accessibility: &Accessibility,
) -> GameState {
    let mut game = GameState::catalog(prototype);
    game.reactor_neighbours = settings.reactor_neighbours.clone();
    game.max_quality = max_quality_index(
        &game.qualities,
        settings.all_accessible,
        settings.quality_limit.as_deref(),
    );
    let productivity = productivity_for_game(prototype, settings, accessibility);
    game.mining_productivity = productivity.mining_productivity;
    game.recipe_productivity = productivity.recipe_productivity;
    game
}

/// 计算项目的最终配方/采矿产能（自动推算 + 用户覆盖）。
///
/// 复用调用方算好的 `accessibility`（避免在求解/悬停等高频路径重复
/// `compute_accessibility`）。
fn productivity_for_game(
    prototype: &PrototypeStore,
    settings: &ProjectSettings,
    accessibility: &metatorio_core::Accessibility,
) -> metatorio_core::ProductivityResult {
    let levels: Vec<(String, u32)> = settings
        .infinite_levels
        .iter()
        .map(|level| (level.tech.clone(), level.level))
        .collect();
    let auto = metatorio_core::productivity::compute_productivity(
        prototype,
        accessibility,
        &levels,
        settings.ignore_productivity,
    );

    // 2.a：用户固定配方值**替换**该配方的自动推算值。
    let mut recipe_productivity = auto.recipe_productivity;
    for user in &settings.recipe_productivity {
        recipe_productivity.insert(user.recipe.clone(), user.productivity);
    }

    // 采矿：用户设定的固定值（非 0）替换自动推算值。
    let mining_productivity = if settings.mining_productivity != 0.0 {
        settings.mining_productivity
    } else {
        auto.mining_productivity
    };

    metatorio_core::ProductivityResult {
        recipe_productivity,
        mining_productivity,
    }
}

#[cfg(test)]
mod project_tests;
