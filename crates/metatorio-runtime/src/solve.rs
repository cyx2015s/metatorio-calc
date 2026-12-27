use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};
use std::{collections::HashMap, sync::Arc};

mod access;
mod cleanup;
mod edit;
mod files;
mod prepare;
pub use prepare::PreparedProject;
pub(crate) mod inputs;
pub use edit::EditGuard;
pub(crate) mod support;

pub use cleanup::PreparedCleanup;
pub use files::{ProjectImport, parse_document_file, stage_document_file, write_document_file};
pub(crate) use files::{check_setting_fields, strict_input};

use metatorio_core::{
    Accessibility, AccessibilityOptions, Accessible, Context, DualVar, Flow, GameState,
    IdWithQuality, Mechanic,
};
use metatorio_data::store::{PrototypeGroup, PrototypeStore};
use metatorio_data::{FluidComponent, LabComponent, PrototypeBaseComponent};
use metatorio_solver::{AIndexMap, ItemIdent, SolverData, SolverSolution};
use serde::{Deserialize, Serialize};

use crate::auto_plan::Enumeration;
use crate::document::{
    AppDocument, FactoryDocument, InfiniteTechLevel, ProjectDocument, ProjectSettings,
};
use crate::id::{FactoryId, MechanicId, ProjectId};
use crate::message::{
    AppMessage, ApplicationAction, PlanningAction, ProjectAction, RuntimeCommand,
};
use crate::state::{DispatchResult, RuntimeError, RuntimeState};

/// 真实生产单元各占一个变量；虚拟转换流按独立索引编号。
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum ExpandedVarId {
    Mechanic(MechanicId),
    Conversion(usize),
}

impl ExpandedVarId {
    pub fn mechanic(self) -> Option<MechanicId> {
        match self {
            Self::Mechanic(id) => Some(id),
            Self::Conversion(_) => None,
        }
    }
}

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
    pub accessibility_epoch: u64,
}

#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SolveResult {
    /// 用于检验过期前端事件的文档版本。
    #[serde(default)]
    pub revision: u64,
    pub project: ProjectId,
    pub factory: FactoryId,
    pub status: SolveStatus,
    /// 求解/自动规划的诊断记录（剪枝决策、后端退路）。
    ///
    /// 动机：求解器与自动规划里有多处**启发式**剪枝（变量剪枝、候选回写
    /// 阈值）。极端 mod 下如果结果看起来「少了一条关键机制」，必须能判断它是
    /// 被剪枝丢掉的，还是根本没有候选 / 真的不可解。应用没有安装 logger
    /// （log 宏是空操作），所以这些决策随结果返回给 GUI / MCP，而不是只写日志。
    #[serde(default)]
    pub report: SolveDiagnostics,
}

/// 见 [`SolveResult::report`]。
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct SolveDiagnostics {
    /// Only meaningful inside the originating Runtime. Never stamp a
    /// completed result with the context at delivery time.
    #[serde(skip)]
    pub accessibility_epoch: u64,
    /// Effective game data at capture, for clients that can receive
    /// solve events after the active or installed store has changed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub context_generation: Option<u64>,
    /// 自动规划可用范围说明（例如抽象能源外供无法替代某台设备的实际流体）。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub planning_notices: Vec<String>,
    /// 按工厂保存的预算顺序返回实际用量，避免用净流量估算外购或总用电。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub budgets: Vec<crate::analysis::BudgetUsage>,
    /// 求解变量数 / 解里非零的变量数（顶点解下就是支撑集大小）。
    pub variables_before: usize,
    pub variables_after: usize,
    #[serde(default)]
    pub solver: metatorio_solver::LpSolver,
    /// 自动规划回写候选的过滤阈值与数量。
    pub writeback_cutoff: f64,
    pub candidates_total: usize,
    pub candidates_considered: usize,
    pub candidates_used: usize,
    /// 为使原解的温度转换可重算，额外保留的候选解零负荷配置数。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub temperature_witnesses: Option<usize>,
}

impl SolveDiagnostics {
    /// 从求解器报告构造（自动规划的回写字段随后补齐）。
    pub(crate) fn from_solver(report: metatorio_solver::SolveReport) -> Self {
        Self {
            variables_before: report.variables_before,
            variables_after: report.variables_after,
            solver: report.solver,
            ..Self::default()
        }
    }
}

#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum SolveStatus {
    Solved {
        cost: f64,
        mechanics: Vec<MechanicSolution>,
        flows: Vec<FlowBalance>,
    },
    NotSolved {
        no_provider: Vec<DualVar>,
        no_consumer: Vec<DualVar>,
        description: String,
    },
}

#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MechanicSolution {
    pub mechanic: MechanicId,
    pub amount: f64,
    /// `amount / scale`：剔除逐变量 Ruiz 缩放后的**可比量**。
    ///
    /// 判断「这条机制几乎没被用到」请用它，而不是表观 `amount`——单次产出
    /// 大的配方表观量小但实际很重要。
    pub rate: f64,
    /// 单台实例成本（机器碰撞箱面积；无数据时 16.0）。
    pub cost: f64,
    /// 该变量的 Ruiz 均衡缩放系数（`rate = amount / scale`）。
    pub scale: f64,
    /// 展开阶段引入的「转换流」辅助变量：`mechanic` 为 `u64::MAX`，
    /// **不对应文档里的任何机制**，不要拿它去查机制。
    pub is_virtual: bool,
}

#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FlowBalance {
    pub flow: DualVar,
    pub amount: f64,
    /// `amount / scale`：内部可比量，判断「接近 0」用它。
    pub rate: f64,
    /// 该物品平衡约束的 Ruiz 缩放系数（dual_scale）。
    pub scale: f64,
}

/// 执行一个 `RuntimeCommand` 后的结构化产出，供外层（Tauri 的 execute_command
/// 或未来的 MCP 工具）**统一**消费。MCP 传 `AppMessage` → `dispatch` 得
/// `RuntimeCommand` → 调 `Runtime::run_command`，无需依赖框架。
#[derive(Debug, Clone, PartialEq)]
pub enum CommandEffect {
    UniverseSolve(crate::universe::UniverseSolveResult),
    /// 求解/自动规划的结果（Recompute / AutoPlan）。
    Solve(SolveResult),
    /// 运行时内部操作（校验/回退/钳制/清理等）：已改动文档，但无对外结果；
    /// 外层可刷新文档。
    Mutated,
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

#[derive(Debug)]
struct InstalledContext {
    store: Arc<PrototypeStore>,
    generation: u64,
}

/// 独立于 GUI 框架的应用运行时。外层宿主可通过互斥锁持有该结构，
/// 并将其产出的命令与事件转发给前端或 MCP 调用方。
///
/// 运行时按稳定的上下文 ID 持有多份游戏原型仓库（`contexts`）。
/// 每个项目可通过 `ProjectDocument::context_id` 固定所属上下文；未固定时回落到当前激活上下文。
#[derive(Debug, Default)]
pub struct Runtime {
    pub state: RuntimeState,
    session: edit::Session,
    /// 上下文 id → 原型仓库。用 `Arc` 持有，使「取快照去锁外求解」是
    /// O(1) 的指针拷贝，而不是克隆数百 MB 的 store。
    contexts: HashMap<String, InstalledContext>,
    active_context: Option<String>,
    active_generation: u64,
    // Pinned drafts must notice an offline -> installed -> offline cycle
    // for their own store. Unbound drafts follow the default generation.
    removed_generations: HashMap<String, u64>,
    /// Shared only between equal effective research inputs and the same store.
    accessibilities: Mutex<access::Cache>,
    /// 可达性失效代次。新的数据源或可达性设置提交后，锁外算出的可达性
    /// 只有代次未变才允许回填，否则会写进过期值。
    accessibility_epoch: AtomicU64,
    /// 上下文 → 可达性依赖图（一次构建缓存，供 milestone_order /
    /// compute_accessibility 复用，避免每交互重建全图）。
    graph_cache: Mutex<HashMap<String, Arc<metatorio_core::GraphData>>>,
    edit_sessions: Arc<EditSessions>,
}

impl Runtime {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn with_inspectors(registry: crate::settings::InspectionRegistry) -> Self {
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
        registry: crate::settings::InspectionRegistry,
    ) -> Result<Self, RuntimeError> {
        Ok(Self {
            state: RuntimeState::with_document_and_inspectors(document, registry)?,
            ..Default::default()
        })
    }

    pub fn input_version(&self) -> InputVersion {
        InputVersion {
            session: self.session_key(),
            revision: self.state.revision,
            accessibility_epoch: self.accessibility_epoch.load(Ordering::SeqCst),
        }
    }

    /// 使尚未回填的计算失效。缓存按实际输入索引，可继续服务其它工厂。
    fn invalidate_accessibility(&self) {
        // Old entries are keyed by their full inputs and bounded by the cache.
        self.accessibility_epoch.fetch_add(1, Ordering::SeqCst);
    }

    pub fn dispatch_scoped_mechanic(
        &mut self,
        universe: Option<crate::UniverseId>,
        message: AppMessage,
    ) -> Result<DispatchResult, RuntimeError> {
        let message = if let (
            Some(universe),
            AppMessage::Factory {
                project,
                action: crate::message::FactoryAction::Mechanic { mechanic, action },
                ..
            },
        ) = (universe, &message)
        {
            AppMessage::Universe {
                project: *project,
                universe,
                action: crate::message::UniverseAction::Mechanic {
                    mechanic: *mechanic,
                    action: action.clone(),
                },
            }
        } else {
            message
        };
        self.dispatch(message)
    }
    pub fn dispatch(&mut self, message: AppMessage) -> Result<DispatchResult, RuntimeError> {
        let affects_access = message_affects_accessibility(&message);
        let receipt = self.reduce(message)?;
        if receipt.changed && affects_access {
            self.invalidate_accessibility();
        }
        Ok(receipt)
    }

    fn reduce(&mut self, message: AppMessage) -> Result<DispatchResult, RuntimeError> {
        if let AppMessage::History(action) = message {
            // A historical project may not exist in the current revision.
            // Resolve its pinned catalog against the same live installation.
            let active = self.active_context.as_deref();
            let contexts = &self.contexts;
            return self.state.step_history(action, |doc| {
                let id = doc.context_id.as_deref().or(active)?;
                contexts.get(id).map(|installed| installed.store.as_ref())
            });
        }
        // 「默认里程碑」要从原型仓库（实验室 LabComponent.inputs）推导集合，
        // 而 reducer 不持有 store，因此在进入 reducer 之前就地解析并改文档。
        // 这样它和普通消息共享同一条管线：finish 的 revision/dirty/Persist/
        // Recompute，以及 app 层的命令执行与广播。（历史上它是 Tauri 命令的
        // 直接方法调用，既不落盘也不重解。）
        if let AppMessage::Project {
            project,
            action: ProjectAction::SetDefaultMilestones,
        } = &message
        {
            return self.set_default_milestones(*project);
        }
        // 进入 reducer 之前先校验消息引用的原型名（配方/机器/物品/品质/…）。
        // 同一份原型也供 reducer 在找到编辑目标后检查该设备实际支持的字段。
        // 项目还没绑定/载入上下文时跳过（此时无从校验，也不应阻塞）。
        let store = match &message {
            AppMessage::Project {
                action: ProjectAction::SetContext { context },
                ..
            } => context
                .as_deref()
                .or(self.active_context())
                .and_then(|id| self.context_arc_by_id(id)),
            _ => message
                .project()
                .and_then(|project| self.context_arc(project).ok()),
        };
        if let Some(store) = store.as_deref() {
            crate::validate::validate_message(store, &message)?;
        }
        if let AppMessage::Settings {
            project,
            target,
            action: crate::SettingAction::Set(edit),
        } = &message
        {
            let prepared = match &**edit {
                ProjectAction::SetDefaultMilestones => {
                    Some(crate::SettingValue::new::<
                        crate::settings::fields::Milestones,
                    >(self.default_milestones(*project)?))
                }
                ProjectAction::Planning(PlanningAction::UseBestModules { quality }) => {
                    let snapshot = self.settings_snapshot(*project, Some(*target))?;
                    let access = snapshot.resolve_accessibility();
                    let modules = crate::auto_plan::best_modules(&snapshot.store, &access, quality);
                    self.cache_accessibility_if_current(&snapshot, access);
                    Some(crate::SettingValue::new::<
                        crate::settings::fields::EnumerateModules,
                    >(modules))
                }
                _ => None,
            };
            if let Some(value) = prepared {
                let store = self.context_arc(*project)?;
                return self.state.set_local_value(*project, *target, value, &store);
            }
        }
        // 「使用最佳插件」要遍历仓库（每类别最高 tier）并按可达性过滤，同样在
        // 进入 reducer 之前解析。放在校验之后，品质参数照常先被校验。
        if let AppMessage::Project {
            project,
            action: ProjectAction::Planning(PlanningAction::UseBestModules { quality }),
        } = &message
        {
            return self.use_best_modules(*project, quality.clone());
        }
        self.state.dispatch_with_store(message, store.as_deref())
    }

    /// 按稳定上下文 ID 注册已加载的原型仓库。
    pub fn install_context(&mut self, context_id: String, prototype: PrototypeStore) {
        self.install_shared(context_id, Arc::new(prototype));
    }

    fn install_shared(&mut self, context_id: String, store: Arc<PrototypeStore>) {
        // 换了 store，之前的依赖图与可达性结果作废。
        self.graph_cache.lock().unwrap().remove(&context_id);
        self.invalidate_accessibility();
        let generation = self.input_version().accessibility_epoch;
        self.removed_generations.remove(&context_id);
        self.contexts
            .insert(context_id, InstalledContext { store, generation });
    }

    /// 从内存移除指定上下文的仓库（不影响磁盘缓存）。
    pub fn remove_context(&mut self, context_id: &str) {
        let removed = self.contexts.remove(context_id).is_some();
        let active = self.active_context.as_deref() == Some(context_id);
        if !removed && !active {
            return;
        }
        self.graph_cache.lock().unwrap().remove(context_id);
        self.invalidate_accessibility();
        let generation = self.input_version().accessibility_epoch;
        if removed {
            let pinned = |id: &str| {
                self.state
                    .document()
                    .projects
                    .iter()
                    .any(|p| p.context_id.as_deref() == Some(id))
            };
            // Only open projects may have outstanding valid edit guards.
            self.removed_generations.retain(|id, _| pinned(id));
            if pinned(context_id) {
                self.removed_generations
                    .insert(context_id.to_owned(), generation);
            }
        }
        if active {
            self.active_generation = generation;
            self.active_context = None;
            self.state.active_context = None;
        }
    }

    /// 未固定上下文的项目所使用的默认激活上下文。
    pub fn set_active_context(&mut self, context_id: Option<String>) {
        if self.active_context != context_id {
            self.invalidate_accessibility();
            self.active_generation = self.input_version().accessibility_epoch;
        }
        self.active_context = context_id.clone();
        self.state.active_context = context_id;
    }

    pub fn active_context(&self) -> Option<&str> {
        self.active_context.as_deref()
    }

    /// 当前已加载到内存中的全部上下文 ID。
    pub fn context_ids(&self) -> impl Iterator<Item = &str> {
        self.contexts.keys().map(String::as_str)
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
        project: &ProjectDocument,
    ) -> Result<(&str, &InstalledContext, u64), RuntimeError> {
        let (id, active) = match &project.context_id {
            Some(id) => (id, 0),
            None => (
                self.active_context
                    .as_ref()
                    .ok_or(RuntimeError::DataNotLoaded)?,
                self.active_generation,
            ),
        };
        let (key, installed) = self
            .contexts
            .get_key_value(id)
            .ok_or_else(|| RuntimeError::ContextNotFound(id.clone()))?;
        Ok((key.as_str(), installed, active.max(installed.generation)))
    }

    /// Read document, history and store identities under the same lock.
    /// These process-local generations never enter project files or history.
    pub fn sync_document(&self, base: Option<u64>) -> crate::DocumentSync {
        let mut sync = self.state.sync_document(base);
        // The GUI constructs EditGuard from this same publication.
        sync.session = self.wire_session();
        for project in &self.state.document().projects {
            if let Ok((_, _, generation)) = self.installed(project) {
                sync.context_generations.push((project.id, generation));
            } else {
                sync.offline_generations
                    .push((project.id, self.offline_generation(project)));
            }
        }
        sync
    }

    fn offline_generation(&self, project: &ProjectDocument) -> u64 {
        match project.context_id.as_deref() {
            None => self.active_generation,
            Some(id) => self
                .removed_generations
                .get(id)
                .copied()
                .unwrap_or_default(),
        }
    }

    fn edit_generation(&self, project: &ProjectDocument) -> u64 {
        self.installed(project)
            .map(|(_, _, generation)| generation)
            .unwrap_or_else(|_| self.offline_generation(project))
    }

    pub fn context_generation(&self, project: ProjectId) -> Option<u64> {
        self.installed(self.state.project(project).ok()?)
            .ok()
            .map(|(_, _, generation)| generation)
    }

    /// 解析项目对应的原型仓库：优先使用项目固定上下文，其次回落到激活上下文。
    pub fn context_store(&self, project_id: ProjectId) -> Result<&PrototypeStore, RuntimeError> {
        let (_, installed, _) = self.installed(self.state.project(project_id)?)?;
        Ok(&installed.store)
    }

    /// 解析项目对应的原型仓库 `Arc`（便于构造无锁快照）。
    pub fn context_arc(&self, project_id: ProjectId) -> Result<Arc<PrototypeStore>, RuntimeError> {
        let (_, installed, _) = self.installed(self.state.project(project_id)?)?;
        Ok(installed.store.clone())
    }

    /// 按上下文缓存的可达性依赖图：每个上下文构建一次并供 `milestone_order` /
    /// `compute_accessibility` 复用，避免每次交互重扫整个原型仓库。
    fn graph_for_context(
        &self,
        context_id: &str,
    ) -> Result<Arc<metatorio_core::GraphData>, RuntimeError> {
        if let Some(graph) = self.graph_cache.lock().unwrap().get(context_id) {
            return Ok(graph.clone());
        }
        let store = self
            .context_store_by_id(context_id)
            .ok_or_else(|| RuntimeError::ContextNotFound(context_id.to_string()))?;
        let graph = Arc::new(metatorio_core::build_graph(store));
        self.graph_cache
            .lock()
            .unwrap()
            .insert(context_id.to_string(), graph.clone());
        Ok(graph)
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
        let result = snapshot.resolve_accessibility();
        self.cache_accessibility_if_current(&snapshot, result.clone());
        Ok(result)
    }

    /// 面向前端的产能视图：自动推算 + 用户覆盖，按来源区分。
    ///
    /// 重计算可锁外执行：见 [`Runtime::project_snapshot`] + [`productivity_view`]。
    pub fn project_productivity(
        &mut self,
        project_id: ProjectId,
    ) -> Result<ProductivityView, RuntimeError> {
        let snapshot = self.project_snapshot(project_id)?;
        let accessibility = snapshot.resolve_accessibility();
        self.cache_accessibility_if_current(&snapshot, accessibility.clone());
        Ok(productivity_view(&snapshot, &accessibility))
    }

    /// 里程碑节点按依赖关系**拓扑排序**（依赖在前），供 UI 按序展示。
    /// `unlocked` 状态随节点保留；依赖环内的节点按原序附加。
    ///
    /// 重计算可锁外执行：见 [`Runtime::project_snapshot`] + [`ordered_milestones`]。
    pub fn ordered_project_milestones(
        &mut self,
        project_id: ProjectId,
    ) -> Result<Vec<crate::document::Milestone>, RuntimeError> {
        let snapshot = self.project_snapshot(project_id)?;
        Ok(ordered_milestones(&snapshot))
    }

    /// 默认里程碑：把**科技瓶物品**（出现在实验室 LabComponent.inputs 的
    /// 物品，即 lab 消耗的科技瓶）设为里程碑，unlocked=true。
    ///
    /// 只提取**未被 hidden 标记**的 lab（mod 里不可见的实验室不参与默认
    /// 里程碑）；hidden 实验室的输入（如特殊科技瓶）不进入默认集合。
    ///
    /// 里程碑是可达性节点级（不限于科技）：锁定某个科技瓶（unlocked=false）
    /// 即剪枝该节点并阻断依赖它的对象，模拟"还没到这个科技阶段"。
    ///
    /// 走完整 dispatch 语义：改文档后由 `finish` 递增 revision、标记脏项目、
    /// 落盘并重解项目内全部工厂。也由
    /// [`ProjectAction::SetDefaultMilestones`]
    /// 消息触发（reducer 无 store，故在 `dispatch` 内拦截）。
    pub fn set_default_milestones(
        &mut self,
        project_id: ProjectId,
    ) -> Result<DispatchResult, RuntimeError> {
        let milestones = self.default_milestones(project_id)?;
        self.state.replace_milestones(project_id, milestones)
    }

    fn default_milestones(
        &self,
        project_id: ProjectId,
    ) -> Result<Vec<crate::Milestone>, RuntimeError> {
        let store = self.context_store(project_id)?;
        let mut science_packs: Vec<String> = Vec::new();
        for record in store.group(PrototypeGroup::Entity) {
            let Some(lab) = record.component::<LabComponent>() else {
                continue;
            };
            // 过滤隐藏实验室（不可见原型不参与默认里程碑）。
            if record
                .component::<PrototypeBaseComponent>()
                .map(|base| base.hidden)
                .unwrap_or(false)
            {
                continue;
            }
            for name in &lab.inputs {
                if !science_packs.contains(name) {
                    science_packs.push(name.clone());
                }
            }
        }
        science_packs.sort();
        let milestones = science_packs
            .into_iter()
            .map(|name| crate::document::Milestone {
                node: Accessible::Item(name),
                unlocked: true,
            })
            .collect();
        Ok(milestones)
    }

    /// 用「每个插件类别中 tier 最高的插件」整体替换项目的枚举插件列表。
    ///
    /// 与 [`Self::set_default_milestones`] 同属「需要 store 才能算出来的项目级
    /// 批量操作」，因此同样在 `dispatch` 里拦截：改文档后由 `finish` 统一递增
    /// revision、标记脏项目、落盘并重解全部工厂（枚举列表决定自动规划为每条机制
    /// 枚举哪些插件组合）。
    ///
    /// `quality` 由调用方显式给出，运行时**不做推断**：解锁某品质 ≠ 能大规模
    /// 量产该品质的插件，所以不能拿项目品质上限之类的东西当默认；GUI 传当前
    /// 工厂的主品质。候选按当前可达性过滤，见 [`crate::auto_plan::best_modules`]。
    pub fn use_best_modules(
        &mut self,
        project_id: ProjectId,
        quality: String,
    ) -> Result<DispatchResult, RuntimeError> {
        let store = self.context_arc(project_id)?;
        let accessibility = self.project_accessibility(project_id)?;
        let modules = crate::auto_plan::best_modules(&store, &accessibility, &quality);
        self.state
            .replace_enumerated_modules_checked(project_id, modules, Some(&store))
    }

    /// 取一次求解快照（锁内微秒级）。
    ///
    /// 只做「读」：Arc 拷贝 store/依赖图、克隆项目/工厂文档、读可达性缓存。
    /// 拿到的 [`SolveSnapshot`] 可以脱离 `&mut Runtime` 与 runtime 锁，在任意
    /// 线程上跑 [`solve_snapshot`]——这是把长求解移出锁的关键。
    ///
    /// 冷缓存时快照里 `accessibility` 为 `None`，由 [`ProjectSnapshot::resolve_accessibility`](crate::solve::ProjectSnapshot::resolve_accessibility)
    /// 在锁外现算（py 上下文约 2.5s），算完可用 [`Runtime::cache_accessibility_if_current`]。
    pub fn solve_snapshot_inputs(
        &self,
        project_id: ProjectId,
        factory_id: FactoryId,
    ) -> Result<SolveSnapshot, RuntimeError> {
        let factory_doc = self.state.factory(project_id, factory_id)?.clone();
        let scope = crate::analysis::AnalysisScope::Factory(factory_id);
        Ok(SolveSnapshot {
            inputs: self.calculation_snapshot(project_id, scope)?,
            factory: factory_id,
            factory_doc,
        })
    }

    /// 求解一个宇宙工厂（项目级设置 + 地点环境 + 全部 located mechanics）。
    pub fn solve_universe(
        &self,
        project: ProjectId,
        universe: crate::id::UniverseId,
    ) -> Result<crate::universe::UniverseSolveResult, RuntimeError> {
        let snapshot = self.universe_snapshot_inputs(project, universe)?;
        let accessibility = snapshot.resolve_accessibility();
        self.cache_accessibility_if_current(&snapshot, accessibility.clone());
        snapshot
            .solve_with(&accessibility)
            .map_err(RuntimeError::InvalidValue)
    }

    pub fn universe_snapshot_inputs(
        &self,
        project: ProjectId,
        universe: crate::UniverseId,
    ) -> Result<UniverseSnapshot, RuntimeError> {
        let scope = crate::analysis::AnalysisScope::Universe(universe);
        Ok(UniverseSnapshot {
            inputs: self.calculation_snapshot(project, scope)?,
            universe_doc: self.state.universe(project, universe)?.clone(),
        })
    }
    pub fn universe_document_matches(&self, snapshot: &UniverseSnapshot) -> bool {
        self.project_inputs_match(
            snapshot,
            crate::analysis::AnalysisScope::Universe(snapshot.universe_doc.id),
        ) && self
            .state
            .universe(snapshot.project, snapshot.universe_doc.id)
            .is_ok_and(|u| u.same_plan_source(&snapshot.universe_doc))
    }
    fn project_inputs_match(
        &self,
        snapshot: &ProjectSnapshot,
        scope: crate::analysis::AnalysisScope,
    ) -> bool {
        // Comparing the bytes alone misses a user changing a solver input
        // and restoring it while this plan was running (ABA).
        snapshot.session == self.session_key()
            && snapshot.revision <= self.state.revision
            && self
                .state
                .planning_version(snapshot.project, scope)
                .is_some_and(|generation| generation <= snapshot.revision)
            && self.context_generation(snapshot.project) == Some(snapshot.context_generation)
            && self
                .context_arc(snapshot.project)
                .is_ok_and(|s| Arc::ptr_eq(&s, &snapshot.store))
            && self.state.project(snapshot.project).is_ok_and(|p| {
                self.state
                    .resolved_inputs(p.id, Some(scope), &snapshot.store)
                    .is_ok_and(|r| {
                        // The same field metadata drives the generation
                        // and this value check. Display units can change
                        // while a planner uses rates per second.
                        !crate::settings::builtin_settings()
                            .changes(&p.settings_only(r), None, &snapshot.project_doc, None)
                            .iter()
                            .any(|change| change.impact.planning())
                    })
            })
    }

    /// 完整项目快照，保留工厂与宇宙工厂，供规划、求解等锁外计算使用。
    pub fn project_snapshot(&self, project_id: ProjectId) -> Result<ProjectSnapshot, RuntimeError> {
        let project_doc = self.state.project(project_id)?.clone();
        self.snapshot_with_project(project_doc)
    }

    /// The same selection as a solve, without building a graph or
    /// requiring an online catalog to inspect the document.
    pub fn effective_settings(
        &self,
        project: ProjectId,
        target: crate::analysis::AnalysisScope,
    ) -> Result<crate::ResolvedSettings, RuntimeError> {
        match self.context_store(project) {
            Ok(store) => self.state.resolved_inputs(project, Some(target), store),
            Err(_) => self.state.resolved_settings(project, Some(target)),
        }
    }

    /// Report the quality actually used by expansion, including references
    /// implicit in old projects. A missing catalog has no verifiable limit.
    /// No accessibility graph, speculative edit or disk mutation is needed.
    pub fn effective_quality_limit(
        &self,
        project: ProjectId,
        target: Option<crate::analysis::AnalysisScope>,
    ) -> Result<Option<String>, RuntimeError> {
        self.state.project(project)?;
        let Ok(store) = self.context_store(project) else {
            return Ok(None);
        };
        let resolved = self.state.resolved_inputs(project, target, store)?;
        Ok(Self::resolved_quality_limit(&resolved, store).map(str::to_owned))
    }

    /// Use an already resolved view without a second scan of the project's rows.
    /// The settings and the store must belong to the same game context.
    pub fn resolved_quality_limit<'a>(
        resolved: &crate::ResolvedSettings,
        store: &'a PrototypeStore,
    ) -> Option<&'a str> {
        let order = store.quality_order();
        let index = max_quality_index(order, &resolved.settings, None);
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
        target: Option<crate::analysis::AnalysisScope>,
    ) -> Result<ProjectSnapshot, RuntimeError> {
        let doc = self.state.project(project)?;
        let selected = self
            .state
            .resolved_inputs(project, target, self.context_store(project)?)?;
        self.snapshot_with_project(doc.settings_only(selected))
    }

    fn calculation_snapshot(
        &self,
        project: ProjectId,
        target: crate::analysis::AnalysisScope,
    ) -> Result<ProjectSnapshot, RuntimeError> {
        let mut snapshot = self.settings_snapshot(project, Some(target))?;
        snapshot.solve_generation = self.state.solve_version(project, target);
        Ok(snapshot)
    }

    fn snapshot_with_project(
        &self,
        project_doc: ProjectDocument,
    ) -> Result<ProjectSnapshot, RuntimeError> {
        let project_id = project_doc.id;
        let (context_id, installed, context_generation) = self.installed(&project_doc)?;
        let accessibility_options = project_accessibility_options(&project_doc);
        let accessibility = self
            .accessibilities
            .lock()
            .unwrap()
            .find(&installed.store, &accessibility_options);
        Ok(ProjectSnapshot {
            session: self.session_key(),
            solve_generation: None,
            edit_sessions: self.edit_sessions.clone(),
            project: project_id,
            revision: self.state.revision,
            accessibility_epoch: self.accessibility_epoch.load(Ordering::SeqCst),
            context_generation,
            store: installed.store.clone(),
            resolved_context_id: context_id.to_owned(),
            graph: self.graph_for_context(context_id)?,
            accessibility_options,
            accessibility,
            project_doc,
        })
    }

    /// 锁外算出的结果能否安全写回文档。
    ///
    /// 只校验**本次要写的对象**是否还和快照一致，而不是整份文档的全局
    /// `revision`——否则「A 工厂规划期间人在 B 工厂改了个名字」也会误报冲突，
    /// 而并行规划正是这次锁改造的目标。
    ///
    /// 校验项：
    /// - 目标工厂文档（机制 / 目标 / 外部输入 / 工厂设置）没被改过；
    /// - 项目级设置与规划偏好没被改过（它们参与自动规划的枚举与求解）；
    /// - 上下文仓库实例与可达性失效代次没变（计划基于它们算出来）。
    pub fn document_matches(&self, snapshot: &SolveSnapshot) -> bool {
        self.project_inputs_match(
            snapshot,
            crate::analysis::AnalysisScope::Factory(snapshot.factory),
        ) && self
            .state
            .factory(snapshot.project, snapshot.factory)
            .is_ok_and(|factory| factory.same_plan_source(&snapshot.factory_doc))
    }

    /// Publish a completed plan under the same lock as the lifetime check.
    /// The context used to compute it also reconciles implicit quality limits.
    pub fn publish_plan(
        &mut self,
        snapshot: &SolveSnapshot,
        mechanics: Vec<metatorio_core::Mechanic>,
    ) -> Result<crate::DispatchResult, RuntimeError> {
        if !self.document_matches(snapshot) {
            return Err(RuntimeError::InvalidOperation(
                "该工厂或项目设置在自动规划期间被修改，已放弃本次回写，请重试",
            ));
        }
        self.state.apply_auto_plan_with_store(
            snapshot.project,
            snapshot.factory,
            mechanics,
            Some(&snapshot.store),
        )
    }

    pub fn publish_universe_plan(
        &mut self,
        snapshot: &UniverseSnapshot,
        mechanics: Vec<metatorio_core::LocatedMechanic>,
    ) -> Result<crate::DispatchResult, RuntimeError> {
        if !self.universe_document_matches(snapshot) {
            return Err(RuntimeError::InvalidOperation(
                "该宇宙工厂或项目设置在规划期间被修改，已放弃回写，请重试",
            ));
        }
        self.state.apply_universe_auto_plan_with_store(
            snapshot.project,
            snapshot.universe_doc.id,
            mechanics,
            Some(&snapshot.store),
        )
    }

    /// 同步求解单个工厂；外层宿主应从专用后台工作线程调用，而非命令主线程。
    ///
    /// 复用 runtime 缓存的可达性（`project_accessibility`）：求解内部依赖的
    /// 配方/采矿产能自动推算需要可达性，若每次重新 `compute_accessibility`
    /// 在 py 上下文下就要多花 ~2.5s（"创建新工厂都卡"的主因）。
    ///
    /// 等价于「取快照 → [`solve_snapshot`]」；锁外路径请直接用后者。
    pub fn solve_factory(
        &mut self,
        project_id: ProjectId,
        factory_id: FactoryId,
    ) -> Result<SolveResult, RuntimeError> {
        let snapshot = self.solve_snapshot_inputs(project_id, factory_id)?;
        let accessibility = snapshot.resolve_accessibility();
        self.cache_accessibility_if_current(&snapshot, accessibility.clone());
        solve_snapshot_with(&snapshot, &accessibility)
    }
    /// 自动规划（同步便捷入口）：计算候选 → 回写文档 → 重解。
    ///
    /// 计算部分（可能数十秒）见 [`plan_auto_plan`]；需要锁外执行时请自行
    /// 「取快照 → 锁外 [`plan_auto_plan`] → 锁内 [`Runtime::publish_plan`]」。
    ///
    /// 规划**总是**按严格供给求解，回写时会把工厂的 `strict_source` 置为 true
    /// （见 [`RuntimeState::apply_auto_plan`]）。
    pub fn auto_plan(
        &mut self,
        project_id: ProjectId,
        factory_id: FactoryId,
    ) -> Result<SolveResult, RuntimeError> {
        let snapshot = self.solve_snapshot_inputs(project_id, factory_id)?;
        let accessibility = snapshot.resolve_accessibility();
        self.cache_accessibility_if_current(&snapshot, accessibility.clone());
        let (mechanics, auto_report) = plan_auto_plan(&snapshot, &accessibility)?;
        self.publish_plan(&snapshot, mechanics)?;
        let mut result = self.solve_factory(project_id, factory_id)?;
        attach_auto_plan_report(&mut result, auto_report);
        Ok(result)
    }

    /// 联合规划多星球宇宙工厂：先提交支撑集回写，再重解验证写回后的宇宙文档。
    pub fn auto_plan_universe(
        &mut self,
        project_id: ProjectId,
        universe_id: crate::id::UniverseId,
    ) -> Result<crate::universe::UniverseSolveResult, RuntimeError> {
        let snapshot = self.universe_snapshot_inputs(project_id, universe_id)?;
        let accessibility = snapshot.resolve_accessibility();
        self.cache_accessibility_if_current(&snapshot, accessibility.clone());
        let (mechanics, report) = plan_universe_with_progress(&snapshot, &accessibility, |_| {})?;
        self.publish_universe_plan(&snapshot, mechanics)?;
        let mut result = self.solve_universe(project_id, universe_id)?;
        attach_universe_plan_report(&mut result, report);
        Ok(result)
    }

    /// 统一执行一个 `RuntimeCommand`，返回结构化产出。
    ///
    /// 这里只处理**纯运行时**命令（求解/自动规划/清理），返回 [`CommandEffect`]
    /// 供外层（Tauri 的 `execute_command` / MCP 工具）统一消费。需要外部资源
    /// 的命令（加载游戏上下文/项目文件/更新等）与此处无关，由框架层单独处理；
    /// 此处返回 [`CommandEffect::Nothing`]。
    pub fn run_command(&mut self, command: &RuntimeCommand) -> Result<CommandEffect, RuntimeError> {
        match command {
            RuntimeCommand::RecomputeUniverse { project, universe } => Ok(
                CommandEffect::UniverseSolve(self.solve_universe(*project, *universe)?),
            ),
            RuntimeCommand::AutoPlanUniverse { project, universe } => Ok(
                CommandEffect::UniverseSolve(self.auto_plan_universe(*project, *universe)?),
            ),
            RuntimeCommand::Recompute { project, factory } => Ok(CommandEffect::Solve(
                self.solve_factory(*project, *factory)?,
            )),
            RuntimeCommand::AutoPlan { project, factory } => {
                Ok(CommandEffect::Solve(self.auto_plan(*project, *factory)?))
            }
            RuntimeCommand::Cleanup {
                project,
                factory,
                action,
            } => {
                let snapshot = self.analysis_snapshot(
                    *project,
                    crate::analysis::AnalysisScope::Factory(*factory),
                )?;
                let (_, witnesses) = snapshot.prepare_cleanup(*action)?.apply(self)?;
                if witnesses.is_none() {
                    return Ok(CommandEffect::Mutated);
                }
                let mut solved = self.solve_factory(*project, *factory)?;
                solved.report.temperature_witnesses = witnesses;
                Ok(CommandEffect::Solve(solved))
            }
            RuntimeCommand::CleanupUniverse {
                project,
                universe,
                action,
            } => {
                let snapshot = self.analysis_snapshot(
                    *project,
                    crate::analysis::AnalysisScope::Universe(*universe),
                )?;
                let (_, witnesses) = snapshot.prepare_cleanup(*action)?.apply(self)?;
                if witnesses.is_none() {
                    return Ok(CommandEffect::Mutated);
                }
                let mut solved = self.solve_universe(*project, *universe)?;
                solved.report.temperature_witnesses = witnesses;
                Ok(CommandEffect::UniverseSolve(solved))
            }
            _ => Ok(CommandEffect::Nothing),
        }
    }
}

/// 求解输入快照：把「求解所需的一切」从 `&mut Runtime` 里摘出来，使求解可以
/// 在**不持有 runtime 锁**的线程上运行。
///
/// 原型仓库和依赖图通过 `Arc` 共享；项目/工厂文档独立克隆，隔离后续编辑。
/// `revision` 记录快照依据的文档版本，调用方据此丢弃过期结果。
#[derive(Debug, Clone)]
pub struct SolveSnapshot {
    pub inputs: ProjectSnapshot,
    pub factory: FactoryId,
    pub factory_doc: FactoryDocument,
}

impl std::ops::Deref for SolveSnapshot {
    type Target = ProjectSnapshot;
    fn deref(&self) -> &Self::Target {
        &self.inputs
    }
}

#[derive(Debug, Clone)]
pub struct UniverseSnapshot {
    pub inputs: ProjectSnapshot,
    pub universe_doc: crate::document::UniverseDocument,
}
impl UniverseSnapshot {
    pub fn solve_with(
        &self,
        accessibility: &Accessibility,
    ) -> Result<crate::universe::UniverseSolveResult, String> {
        let mut result = crate::universe::solve_universe_inner(
            &self.store,
            &self.project_doc,
            &self.universe_doc,
            accessibility,
            Some(&self.edit_sessions.universe),
            None,
            |_| {},
        )?;
        result.revision = self.revision;
        result.report.accessibility_epoch = self.accessibility_epoch;
        result.report.context_generation = Some(self.context_generation);
        Ok(result)
    }
}

impl std::ops::Deref for UniverseSnapshot {
    type Target = ProjectSnapshot;
    fn deref(&self) -> &Self::Target {
        &self.inputs
    }
}

pub fn attach_universe_plan_report(
    result: &mut crate::universe::UniverseSolveResult,
    report: AutoPlanReport,
) {
    attach_planning_diagnostics(&mut result.report, report);
}

/// 普通工厂规模记录对应候选 LP；宇宙工厂保留写回后重解的规模。
pub fn attach_auto_plan_report(result: &mut SolveResult, report: AutoPlanReport) {
    result.report.variables_before = report.variables_before;
    result.report.variables_after = report.variables_after;
    result.report.solver = report.solver;
    attach_planning_diagnostics(&mut result.report, report);
}

fn attach_planning_diagnostics(diagnostics: &mut SolveDiagnostics, report: AutoPlanReport) {
    diagnostics.planning_notices = report.planning_notices;
    diagnostics.temperature_witnesses =
        (report.temperature_witnesses > 0).then_some(report.temperature_witnesses);
    diagnostics.candidates_total = report.candidates_total;
    diagnostics.candidates_considered = report.candidates_considered;
    diagnostics.candidates_used = report.candidates_used;
    diagnostics.writeback_cutoff = report.cutoff;
}
pub(crate) fn universe_candidates(
    store: &PrototypeStore,
    project_doc: &ProjectDocument,
    universe_doc: &crate::UniverseDocument,
    accessibility: &Accessibility,
    enumeration: &mut Enumeration,
) -> Result<(crate::UniverseDocument, Vec<String>), RuntimeError> {
    let recipes_only = enumeration.recipes_only();
    use crate::document::{UniverseDocument, UniverseMechanicEntry};
    use metatorio_core::{LocatedMechanic, Location, OrbitalCargoMechanic};
    let universe_id = universe_doc.id;
    crate::validate::universe_profile(
        store,
        universe_doc,
        !recipes_only && project_doc.planning.preserve_existing_mechanics,
        &[],
    )?;
    // 枚举完整候选集：每个已解锁行星的本地机制、太空机制以及各星球各品质物品的双向货运，
    // 再组装为统一的宇宙 LP 一次联合求解。
    let mut locations: Vec<Location> = store
        .group(PrototypeGroup::Planet)
        .filter(|record| accessibility.is_accessible(&Accessible::Planet(record.name.clone())))
        .map(|record| Location::planet(record.name.clone()))
        .collect();
    locations.push(Location::Space);
    let mut entries: Vec<UniverseMechanicEntry> = Vec::new();
    let mut machine_search = crate::auto_plan::MachineSearch::default();
    let mut next_mechanic = 1u64;
    for location in &locations {
        check_solve_cancelled()?;
        let (planet, surface) = crate::universe::environment_for(location);
        let mut game = make_game_state_with_accessibility(store, project_doc, accessibility);
        apply_environment_to_game_state(store, &mut game, planet, surface);
        let context = Context::new(store, &game);
        let major_quality = game
            .qualities
            .iter()
            .position(|quality| quality == &project_doc.settings.major_quality)
            .unwrap_or(0);
        let options = crate::auto_plan::EnumerateOptions {
            heat_temperatures: universe_doc
                .external_inputs
                .iter()
                .filter(|v| &v.flow.location == location)
                .filter_map(|v| crate::auto_plan::heat_temperature(&v.flow.flow))
                .collect(),
            ignore_surface_conditions: project_doc.planning.ignore_surface_conditions,
            alternative_count: project_doc.planning.alternative_count,
            machine_preferences: project_doc.planning.machine_preferences.clone(),
            enumerate_modules: project_doc.planning.enumerate_modules.clone(),
            enumerate_beacons: project_doc.planning.enumerate_beacons.clone(),
            quality_limit: game.max_quality,
            major_quality,
            planet: planet.map(str::to_string),
            surface: surface.map(str::to_string),
            accessibility: Some(accessibility.clone()),
        };
        let candidates = crate::auto_plan::enumerate_with_inputs(
            store,
            &context,
            &options,
            Some(accessibility),
            enumeration,
            crate::auto_plan::fluids::LocalInputs::universe(
                universe_doc,
                location,
                project_doc.planning.preserve_existing_mechanics,
            ),
            Some(location),
        );
        machine_search.merge(candidates.machine_search);
        for mechanic in candidates.mechanics {
            let id = MechanicId(next_mechanic);
            next_mechanic += 1;
            let located = LocatedMechanic::Local(metatorio_core::LocalLocatedMechanic {
                location: location.clone(),
                mechanic,
            });
            entries.push(UniverseMechanicEntry {
                id,
                enabled: true,
                mechanic: located,
            });
        }
        // Pricing local recipe columns does not require any new cargo columns.
        if !recipes_only && let Location::Planet(_) = location {
            for record in store.group(PrototypeGroup::Item) {
                for quality in game.qualities.iter().take(game.max_quality + 1) {
                    let item = IdWithQuality::new(&record.name, quality);
                    let weight = store
                        .item_weight(&record.name)
                        .map(|w| w.weight)
                        .unwrap_or(store.weight_constants().default_item_weight);
                    let cargo = OrbitalCargoMechanic {
                        location: location.clone(),
                        item,
                    };
                    let mut transports = vec![LocatedMechanic::OrbitalDrop(cargo.clone())];
                    if weight > 0.0 {
                        transports.push(LocatedMechanic::RocketExport(cargo));
                    }
                    for located in transports {
                        let id = MechanicId(next_mechanic);
                        next_mechanic += 1;
                        entries.push(UniverseMechanicEntry {
                            id,
                            enabled: true,
                            mechanic: located,
                        });
                    }
                }
            }
        }
        if let Some(index) = enumeration.prices_mut() {
            index.align_direct(next_mechanic as usize)?;
        }
    }
    if !recipes_only && project_doc.planning.preserve_existing_mechanics {
        for mechanic in crate::auto_plan::existing::additional_located(universe_doc, &entries) {
            if let Some(index) = enumeration.prices_mut() {
                index.record_manual(match mechanic {
                    LocatedMechanic::Local(local) => Some((Some(&local.location), &local.mechanic)),
                    _ => None,
                })?;
            }
            let id = MechanicId(next_mechanic);
            next_mechanic += 1;
            entries.push(UniverseMechanicEntry {
                id,
                enabled: true,
                mechanic: mechanic.clone(),
            });
        }
    }
    enumeration.append(next_mechanic, |id, location, mechanic| {
        entries.push(UniverseMechanicEntry {
            id,
            enabled: true,
            mechanic: LocatedMechanic::Local(metatorio_core::LocalLocatedMechanic {
                location: location.expect("universe family has a location").clone(),
                mechanic,
            }),
        });
    })?;
    check_solve_cancelled()?;
    if !recipes_only && entries.is_empty() {
        return Err(RuntimeError::InvalidValue(
            "没有可枚举的宇宙工厂机制候选".to_string(),
        ));
    }

    let temp = UniverseDocument {
        id: universe_id,
        name: universe_doc.name.clone(),
        overrides: universe_doc.overrides.clone(),
        inspection_settings: universe_doc.inspection_settings.clone(),
        external_inputs: universe_doc.external_inputs.clone(),
        mechanics: entries,
        targets: universe_doc.targets.clone(),
        target_expressions: universe_doc.target_expressions.clone(),
        strict_source: true,
        strict_sink: universe_doc.strict_sink,
        budgets: universe_doc.budgets.clone(),
    };
    Ok((temp, machine_search.notices()))
}

fn with_planning_notices<T>(
    mut result: Result<(T, AutoPlanReport), RuntimeError>,
    store: &PrototypeStore,
    project: &ProjectDocument,
    notices: impl FnOnce(Option<&T>) -> Vec<String>,
) -> Result<(T, AutoPlanReport), RuntimeError> {
    check_solve_cancelled()?;
    let notices = |selected| {
        let mut messages = notices(selected);
        for (index, plan) in project.planning.enumerate_beacons.iter().enumerate() {
            if let Err(error) = crate::auto_plan::check_beacon_plan(store, plan) {
                messages.push(format!("插件塔方案 {} 未参与规划，{error}", index + 1));
            }
        }
        messages
    };
    match &mut result {
        Ok((selected, report)) => report.planning_notices.extend(notices(Some(selected))),
        Err(err) => {
            let message = match err {
                RuntimeError::Diagnostic(diagnostic) => &mut diagnostic.message,
                RuntimeError::InvalidValue(message) => message,
                _ => return result,
            };
            for notice in notices(None) {
                message.push('\n');
                message.push_str(&notice);
            }
        }
    }
    check_solve_cancelled()?;
    result
}

pub fn plan_universe_with_progress(
    snapshot: &UniverseSnapshot,
    accessibility: &Accessibility,
    progress: impl FnMut(AutoPlanProgress),
) -> Result<(Vec<metatorio_core::LocatedMechanic>, AutoPlanReport), RuntimeError> {
    with_planning_notices(
        plan_universe(snapshot, accessibility, progress),
        &snapshot.store,
        &snapshot.project_doc,
        |selected| {
            crate::auto_plan::fluids::planning_notices(
                &snapshot.store,
                accessibility,
                snapshot.project_doc.planning.ignore_surface_conditions,
                None,
                snapshot
                    .universe_doc
                    .external_inputs
                    .iter()
                    .map(|e| (Some(&e.flow.location), &e.flow.flow)),
                selected.into_iter().flatten().filter_map(|m| match m {
                    metatorio_core::LocatedMechanic::Local(local) => Some(&local.mechanic),
                    _ => None,
                }),
            )
        },
    )
}

fn plan_universe(
    snapshot: &UniverseSnapshot,
    accessibility: &Accessibility,
    mut progress: impl FnMut(AutoPlanProgress),
) -> Result<(Vec<metatorio_core::LocatedMechanic>, AutoPlanReport), RuntimeError> {
    use metatorio_core::LocatedMechanic;
    check_solve_cancelled()?;
    progress(AutoPlanProgress {
        stage: AutoPlanStage::Enumerating,
        ..AutoPlanProgress::preparing()
    });
    let project_doc = &snapshot.project_doc;
    let store = &snapshot.store;
    let universe_doc = &snapshot.universe_doc;
    crate::validate::indicators(store, universe_doc.budgets.iter().map(|b| &b.metric), true)?;
    crate::validate::universe_profile(store, universe_doc, false, &[])?;
    if project_doc.planning.preserve_existing_mechanics {
        for entry in universe_doc.mechanics.iter().filter(|e| e.enabled) {
            if let LocatedMechanic::Local(local) = &entry.mechanic {
                crate::validate::configured_machine(store, entry.id, &local.mechanic)?;
            } else {
                crate::validate::check_located_profile_row(store, entry.id, &entry.mechanic)?;
            }
        }
    }
    #[cfg(feature = "highs")]
    if project_doc.settings.solver == metatorio_solver::LpSolver::Highs
        && universe_doc.budgets.is_empty()
        && std::env::var_os("METATORIO_FULL_ENUM_AUTOPLAN").is_none()
    {
        progress(AutoPlanProgress {
            stage: AutoPlanStage::Building,
            ..AutoPlanProgress::preparing()
        });
        match crate::column_gen::solve_universe_autoplan_column_gen(
            store,
            project_doc,
            universe_doc,
            accessibility,
            |variables, constraints| {
                progress(AutoPlanProgress::sized(
                    AutoPlanStage::Solving,
                    metatorio_solver::ProblemSize {
                        variables,
                        constraints,
                    },
                ));
            },
        ) {
            Ok((used, _cost, stats)) => {
                if std::env::var_os("METATORIO_CG_TRACE").is_some() {
                    eprintln!("[UNIV-CG] cost={_cost} {stats:?}");
                }
                let candidates_used = used.len() - stats.temperature_witnesses;
                let report = AutoPlanReport {
                    temperature_witnesses: stats.temperature_witnesses,
                    planning_notices: stats.planning_notices,
                    candidates_total: stats.final_cols,
                    candidates_considered: stats.seed_candidates + stats.added_columns,
                    candidates_used,
                    variables_before: stats.final_cols,
                    variables_after: candidates_used,
                    solver: project_doc.settings.solver,
                    ..Default::default()
                };
                return Ok((used, report));
            }
            Err((description, no_provider)) => {
                let mut diagnostic = crate::Diagnostic::new(
                    "auto-plan-not-solved",
                    format!("宇宙自动规划未求解：{description}"),
                );
                diagnostic.located_no_provider = no_provider;
                return Err(RuntimeError::Diagnostic(Box::new(diagnostic)));
            }
        }
    }
    let mut enumeration = Enumeration::for_solve();
    let (mut temp, planning_notices) = universe_candidates(
        store,
        project_doc,
        universe_doc,
        accessibility,
        &mut enumeration,
    )?;
    let candidates_total = temp.mechanics.len();
    progress(AutoPlanProgress {
        stage: AutoPlanStage::Building,
        ..AutoPlanProgress::preparing()
    });
    check_solve_cancelled()?;
    let mut witnesses = Vec::new();
    let planned = crate::universe::solve_universe_inner(
        store,
        project_doc,
        &temp,
        accessibility,
        None,
        Some((&enumeration, &mut witnesses)),
        |size| progress(AutoPlanProgress::sized(AutoPlanStage::Solving, size)),
    )
    .map_err(RuntimeError::InvalidValue)?;
    check_solve_cancelled()?;
    let (mechanics, cost) = match planned.status {
        crate::universe::UniverseSolveStatus::Solved {
            mechanics, cost, ..
        } => (mechanics, cost),
        crate::universe::UniverseSolveStatus::NotSolved {
            description,
            no_provider,
            no_consumer,
        } => {
            let mut diagnostic = crate::Diagnostic::new(
                "auto-plan-not-solved",
                crate::auto_plan::with_planning_notices(
                    format!("宇宙自动规划未求解：{description}"),
                    &planning_notices,
                ),
            );
            diagnostic.located_no_provider = no_provider;
            diagnostic.located_no_consumer = no_consumer;
            return Err(RuntimeError::Diagnostic(Box::new(diagnostic)));
        }
    };
    let has_negative_load = mechanics.iter().any(|m| m.amount < 0.);
    if enumeration.compact() {
        for id in mechanics
            .iter()
            .filter(|m| m.amount != 0.)
            .map(|m| m.mechanic)
            .chain(witnesses.iter().copied())
        {
            enumeration.restore_located(id, &mut temp.mechanics[id.0 as usize - 1].mechanic);
        }
    }
    let mut used: Vec<LocatedMechanic> = mechanics
        .into_iter()
        .filter(|m| m.amount != 0.0)
        .filter_map(|m| {
            // 候选 ID 按插入顺序从 1 连续分配。
            let index = usize::try_from(m.mechanic.0.checked_sub(1)?).ok()?;
            temp.mechanics
                .get(index)
                .map(|entry| entry.mechanic.clone())
        })
        .collect();
    let candidates_used = used.len();
    let temperature_witnesses = support::universe(
        store,
        project_doc,
        universe_doc,
        accessibility,
        &mut used,
        witnesses
            .iter()
            .map(|id| &temp.mechanics[id.0 as usize - 1].mechanic),
        support::Expected {
            cost,
            verify_support: has_negative_load,
        },
    )?;
    let report = AutoPlanReport {
        temperature_witnesses,
        planning_notices,
        candidates_total,
        candidates_considered: candidates_total,
        candidates_used,
        variables_before: planned.report.variables_before,
        variables_after: planned.report.variables_after,
        solver: planned.report.solver,
        ..Default::default()
    };
    Ok((used, report))
}
/// 项目级读取快照：与 [`SolveSnapshot`] 同构，但不需要工厂。
///
/// 供可达性 / 产能 / 里程碑排序等**只读重计算**在锁外执行——这些计算在
/// 大型 mod 上下文里同样耗时（可达性 BFS 约 2.5s），不应占着 runtime 锁。
#[derive(Debug, Clone)]
pub struct ProjectSnapshot {
    session: WorkspaceId,
    pub project: ProjectId,
    /// Numerical model lifetime for one tracked factory or universe.
    /// Absent for general projections and out-of-transaction edits.
    pub solve_generation: Option<u64>,
    /// 快照依据的文档版本。
    pub revision: u64,
    /// 可达性失效代次，在锁外缓存回写前校验。
    pub accessibility_epoch: u64,
    /// 本次读取实际使用的数据目录。跟随全局的项目仍将 context_id 保存为 None。
    pub resolved_context_id: String,
    /// 当前项目实际使用的游戏数据的代次。
    pub context_generation: u64,
    pub store: Arc<PrototypeStore>,
    pub graph: Arc<metatorio_core::GraphData>,
    /// 当可达性缓存未命中时，基于项目配置派生的计算选项。
    accessibility_options: AccessibilityOptions,
    edit_sessions: Arc<EditSessions>,
    /// 已缓存的可达性结果；为 `None` 时需在锁外计算。
    accessibility: Option<Accessibility>,
    pub project_doc: ProjectDocument,
}

#[derive(Default, Debug)]
struct EditSessions {
    factory: metatorio_solver::EditSession,
    prepared: Mutex<Option<Arc<FactoryTemplate>>>,
    universe: metatorio_solver::EditSession,
}

impl ProjectSnapshot {
    pub fn workspace_id(&self) -> WorkspaceId {
        self.session
    }

    /// 快照是否已携带热可达性缓存。
    pub fn has_cached_accessibility(&self) -> bool {
        self.accessibility.is_some()
    }

    /// 解析本次计算要用的可达性：有缓存直接用，否则现算（纯函数，可锁外跑）。
    pub fn resolve_accessibility(&self) -> Accessibility {
        match &self.accessibility {
            Some(cached) => cached.clone(),
            None => metatorio_core::compute_accessibility_with_graph(
                &self.store,
                &self.accessibility_options,
                &self.graph,
            ),
        }
    }
}

/// 纯函数：面向前端的产能视图（自动推算 + 用户覆盖，按来源区分）。
pub fn productivity_view(
    snapshot: &ProjectSnapshot,
    accessibility: &Accessibility,
) -> ProductivityView {
    let store = &snapshot.store;
    let settings = &snapshot.project_doc.settings;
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
pub fn ordered_milestones(snapshot: &ProjectSnapshot) -> Vec<crate::document::Milestone> {
    let settings = &snapshot.project_doc.settings;
    let nodes: Vec<Accessible> = settings.milestones.iter().map(|m| m.node.clone()).collect();
    let order =
        metatorio_core::milestone_order_with_graph(&snapshot.store, &snapshot.graph, &nodes);
    order
        .into_iter()
        .map(|node| {
            settings
                .milestones
                .iter()
                .find(|m| m.node == node)
                .cloned()
                .unwrap_or(crate::document::Milestone {
                    node,
                    unlocked: true,
                })
        })
        .collect()
}

pub(crate) fn check_solve_cancelled() -> Result<(), RuntimeError> {
    metatorio_solver::control::check_cancelled()
        .map_err(|_| RuntimeError::InvalidOperation("求解已取消，计算未完成"))
}

/// 纯函数求解：只依赖快照，不碰 `Runtime`、不持锁。可达性按需现算。
pub fn solve_snapshot(snapshot: &SolveSnapshot) -> Result<SolveResult, RuntimeError> {
    check_solve_cancelled()?;
    let accessibility = snapshot.resolve_accessibility();
    solve_snapshot_with(snapshot, &accessibility)
}

/// [`solve_snapshot`] 的显式可达性版本：调用方已算好可达性（并打算回填缓存）时用。
pub fn solve_snapshot_with(
    snapshot: &SolveSnapshot,
    accessibility: &Accessibility,
) -> Result<SolveResult, RuntimeError> {
    check_solve_cancelled()?;
    let mut result = solve_document(
        snapshot,
        accessibility,
        Some(&snapshot.edit_sessions.factory),
        Some(&snapshot.edit_sessions.prepared),
        None,
    )?;
    result.revision = snapshot.revision;
    result.report.accessibility_epoch = snapshot.accessibility_epoch;
    result.report.context_generation = Some(snapshot.context_generation);
    Ok(result)
}

/// 自动规划所处阶段；矩阵维度在 LP 构建完成后可知。
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "kebab-case")]
pub enum AutoPlanStage {
    Preparing,
    Enumerating,
    Building,
    Solving,
}

#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
pub struct AutoPlanProgress {
    pub stage: AutoPlanStage,
    pub variables: Option<usize>,
    pub constraints: Option<usize>,
}

impl AutoPlanProgress {
    pub fn preparing() -> Self {
        Self {
            stage: AutoPlanStage::Preparing,
            variables: None,
            constraints: None,
        }
    }
    fn sized(stage: AutoPlanStage, size: metatorio_solver::ProblemSize) -> Self {
        Self {
            stage,
            variables: Some(size.variables),
            constraints: Some(size.constraints),
        }
    }
}

/// 自动规划的纯计算部分：枚举、求解并验证候选，不修改文档。
/// 可锁外执行；回写走 `RuntimeState::apply_auto_plan`，保持严格供给。
pub fn plan_auto_plan(
    snapshot: &SolveSnapshot,
    accessibility: &Accessibility,
) -> Result<(Vec<Mechanic>, AutoPlanReport), RuntimeError> {
    plan_auto_plan_with_progress(snapshot, accessibility, |_| {})
}

pub(crate) fn factory_options(
    game: &GameState,
    project_doc: &ProjectDocument,
    factory_doc: &FactoryDocument,
    accessibility: &Accessibility,
) -> crate::auto_plan::EnumerateOptions {
    let quality_level = |name: &str| game.qualities.iter().position(|c| c == name).unwrap_or(0);
    crate::auto_plan::EnumerateOptions {
        heat_temperatures: factory_doc
            .external_inputs
            .iter()
            .filter_map(|v| crate::auto_plan::heat_temperature(&v.flow))
            .collect(),
        ignore_surface_conditions: project_doc.planning.ignore_surface_conditions,
        alternative_count: project_doc.planning.alternative_count,
        machine_preferences: project_doc.planning.machine_preferences.clone(),
        enumerate_modules: project_doc.planning.enumerate_modules.clone(),
        enumerate_beacons: project_doc.planning.enumerate_beacons.clone(),
        quality_limit: game.max_quality,
        major_quality: quality_level(&project_doc.settings.major_quality),
        planet: factory_doc.settings.planet.clone(),
        surface: factory_doc.settings.surface.clone(),
        accessibility: Some(accessibility.clone()),
    }
}

pub(crate) fn enumerate_factory_candidates(
    snapshot: &SolveSnapshot,
    context: &metatorio_core::Context<'_>,
    accessibility: &Accessibility,
    options: &crate::auto_plan::EnumerateOptions,
    enumeration: &mut Enumeration,
    phase: impl Fn(&str, usize),
) -> Result<crate::auto_plan::CandidateSet, RuntimeError> {
    let store = &snapshot.store;
    let project_doc = &snapshot.project_doc;
    let factory_doc = &snapshot.factory_doc;
    crate::validate::factory_profile(
        store,
        factory_doc,
        project_doc.planning.preserve_existing_mechanics,
        &[],
    )?;
    let mut candidates = crate::auto_plan::enumerate_with_inputs(
        store,
        context,
        options,
        Some(accessibility),
        enumeration,
        crate::auto_plan::fluids::LocalInputs::factory(
            factory_doc,
            project_doc.planning.preserve_existing_mechanics,
        ),
        None,
    );
    check_solve_cancelled()?;
    phase("enumerated", candidates.mechanics.len());
    let extras =
        if project_doc.planning.preserve_existing_mechanics && !factory_doc.mechanics.is_empty() {
            include_existing_candidates(&mut candidates.mechanics, factory_doc)
        } else {
            candidates.mechanics.len()
        };
    if let Some(index) = enumeration.prices_mut() {
        index.align_direct(extras)?;
        for mechanic in &candidates.mechanics[extras..] {
            index.record_manual(Some((None, mechanic)))?;
        }
    }
    enumeration.append(candidates.mechanics.len() as u64, |_, _, mechanic| {
        candidates.mechanics.push(mechanic)
    })?;
    check_solve_cancelled()?;
    phase("with-existing", candidates.mechanics.len());
    if !enumeration.recipes_only() && candidates.mechanics.is_empty() {
        let dropped = candidates.skipped_locked_recipes;
        return Err(RuntimeError::InvalidValue(if dropped == 0 {
            "没有可枚举的机制候选".to_string()
        } else {
            format!(
                "没有可用候选，{} 个配方未解锁（可用\"无视可达性\"开关或显式标记可达）",
                dropped
            )
        }));
    }
    Ok(candidates)
}

/// Materialise the very same full candidate set used by a frontier or price query.
/// Useful when exporting a reproducible factory for inspection in the desktop app.
pub fn factory_candidates(snapshot: &SolveSnapshot) -> Result<Vec<Mechanic>, RuntimeError> {
    Ok(factory_candidates_with_coverage(snapshot)?.mechanics)
}

pub fn factory_candidates_with_coverage(
    snapshot: &SolveSnapshot,
) -> Result<crate::auto_plan::CandidateSet, RuntimeError> {
    let access = snapshot.resolve_accessibility();
    let settings = &snapshot.factory_doc.settings;
    let mut game =
        make_game_state_with_accessibility(&snapshot.store, &snapshot.project_doc, &access);
    apply_environment_to_game_state(
        &snapshot.store,
        &mut game,
        settings.planet.as_deref(),
        settings.surface.as_deref(),
    );
    let options = factory_options(&game, &snapshot.project_doc, &snapshot.factory_doc, &access);
    let context = metatorio_core::Context::new(&snapshot.store, &game);
    enumerate_factory_candidates(
        snapshot,
        &context,
        &access,
        &options,
        &mut Enumeration::Physical,
        |_, _| {},
    )
}

pub fn plan_auto_plan_with_progress(
    snapshot: &SolveSnapshot,
    accessibility: &Accessibility,
    progress: impl FnMut(AutoPlanProgress),
) -> Result<(Vec<Mechanic>, AutoPlanReport), RuntimeError> {
    with_planning_notices(
        plan_factory(snapshot, accessibility, progress),
        &snapshot.store,
        &snapshot.project_doc,
        |selected| {
            crate::auto_plan::fluids::planning_notices(
                &snapshot.store,
                accessibility,
                snapshot.project_doc.planning.ignore_surface_conditions,
                Some(&snapshot.factory_doc),
                snapshot
                    .factory_doc
                    .external_inputs
                    .iter()
                    .map(|e| (None, &e.flow)),
                selected.into_iter().flatten(),
            )
        },
    )
}

fn plan_factory(
    snapshot: &SolveSnapshot,
    accessibility: &Accessibility,
    mut progress: impl FnMut(AutoPlanProgress),
) -> Result<(Vec<Mechanic>, AutoPlanReport), RuntimeError> {
    check_solve_cancelled()?;
    progress(AutoPlanProgress {
        stage: AutoPlanStage::Enumerating,
        ..AutoPlanProgress::preparing()
    });
    let profile = std::env::var_os("METATORIO_PLAN_PROFILE").is_some();
    let profile_start = std::time::Instant::now();
    let phase = |stage: &str, count: usize| {
        if profile {
            eprintln!(
                "[AUTO-PLAN-PHASE] stage={stage} seconds={:.6} count={count}",
                profile_start.elapsed().as_secs_f64()
            );
        }
    };
    let store = &snapshot.store;
    let project_doc = &snapshot.project_doc;
    let factory_doc = &snapshot.factory_doc;
    crate::validate::indicators(store, factory_doc.budgets.iter().map(|b| &b.metric), false)?;
    crate::validate::factory_profile(store, factory_doc, false, &[])?;
    // In preserve mode every enabled row survives the commit, even if the
    // optimizer never uses its column. Do not wait for replay to reject it.
    if project_doc.planning.preserve_existing_mechanics {
        for entry in factory_doc.mechanics.iter().filter(|e| e.enabled) {
            crate::validate::configured_machine(store, entry.id, &entry.mechanic)?;
        }
    }
    let mut game = make_game_state_with_accessibility(store, project_doc, accessibility);
    // 与 solve_document 保持一致：自动规划也必须带上星球/地表环境（太阳能倍率、
    // 昼夜周期），否则展开出的电量相关流与真实求解不一致。
    apply_environment_to_game_state(
        store,
        &mut game,
        factory_doc.settings.planet.as_deref(),
        factory_doc.settings.surface.as_deref(),
    );
    let context = metatorio_core::Context::new(store, &game);
    let options = factory_options(&game, project_doc, factory_doc, accessibility);
    phase("environment-ready", 0);
    let target = inputs::targets(&factory_doc.targets);
    // Preserve the historical LP column order for auto-planning.
    let (implicit, mut all_sources) = factory_source_parts(store, factory_doc)?;
    all_sources.extend(implicit);

    let build = |mechanics: &[Mechanic], expansion| {
        let mut problem = build_autoplan_problem(
            store,
            factory_doc,
            &project_doc.settings.orbital_transport_costs,
            &target,
            &all_sources,
            mechanics,
            expansion,
        );
        problem.solver = project_doc.settings.solver;
        problem
    };
    fn indexed(rows: &[Mechanic]) -> impl Iterator<Item = (MechanicId, &Mechanic)> + Clone {
        rows.iter()
            .enumerate()
            .map(|(i, row)| (MechanicId(i as u64), row))
    }
    let problem_for = |mechanics: &[Mechanic]| {
        build(
            mechanics,
            metatorio_core::expand::expand(indexed(mechanics), &context),
        )
    };
    #[cfg(feature = "highs")]
    if project_doc.settings.solver == metatorio_solver::LpSolver::Highs
        && crate::column_gen::supports_factory_budgets(&factory_doc.budgets)
        && std::env::var_os("METATORIO_FULL_ENUM_AUTOPLAN").is_none()
    {
        progress(AutoPlanProgress {
            stage: AutoPlanStage::Building,
            ..AutoPlanProgress::preparing()
        });
        let cg_result = crate::column_gen::solve_factory_columns(
            crate::column_gen::FactoryColumns {
                store,
                ctx: &context,
                options: &options,
                costs: &project_doc.settings.orbital_transport_costs,
                accessibility,
                inputs: crate::auto_plan::fluids::LocalInputs::factory(
                    factory_doc,
                    project_doc.planning.preserve_existing_mechanics,
                ),
                budgets: &factory_doc.budgets,
            },
            problem_for,
            |variables, constraints| {
                progress(AutoPlanProgress::sized(
                    AutoPlanStage::Solving,
                    metatorio_solver::ProblemSize {
                        variables,
                        constraints,
                    },
                ));
            },
        );
        match cg_result {
            Ok((used, _cost, stats)) => {
                if profile {
                    eprintln!("[CG] {stats:?}");
                }
                let candidates_used = used.len() - stats.temperature_witnesses;
                phase("column-gen-complete", candidates_used);
                return Ok((
                    used,
                    AutoPlanReport {
                        planning_notices: stats.planning_notices,
                        temperature_witnesses: stats.temperature_witnesses,
                        cutoff: 1e-9,
                        candidates_total: stats.final_cols,
                        candidates_considered: stats.seed_candidates + stats.added_columns,
                        candidates_used,
                        variables_before: stats.final_cols,
                        variables_after: candidates_used,
                        solver: project_doc.settings.solver,
                    },
                ));
            }
            Err((description, _)) if !factory_doc.budgets.is_empty() => {
                check_solve_cancelled()?;
                if profile {
                    eprintln!("[CG] 完整预算模型复核：{description}");
                }
            }
            Err((description, no_provider)) => {
                let environment_note = if project_doc.planning.preserve_existing_mechanics
                    || project_doc.planning.ignore_surface_conditions
                {
                    String::new()
                } else {
                    existing_recipe_surface_note(store, factory_doc)
                };
                let mut diagnostic = crate::Diagnostic::new(
                    "auto-plan-not-solved",
                    format!("自动规划未求解：{description}{environment_note}"),
                );
                diagnostic.no_provider = no_provider;
                return Err(RuntimeError::Diagnostic(Box::new(diagnostic)));
            }
        }
    }

    let mut enumeration = Enumeration::for_solve();
    let crate::auto_plan::CandidateSet {
        mechanics: mut candidates,
        machine_search,
        ..
    } = enumerate_factory_candidates(
        snapshot,
        &context,
        accessibility,
        &options,
        &mut enumeration,
        phase,
    )?;
    let planning_notices = machine_search.notices();

    // 展开全部候选为一个 LP。
    progress(AutoPlanProgress {
        stage: AutoPlanStage::Building,
        ..AutoPlanProgress::preparing()
    });
    let expansion = enumeration.expand(indexed(&candidates), &context, false)?;
    let problem = build(&candidates, expansion);
    let cooling = support::TemperatureSupport::collect(&problem, |id| id.mechanic().is_some())?;
    phase("expanded", problem.flows.len());
    check_solve_cancelled()?;
    let on_size = |size| progress(AutoPlanProgress::sized(AutoPlanStage::Solving, size));
    let solution = if factory_doc.budgets.is_empty() {
        problem.solve_with_progress(on_size)
    } else {
        crate::analysis::solve_candidate_budgets(
            problem,
            &candidates,
            &factory_doc.budgets,
            on_size,
        )?
    };
    phase("first-solve-returned", 0);
    check_solve_cancelled()?;
    let SolverSolution::Solved {
        prim, report, cost, ..
    } = solution
    else {
        // 透出求解器给出的 description——区分「真的不可行」与「数值/求解器
        // 失败」是诊断自动规划失败的前提。
        let SolverSolution::NotSolved {
            no_provider,
            no_consumer,
            description,
            ..
        } = solution
        else {
            return Err(RuntimeError::InvalidValue("自动规划求解失败".to_string()));
        };
        let environment_note = if project_doc.planning.preserve_existing_mechanics
            || project_doc.planning.ignore_surface_conditions
        {
            String::new()
        } else {
            existing_recipe_surface_note(store, factory_doc)
        };
        let mut diagnostic = crate::Diagnostic::new(
            "auto-plan-not-solved",
            crate::auto_plan::with_planning_notices(
                format!("自动规划未求解：{description}{environment_note}"),
                &planning_notices,
            ),
        );
        diagnostic.no_provider = no_provider;
        diagnostic.no_consumer = no_consumer;
        return Err(RuntimeError::Diagnostic(Box::new(diagnostic)));
    };
    if enumeration.compact() {
        for id in prim
            .iter()
            .filter(|(_, value)| **value != 0.)
            .map(|(id, _)| id)
            .chain(cooling.active(&prim))
            .filter_map(|id| id.mechanic())
        {
            enumeration.restore(id, &mut candidates[id.0 as usize]);
        }
    }
    let witnesses = cooling
        .active(&prim)
        .filter_map(|id| id.mechanic().map(|id| &candidates[id.0 as usize]))
        .collect::<Vec<_>>();
    let has_negative_load = prim.values().any(|&x| x < 0.);
    let filtered = crate::auto_plan::used_candidates(&candidates, prim);
    let mut used = filtered.used;
    let candidates_used = used.len();
    let temperature_witnesses = support::factory(
        &mut used,
        factory_doc
            .mechanics
            .iter()
            .filter(|e| project_doc.planning.preserve_existing_mechanics && e.enabled)
            .map(|e| &e.mechanic),
        witnesses.into_iter(),
        &factory_doc.budgets,
        support::Expected {
            cost,
            verify_support: has_negative_load,
        },
        problem_for,
    )?;
    phase("complete", candidates_used);
    Ok((
        used,
        AutoPlanReport {
            planning_notices,
            temperature_witnesses,
            cutoff: filtered.cutoff,
            candidates_total: candidates.len(),
            candidates_considered: filtered.considered,
            candidates_used,
            variables_before: report.variables_before,
            variables_after: report.variables_after,
            solver: project_doc.settings.solver,
        },
    ))
}

/// Both factory scopes share the same physical policy. Classify before
/// building the pricing cone, and preserve the location of every balance.
pub(crate) fn classify_balances<I: ItemIdent, R: ItemIdent>(
    problem: &mut SolverData<I, R>,
    key: impl Fn(&I) -> &DualVar,
) {
    for item in problem
        .flows
        .values()
        .flat_map(|s| s.coefficients.keys())
        .chain(problem.sources.keys())
        .chain(problem.target.iter().flat_map(|t| t.coefficients.keys()))
    {
        let flow = key(item);
        if matches!(flow, DualVar::Pollution { .. }) {
            problem.unconstrained.insert(item.clone());
        } else if flow.requires_energy_use() {
            problem.exact_balance.insert(item.clone());
        }
    }
}

/// 显式保留模式：将已启用的手动机制与自动生成候选一并纳入；追加写回时保持停用条目原状态不变。
pub(crate) fn include_existing_candidates(
    candidates: &mut Vec<Mechanic>,
    factory: &FactoryDocument,
) -> usize {
    use crate::auto_plan::existing::{Index, additions};
    // Ordinary factories have historically excluded an exact disabled
    // configuration. An explicitly enabled copy still participates.
    if factory.mechanics.iter().any(|e| !e.enabled) {
        let mut disabled = Index::new();
        for entry in factory.mechanics.iter().filter(|e| !e.enabled) {
            disabled.insert(&entry.mechanic);
        }
        candidates.retain(|m| disabled.find(m).is_none());
    }
    let extra = additions(
        factory
            .mechanics
            .iter()
            .filter(|e| e.enabled)
            .map(|e| &e.mechanic),
        candidates.iter(),
    );
    let generated = candidates.len();
    candidates.extend(extra.into_iter().cloned());
    generated
}

/// 手动工厂求解允许地表条件例外，而自动枚举严格遵守条件；失败时向调用方说明差异而不误拒合法候选。
fn existing_recipe_surface_note(store: &PrototypeStore, factory: &FactoryDocument) -> String {
    let Some(properties) = crate::planet::surface_properties_of(
        store,
        factory.settings.planet.as_deref(),
        factory.settings.surface.as_deref(),
    ) else {
        return String::new();
    };
    let mut rejected = Vec::new();
    for entry in factory.mechanics.iter().filter(|entry| entry.enabled) {
        let Mechanic::Recipe(mechanic) = &entry.mechanic else {
            continue;
        };
        let Some(recipe) = store
            .get(PrototypeGroup::Recipe, &mechanic.recipe.id)
            .and_then(|record| record.component::<metatorio_data::RecipeComponent>())
        else {
            continue;
        };
        if !crate::planet::surface_condition_satisfied(
            store,
            &recipe.surface_conditions,
            &properties,
        ) {
            let message = format!(
                "{}：{}",
                mechanic.recipe.id,
                recipe
                    .surface_conditions
                    .iter()
                    .map(crate::prototype::surface_condition_text)
                    .collect::<Vec<_>>()
                    .join("、")
            );
            if !rejected.contains(&message) {
                rejected.push(message);
            }
        }
    }
    if rejected.is_empty() {
        return String::new();
    }
    format!(
        "；现有工厂配方不满足当前星球/地表条件，自动规划未枚举这些配方（手动重算不执行此过滤）：{}",
        rejected.join("；")
    )
}

pub(crate) fn conversion_targets<K: Clone + Eq + std::hash::Hash>(
    target: &AIndexMap<K, f64>,
    terms: impl Iterator<Item = K>,
) -> AIndexMap<K, f64> {
    let mut keys = target.clone();
    for key in terms {
        keys.entry(key).or_insert(1.0);
    }
    keys
}
/// 计算配方机制的单机物品总流速惩罚（输入+输出 `DualVar::Item` 绝对速率之和 × 配置系数）。
pub fn recipe_item_flow_penalty(
    mechanic: &Mechanic,
    flow: &Flow,
    costs: &crate::document::OrbitalTransportCosts,
) -> f64 {
    if costs.item_flow_penalty_per_sec <= 0.0 || !matches!(mechanic, Mechanic::Recipe(_)) {
        return 0.0;
    }
    let total_item_flow: f64 = flow
        .iter()
        .filter_map(|(var, &rate)| matches!(var, DualVar::Item(_)).then_some(rate.abs()))
        .sum();
    total_item_flow * costs.item_flow_penalty_per_sec
}

fn build_autoplan_problem(
    store: &PrototypeStore,
    factory_doc: &FactoryDocument,
    costs: &crate::document::OrbitalTransportCosts,
    target: &Flow,
    all_sources: &Flow,
    mechanics: &[Mechanic],
    expansion: metatorio_core::Expansion<MechanicId>,
) -> SolverData<DualVar, ExpandedVarId> {
    let mut flows = expansion
        .variables
        .into_iter()
        .map(|variable| {
            let penalty = mechanics
                .get(variable.config.0 as usize)
                .map_or(0.0, |m| recipe_item_flow_penalty(m, &variable.flow, costs));
            (
                ExpandedVarId::Mechanic(variable.config),
                (variable.flow, variable.cost + penalty),
            )
        })
        .collect();
    let conversion_target = conversion_targets(
        target,
        factory_doc
            .target_expressions
            .iter()
            .flat_map(|e| e.terms.iter().map(|t| t.flow.clone())),
    );
    add_conversion_flows(&mut flows, store, &conversion_target, all_sources);
    let mut problem = SolverData::new_simple(target.clone(), flows);
    problem.sources = all_sources.clone();
    // 自动规划默认严格供给。
    problem.strict_source = true;
    problem.strict_sink = factory_doc.strict_sink;
    problem.target.extend(
        factory_doc
            .target_expressions
            .iter()
            .map(inputs::expression),
    );
    classify_balances(&mut problem, |i| i);
    problem
}

/// 自动规划**写回前**的候选过滤记录（随 SolveResult 的 report 返回）。
#[derive(Debug, Clone, Default, PartialEq)]
pub struct AutoPlanReport {
    pub planning_notices: Vec<String>,
    /// 另行保留的零负荷温度配置，不计作候选解非零变量。
    pub temperature_witnesses: usize,
    /// 候选过滤阈值。
    pub cutoff: f64,
    /// 进入 LP 的候选总数。
    pub candidates_total: usize,
    /// 进入阈值判定的真实机制数（不含辅助转换流）。
    pub candidates_considered: usize,
    /// 判定为「使用中」并写回的机制数。
    pub candidates_used: usize,
    /// 求解器侧的变量记录（顶点解下 variables_after 就是支撑集大小）。
    pub variables_before: usize,
    pub variables_after: usize,
    /// 本次自动规划使用的后端。
    pub solver: metatorio_solver::LpSolver,
}

/// 一次求解结果里每机制的用量。
///
/// `SolveStatus::Solved.mechanics` 是**所有 LP 变量**（含取值为 0 的），所以每个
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

/// 该消息是否可能改变项目的可达性（里程碑/无视可达性/绑定上下文/换仓库）。
/// 若是则需失效 `accessibilities` 缓存；否则保留（可达性计算耗时，不每次重算）。
fn message_affects_accessibility(message: &AppMessage) -> bool {
    match message {
        AppMessage::Settings { action, .. } => {
            use crate::{SettingAction, SettingKey};
            let relevant = |k: &SettingKey| k.impact().accessibility();
            match action {
                SettingAction::Localize { .. } => false,
                SettingAction::Inherit { fields } => fields.iter().any(relevant),
                SettingAction::Set(edit) => SettingKey::for_edit(edit).as_ref().is_ok_and(relevant),
            }
        }
        // 撤销/重做也会恢复里程碑、上下文和无视可达性设置。
        AppMessage::History(_) => true,
        AppMessage::Project { action, .. } => {
            matches!(action, ProjectAction::SetContext { .. })
                || crate::SettingKey::for_edit(action).is_ok_and(|key| key.impact().accessibility())
        }
        AppMessage::Application(action) => matches!(
            action,
            ApplicationAction::LoadGameContext { .. }
                | ApplicationAction::LoadCachedContext
                | ApplicationAction::SetActiveContext { .. }
                | ApplicationAction::DeleteContext { .. }
        ),
        _ => false,
    }
}

// One immutable template per runtime. An in-flight snapshot can retain
// its own Arc without holding the slot lock during a native solve.
#[derive(Debug)]
struct FactoryTemplate {
    store: std::sync::Weak<PrototypeStore>,
    game: GameState,
    factory: FactoryDocument,
    costs: crate::document::OrbitalTransportCosts,
    solver: metatorio_solver::LpSolver,
    lp: metatorio_solver::PreparedTargets<DualVar, ExpandedVarId>,
    variable_costs: HashMap<ExpandedVarId, f64>,
}

impl FactoryTemplate {
    fn matches(
        &self,
        store: &Arc<PrototypeStore>,
        game: &GameState,
        f: &FactoryDocument,
        settings: &ProjectSettings,
    ) -> bool {
        let old = &self.factory;
        self.store.as_ptr() == Arc::as_ptr(store)
            && self.solver == settings.solver
            && self.costs == settings.orbital_transport_costs
            && &self.game == game
            && old.settings == f.settings
            && old.strict_source == f.strict_source
            && old.strict_sink == f.strict_sink
            && old.budgets == f.budgets
            && old.external_inputs == f.external_inputs
            && old.targets.len() == f.targets.len()
            && old
                .targets
                .iter()
                .zip(&f.targets)
                .all(|(a, b)| a.flow == b.flow)
            && old.target_expressions.len() == f.target_expressions.len()
            && old
                .target_expressions
                .iter()
                .zip(&f.target_expressions)
                .all(|(a, b)| a.terms == b.terms)
            && old.mechanics == f.mechanics
    }
}

/// Natural sources are free even under strict supply. Explicit prices take
/// precedence and use the same energy keys in solves, planning and audits.
fn factory_source_parts(
    prototype: &PrototypeStore,
    factory: &FactoryDocument,
) -> Result<(Flow, Flow), RuntimeError> {
    let explicit = crate::supply::explicit_prices(&factory.external_inputs)?;
    let mut implicit = Flow::default();
    if let Some(planet) = factory.settings.planet.as_deref() {
        implicit = crate::planet::implicit_source_flows(
            prototype,
            planet,
            factory.settings.surface.as_deref(),
        );
        for key in explicit.keys() {
            implicit.shift_remove(key);
        }
    }
    Ok((implicit, explicit))
}

pub(crate) fn factory_source_prices(
    prototype: &PrototypeStore,
    factory: &FactoryDocument,
) -> Result<Flow, RuntimeError> {
    let (mut sources, explicit) = factory_source_parts(prototype, factory)?;
    sources.extend(explicit);
    Ok(sources)
}

type FactoryProblem = (
    SolverData<DualVar, ExpandedVarId>,
    HashMap<ExpandedVarId, f64>,
);

pub(crate) fn build_factory_problem(
    prototype: &PrototypeStore,
    project: &ProjectDocument,
    factory: &FactoryDocument,
    game: &GameState,
    target: Flow,
) -> Result<FactoryProblem, RuntimeError> {
    build_enumerated_factory_problem(
        prototype,
        project,
        factory,
        game,
        target,
        &Enumeration::Physical,
    )
}

pub(crate) fn build_enumerated_factory_problem(
    prototype: &PrototypeStore,
    project: &ProjectDocument,
    factory: &FactoryDocument,
    game: &GameState,
    target: Flow,
    enumeration: &Enumeration,
) -> Result<FactoryProblem, RuntimeError> {
    crate::validate::factory_profile(prototype, factory, false, &[])?;
    let all_sources = factory_source_prices(prototype, factory)?;
    let context = Context::new(prototype, game);
    let mut mech_by_id = HashMap::with_capacity(factory.mechanics.len());
    for entry in &factory.mechanics {
        if entry.enabled {
            mech_by_id.insert(entry.id, &entry.mechanic);
        }
    }
    let expansion = enumeration.expand(
        factory
            .mechanics
            .iter()
            .filter(|entry| entry.enabled)
            .map(|entry| (entry.id, &entry.mechanic)),
        &context,
        true,
    )?;

    // 每台实例成本由展开阶段写入每个变量（ExpandedVariable.cost），
    // 太阳能会随表面倍率叠加蓄电器面积——作为 LP 目标系数。
    let mut flows = AIndexMap::default();
    let mut variable_costs = HashMap::new();
    for variable in expansion.variables {
        let flow_id = ExpandedVarId::Mechanic(variable.config);
        let penalty = mech_by_id.get(&variable.config).map_or(0.0, |m| {
            recipe_item_flow_penalty(m, &variable.flow, &project.settings.orbital_transport_costs)
        });
        let cost = variable.cost + penalty;
        variable_costs.insert(flow_id, cost);
        flows.insert(flow_id, (variable.flow, cost));
    }

    // 零成本转换流（子类型关系，复刻原版 planner.rs:264-316 并扩展）：
    // 温度区间放宽、燃料子类型提升、filter 归并、定点温度互转（FluidHeat 平衡）。
    let conversion_target = conversion_targets(
        &target,
        factory
            .target_expressions
            .iter()
            .flat_map(|e| e.terms.iter().map(|t| t.flow.clone())),
    );
    add_conversion_flows(&mut flows, prototype, &conversion_target, &all_sources);
    let mut problem = SolverData::new_simple(target, flows);
    problem.sources = all_sources;
    problem.strict_source = factory.strict_source;
    problem.strict_sink = factory.strict_sink;
    problem.solver = project.settings.solver;
    problem
        .target
        .extend(factory.target_expressions.iter().map(inputs::expression));
    classify_balances(&mut problem, |i| i);

    Ok((problem, variable_costs))
}

fn solve_document(
    snapshot: &SolveSnapshot,
    accessibility: &metatorio_core::Accessibility,
    session: Option<&metatorio_solver::EditSession>,
    templates: Option<&Mutex<Option<Arc<FactoryTemplate>>>>,
    witnesses: Option<&mut Vec<MechanicId>>,
) -> Result<SolveResult, RuntimeError> {
    check_solve_cancelled()?;
    let prototype = &snapshot.store;
    let project = &snapshot.project_doc;
    let factory = &snapshot.factory_doc;
    // Planning checks the eligible prototypes as a set, including candidates
    // that could not be enumerated. A failed replay only checks active rows.
    let replay = witnesses.is_none();
    let finish = |solution, costs: &HashMap<_, _>| {
        let mut result = factory_result(
            solution,
            costs,
            snapshot.project,
            snapshot.factory,
            project.settings.solver,
        );
        if replay && let SolveStatus::NotSolved { description, .. } = &mut result.status {
            crate::auto_plan::fluids::explain_inlets(
                description,
                prototype,
                factory
                    .mechanics
                    .iter()
                    .filter(|e| e.enabled)
                    .map(|e| &e.mechanic),
            );
        }
        result
    };
    crate::validate::indicators(prototype, factory.budgets.iter().map(|b| &b.metric), false)?;
    let mut game = make_game_state_with_accessibility(prototype, project, accessibility);
    apply_environment_to_game_state(
        prototype,
        &mut game,
        factory.settings.planet.as_deref(),
        factory.settings.surface.as_deref(),
    );
    let target = inputs::targets(&factory.targets);
    if let (Some(session), Some(slot), None) = (session, templates, &witnesses)
        && let Some(cached) = slot.lock().ok().and_then(|guard| guard.clone())
        && cached.matches(prototype, &game, factory, &project.settings)
    {
        let amounts: Vec<_> = target
            .values()
            .copied()
            .chain(factory.target_expressions.iter().map(|e| e.constant))
            .collect();
        if let Some(solution) = cached.lp.resolve(&amounts, session) {
            check_solve_cancelled()?;
            return Ok(finish(solution, &cached.variable_costs));
        }
        check_solve_cancelled()?;
    }
    let (problem, variable_costs) =
        build_factory_problem(prototype, project, factory, &game, target)?;
    let cooling = witnesses
        .as_ref()
        .map(|_| support::TemperatureSupport::collect(&problem, |id| id.mechanic().is_some()))
        .transpose()?;
    check_solve_cancelled()?;
    let mut prepared = None;
    let (solution, budgets) = if factory.budgets.is_empty() {
        (
            problem.solve_and_prepare(session, |_| {}, templates.map(|_| &mut prepared)),
            vec![],
        )
    } else {
        crate::analysis::solve_factory_budgets(problem, factory, session)?
    };
    check_solve_cancelled()?;
    if let (Some(cooling), Some(witnesses), SolverSolution::Solved { prim, .. }) =
        (cooling, witnesses, &solution)
    {
        witnesses.extend(cooling.active(prim).filter_map(|id| id.mechanic()));
    }
    let mut result = finish(solution, &variable_costs);
    result.report.budgets = budgets;
    if let (Some(slot), Some(lp)) = (templates, prepared) {
        let next = Arc::new(FactoryTemplate {
            store: Arc::downgrade(prototype),
            game,
            factory: factory.clone(),
            costs: project.settings.orbital_transport_costs,
            solver: project.settings.solver,
            lp,
            variable_costs,
        });
        if let Ok(mut guard) = slot.lock() {
            *guard = Some(next);
        }
    }
    Ok(result)
}

fn factory_result(
    solution: SolverSolution<DualVar, ExpandedVarId>,
    variable_costs: &HashMap<ExpandedVarId, f64>,
    project_id: ProjectId,
    factory_id: FactoryId,
    solver: metatorio_solver::LpSolver,
) -> SolveResult {
    match solution {
        SolverSolution::Solved {
            prim,
            prim_scale,
            dual_scale,
            sum,
            cost,
            report,
            ..
        } => SolveResult {
            revision: 0,
            project: project_id,
            factory: factory_id,
            report: SolveDiagnostics::from_solver(report),
            status: SolveStatus::Solved {
                cost,
                mechanics: prim
                    .into_iter()
                    .map(|(id, amount)| {
                        let scale = prim_scale.get(&id).copied().unwrap_or(1.0);
                        MechanicSolution {
                            mechanic: id.mechanic().unwrap_or(MechanicId(u64::MAX)),
                            amount,
                            rate: amount / scale.max(1e-12),
                            cost: variable_costs.get(&id).copied().unwrap_or(1.0),
                            scale,
                            is_virtual: id.mechanic().is_none(),
                        }
                    })
                    .collect(),
                flows: sum
                    .into_iter()
                    .map(|(flow, amount)| {
                        let scale = dual_scale.get(&flow).copied().unwrap_or(1.0);
                        FlowBalance {
                            flow,
                            amount,
                            rate: amount / scale.max(1e-12),
                            scale,
                        }
                    })
                    .collect(),
            },
        },
        SolverSolution::NotSolved {
            no_provider,
            no_consumer,
            description,
        } => SolveResult {
            revision: 0,
            project: project_id,
            factory: factory_id,
            report: SolveDiagnostics {
                solver,
                ..SolveDiagnostics::default()
            },
            status: SolveStatus::NotSolved {
                no_provider,
                no_consumer,
                description,
            },
        },
    }
}

/// 零成本转换流：表达流之间的子类型关系，复刻原版 planner.rs:264-316 并扩展。
///
/// 1. 温度区间子类型：窄区间流可放宽为包含它的宽区间流（`[T,T] ⊆ [T1,T2]`）。
/// 2. 定点温度互转（**只降温**）：同种流体从高温定点降到低温定点，把显热排进
///    对应 FluidHeat。升温方向被刻意移除——`FluidHeat` 无温度，模型无法表达
///    「热源必须比目标更热」，升温边等于没有火用代价的自由升温，会让温度梯度
///    自持周转（从单一温度热源净提取功），违反热力学第二定律。想要某个温度必须
///    由原型声明的产出点提供（锅炉 `target_temperature` / 配方产物温度 /
///    流体默认温度），由 `auto_plan::enumerate_energy` 铺开候选。守卫见
///    `temperature_conversion_only_cools_never_heats`。
/// 3. 燃料兼容：燃料物品的供给键（ItemFuelSupply，物品可声明多个类别）与
///    burner 的需求键（ItemFuel，机器接受的类别集合）**有重叠**即生成零成本
///    转换；带燃尽产物的燃料只能供给带燃尽产物物品栏的机器，无燃尽产物的
///    燃料可供给任何机器。供给/需求分列两种 DualVar，转换严格单向，避免
///    无关类别集合经中间键桥接。
/// 4. filter 归并：带具体流体 filter 的 FluidHeat/FluidFuel 归并为空串
///    （"任意流体"）抽象流。
/// 5. 热网只允许高温向低温分配。不限温度的外供热使用独立入口。
///
/// 辅助转换变量使用独立 ID，不占用真实机制 ID。
pub fn add_conversion_flows(
    flows: &mut AIndexMap<ExpandedVarId, (Flow, f64)>,
    prototype: &PrototypeStore,
    target: &Flow,
    sources: &Flow,
) {
    // 收集求解中实际出现的流键（含绝对值，避免正负相消漏掉）。
    let mut seen: Flow = target.clone();
    for (key, value) in sources {
        *seen.entry(key.clone()).or_insert(0.0) += value.abs();
    }
    for (flow, _) in flows.values() {
        for (key, value) in flow {
            *seen.entry(key.clone()).or_insert(0.0) += value.abs();
        }
    }

    let mut aux = flows
        .keys()
        .filter_map(|id| match id {
            ExpandedVarId::Conversion(index) => Some(index + 1),
            ExpandedVarId::Mechanic(_) => None,
        })
        .max()
        .unwrap_or(0);
    let mut add_aux = |flows: &mut AIndexMap<ExpandedVarId, (Flow, f64)>, flow: Flow| {
        flows.insert(ExpandedVarId::Conversion(aux), (flow, 0.0));
        aux += 1;
    };

    // Each W traverses a chain of grades, never two parallel copies of a
    // balance. Only start at an actual source: in non-strict mode a missing
    // high-temperature consumer must not become a free provider downstream.
    let mut grades: Vec<_> = seen
        .keys()
        .filter_map(|key| match key {
            DualVar::HeatAt { temperature } => Some((temperature.0, key)),
            DualVar::Heat => Some((f64::NEG_INFINITY, key)),
            _ => None,
        })
        .collect();
    grades.sort_unstable_by(|a, b| b.0.total_cmp(&a.0));
    let mut higher = sources.get_key_value(&DualVar::HeatSupply).map(|(k, _)| k);
    for (_, grade) in grades {
        if let Some(from) = higher {
            // The conversion activity counts MW. Its row coefficients stay
            // in watts, close to the magnitudes of real thermal equipment.
            let step = [(from.clone(), -1e6), (grade.clone(), 1e6)]
                .into_iter()
                .collect();
            add_aux(flows, step);
        } else if !sources.contains_key(grade)
            && !flows
                .values()
                .any(|(flow, _)| flow.get(grade).is_some_and(|q| *q > 0.))
        {
            continue;
        }
        higher = Some(grade);
    }

    // 温度区间子类型 + 定点温度互转（BTreeMap 保证辅助转换列顺序跨进程确定）
    let mut fluid_temps: std::collections::BTreeMap<String, Vec<[i32; 2]>> =
        std::collections::BTreeMap::new();
    for key in seen.keys() {
        if let DualVar::Fluid { name, temperature } = key {
            let list = fluid_temps.entry(name.clone()).or_default();
            if !list.contains(temperature) {
                list.push(*temperature);
            }
        }
    }
    for (name, temps) in &fluid_temps {
        for narrow in temps {
            for broad in temps {
                if narrow[0] >= broad[0] && narrow[1] <= broad[1] && narrow != broad {
                    let mut flow = Flow::default();
                    flow.insert(
                        DualVar::Fluid {
                            name: name.clone(),
                            temperature: *narrow,
                        },
                        -1.0,
                    );
                    flow.insert(
                        DualVar::Fluid {
                            name: name.clone(),
                            temperature: *broad,
                        },
                        1.0,
                    );
                    add_aux(flows, flow);
                }
            }
        }
        let fixed: Vec<i32> = temps
            .iter()
            .filter(|interval| interval[0] == interval[1])
            .map(|interval| interval[0])
            .collect();
        if fixed.len() > 1 {
            let heat_capacity = prototype
                .get(PrototypeGroup::Fluid, name)
                .and_then(|record| record.component::<FluidComponent>())
                .map(|fluid| fluid.heat_capacity().amount)
                .unwrap_or(0.0);
            for &t1 in &fixed {
                for &t2 in &fixed {
                    // **只保留降温**（t2 < t1）：把显热排进 FluidHeat。
                    //
                    // 升温边（t2 > t1，消耗 FluidHeat）被刻意移除。原因是它违反
                    // 热力学第二定律：`FluidHeat` 是**无温度的标量**，模型无法表达
                    // 「热源必须比目标更热」，于是「消耗热量把低温流体升到任意高温」
                    // 就等于没有火用（exergy）代价的自由升温；而升温与降温按同一套
                    // 显热计价、方向对称，温度梯度会变成可以自持周转的东西——汽轮机
                    // 在高温端取功，排气冷却放出的热再拿去重新升温，等于从单一温度
                    // 热源净提取功（卡诺上限被绕过）。
                    //
                    // 想要某个温度，必须由**原型声明**的产出点提供（锅炉
                    // `target_temperature` / 配方产物温度 / 流体默认温度），并由枚举层
                    // 在可行温度上铺开候选，见 `auto_plan::enumerate_energy`。
                    if t2 >= t1 {
                        continue;
                    }
                    // 1 单位流体从 t1 降到 t2 放出的热量（交给 FluidHeat）。
                    let heat = heat_capacity * (f64::from(t2) - f64::from(t1));
                    let mut flow = Flow::default();
                    flow.insert(
                        DualVar::Fluid {
                            name: name.clone(),
                            temperature: [t1, t1],
                        },
                        -1.0,
                    );
                    flow.insert(
                        DualVar::Fluid {
                            name: name.clone(),
                            temperature: [t2, t2],
                        },
                        1.0,
                    );
                    flow.insert(
                        DualVar::FluidHeat {
                            filter: name.clone(),
                        },
                        -heat,
                    );
                    add_aux(flows, flow);
                }
            }
        }
    }

    // 燃料兼容：燃料物品的供给键（ItemFuelSupply，物品声明的类别集合）与
    // burner 的需求键（ItemFuel，机器接受的类别集合）**只要有重叠**即兼容
    // （factorio 2.1 起物品可声明多个燃料类别，与配方类似）。二者分列不同
    // DualVar，转换因此严格单向（供给 → 需求），无关类别集合不会经中间键
    // 互相桥接（重叠关系不可传递）。带燃尽产物的燃料只能供给带燃尽产物
    // 物品栏的机器；无燃尽产物的燃料可供给任何机器。
    {
        let mut supplies: Vec<(Vec<String>, bool)> = Vec::new();
        let mut demands: Vec<(Vec<String>, bool)> = Vec::new();
        for key in seen.keys() {
            match key {
                DualVar::ItemFuelSupply {
                    category,
                    has_burnt_result,
                } if !category.is_empty()
                    && !supplies.contains(&(category.clone(), *has_burnt_result)) =>
                {
                    supplies.push((category.clone(), *has_burnt_result));
                }
                DualVar::ItemFuel {
                    category,
                    has_burnt_result,
                } if !category.is_empty()
                    && !demands.contains(&(category.clone(), *has_burnt_result)) =>
                {
                    demands.push((category.clone(), *has_burnt_result));
                }
                _ => {}
            }
        }
        for (supply, supply_burnt) in &supplies {
            for (demand, demand_burnt) in &demands {
                if !supply.iter().any(|category| demand.contains(category)) {
                    continue;
                }
                if *supply_burnt && !*demand_burnt {
                    continue;
                }
                let mut flow = Flow::default();
                flow.insert(
                    DualVar::ItemFuelSupply {
                        category: supply.clone(),
                        has_burnt_result: *supply_burnt,
                    },
                    -1.0,
                );
                flow.insert(
                    DualVar::ItemFuel {
                        category: demand.clone(),
                        has_burnt_result: *demand_burnt,
                    },
                    1.0,
                );
                add_aux(flows, flow);
            }
        }
    }

    // filter 归并：FluidHeat{F} / FluidFuel{F} → 空串（任意流体）。
    for key in seen.keys() {
        let flow = match key {
            DualVar::FluidHeat { filter } if !filter.is_empty() => {
                let mut f = Flow::default();
                f.insert(
                    DualVar::FluidHeat {
                        filter: filter.clone(),
                    },
                    -1.0,
                );
                f.insert(
                    DualVar::FluidHeat {
                        filter: String::new(),
                    },
                    1.0,
                );
                Some(f)
            }
            DualVar::FluidFuel { filter } if !filter.is_empty() => {
                let mut f = Flow::default();
                f.insert(
                    DualVar::FluidFuel {
                        filter: filter.clone(),
                    },
                    -1.0,
                );
                f.insert(
                    DualVar::FluidFuel {
                        filter: String::new(),
                    },
                    1.0,
                );
                Some(f)
            }
            _ => None,
        };
        if let Some(flow) = flow {
            add_aux(flows, flow);
        }
    }
}

/// 单台实例成本已移至 core（`metatorio_core::instance_cost`），此处 re-export
/// 以保持既有调用方（Tauri / auto_plan）的导入路径不变。
pub use metatorio_core::instance_cost;

/// 从项目设置构建求解用的 GameState（品质上限/采矿/配方产能加成）。
///
/// 产能 = **自动推算**（从可达性：可达的无限产能科技按等级贡献）+
/// 用户覆盖（2.a 固定配方值替换自动；2.b 无限科技等级替换默认等级；
/// 2.c 忽略时丢弃自动但保留用户值）。
pub fn make_game_state(prototype: &PrototypeStore, project: &ProjectDocument) -> GameState {
    let options = project_accessibility_options(project);
    let accessibility = metatorio_core::accessibility::compute_accessibility(prototype, &options);
    make_game_state_with_accessibility(prototype, project, &accessibility)
}

fn max_quality_index(
    order: &[String],
    settings: &crate::ProjectSettings,
    required: Option<&str>,
) -> usize {
    if settings.all_accessible {
        order.len().saturating_sub(1)
    } else {
        required
            .or(settings.quality_limit.as_deref())
            .and_then(|quality| order.iter().position(|q| q == quality))
            .unwrap_or(0)
    }
}

/// 与 `make_game_state` 等价，但复用**外部已算好**的可达性结果，而不是在
/// 调用处重新 `compute_accessibility`。py(Pyanodon) 上下文下该计算约 2.5s，
/// 是"创建新工厂都卡"的主因——求解/自动规划/悬停展开都走这里，必须复用
/// runtime 缓存的 `project_accessibility`。
pub fn make_game_state_with_accessibility(
    prototype: &PrototypeStore,
    project: &ProjectDocument,
    accessibility: &metatorio_core::Accessibility,
) -> GameState {
    let mut game = GameState {
        reactor_neighbours: project.settings.reactor_neighbours.clone(),
        ..Default::default()
    };
    let qualities = prototype.quality_order();
    if !qualities.is_empty() {
        game.qualities = qualities.to_vec();
    }
    let required = if project.settings.all_accessible {
        None
    } else {
        project.required_quality_increase(prototype)
    };
    game.max_quality = max_quality_index(&game.qualities, &project.settings, required);
    let productivity = productivity_for_game(prototype, project, accessibility);
    game.mining_productivity = productivity.mining_productivity;
    game.recipe_productivity = productivity.recipe_productivity;
    game
}

pub(crate) fn project_accessibility_options(project: &ProjectDocument) -> AccessibilityOptions {
    AccessibilityOptions {
        ignore_surface_conditions: project.planning.ignore_surface_conditions,
        ..accessibility_options(&project.settings)
    }
}

/// 里程碑/可达性选项（由项目设置派生），供 `project_accessibility` 与
/// 产能自动推算共用，避免两处构建不一致。
pub fn accessibility_options(settings: &ProjectSettings) -> AccessibilityOptions {
    AccessibilityOptions {
        forced_accessible: settings
            .milestones
            .iter()
            .filter(|milestone| milestone.unlocked)
            .map(|milestone| milestone.node.clone())
            .collect(),
        forced_inaccessible: settings
            .milestones
            .iter()
            .filter(|milestone| !milestone.unlocked)
            .map(|milestone| milestone.node.clone())
            .collect(),
        ignore_surface_conditions: false,
        all_accessible: settings.all_accessible,
    }
}

/// 计算项目的最终配方/采矿产能（自动推算 + 用户覆盖）。
///
/// 复用调用方算好的 `accessibility`（避免在求解/悬停等高频路径重复
/// `compute_accessibility`）。
fn productivity_for_game(
    prototype: &PrototypeStore,
    project: &ProjectDocument,
    accessibility: &metatorio_core::Accessibility,
) -> metatorio_core::ProductivityResult {
    let levels: Vec<(String, u32)> = project
        .settings
        .infinite_levels
        .iter()
        .map(|level| (level.tech.clone(), level.level))
        .collect();
    let auto = metatorio_core::productivity::compute_productivity(
        prototype,
        accessibility,
        &levels,
        project.settings.ignore_productivity,
    );

    // 2.a：用户固定配方值**替换**该配方的自动推算值。
    let mut recipe_productivity = auto.recipe_productivity;
    for user in &project.settings.recipe_productivity {
        recipe_productivity.insert(user.recipe.clone(), user.productivity);
    }

    // 采矿：用户设定的固定值（非 0）替换自动推算值。
    let mining_productivity = if project.settings.mining_productivity != 0.0 {
        project.settings.mining_productivity
    } else {
        auto.mining_productivity
    };

    metatorio_core::ProductivityResult {
        recipe_productivity,
        mining_productivity,
    }
}

/// surface 在当前模型中表示所在星球的轨道类型；轨道持续满日照。
/// 原型中的太阳能系数为百分比，昼夜周期为 tick。原型缺省值优先于应用回退。
pub fn apply_environment_to_game_state(
    store: &PrototypeStore,
    game: &mut GameState,
    planet: Option<&str>,
    surface: Option<&str>,
) {
    use metatorio_data::store::PrototypeGroup;
    use metatorio_data::{PlanetComponent, SpaceLocationComponent, SurfacePropertyComponent};
    game.solar_continuous_daylight = surface.is_some();
    game.entities_require_heating = surface.is_none()
        && planet
            .and_then(|name| store.get(PrototypeGroup::Planet, name))
            .and_then(|record| record.component::<PlanetComponent>())
            .is_some_and(|planet| planet.entities_require_heating);
    game.surface_properties =
        crate::planet::surface_properties_of(store, planet, surface).unwrap_or_default();
    let property = |name: &str| {
        game.surface_properties.get(name).copied().or_else(|| {
            store
                .get(PrototypeGroup::SurfaceProperty, name)
                .and_then(|record| record.component::<SurfacePropertyComponent>())
                .map(|property| property.default_value)
        })
    };
    game.solar_power_multiplier = if surface.is_some() {
        planet
            .and_then(|name| {
                store
                    .get(PrototypeGroup::Planet, name)
                    .or_else(|| store.get(PrototypeGroup::SpaceLocation, name))
            })
            .and_then(|record| record.component::<SpaceLocationComponent>())
            .map_or(1.0, |location| location.solar_power_in_space / 100.0)
    } else {
        property("solar-power").map_or(1.0, |value| value / 100.0)
    };
    game.day_night_cycle = property("day-night-cycle").unwrap_or(25_200.0);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::document::{MechanicKind, RecipeProductivity};
    use crate::message::{
        FactoryAction, FlowAction, MechanicAction, MechanicListAction, ProjectAction,
        RecipeMechanicAction, RuntimeCommand, SolveAction,
    };
    use metatorio_core::IdWithQuality;
    use metatorio_data::store::PrototypeStore;
    use serde_json::json;

    #[cfg(feature = "highs")]
    #[test]
    #[ignore = "release timing with the real Space Age dump"]
    fn target_edit_timings() {
        use std::time::Instant;
        let mut doc: AppDocument =
            serde_json::from_str(include_str!("../tests/data/legendary-biter-egg.json")).unwrap();
        let project = doc.projects[0].id;
        let factory = doc.projects[0].factories[0].id;
        doc.projects[0].context_id = Some("edit-bench".into());
        doc.projects[0].settings.solver = metatorio_solver::LpSolver::Highs;
        let mut runtime = Runtime::from_document(doc).unwrap();
        let bytes = std::fs::read(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../assets/data-raw-dump.json"
        ))
        .unwrap();
        runtime.install_context(
            "edit-bench".into(),
            PrototypeStore::load(&serde_json::from_slice(&bytes).unwrap()).unwrap(),
        );
        runtime.auto_plan(project, factory).unwrap();
        let target = runtime.state.factory(project, factory).unwrap().targets[0].id;
        let mut timings = [Vec::new(), Vec::new(), Vec::new()];
        for i in 0..101 {
            runtime
                .dispatch(AppMessage::Factory {
                    project,
                    factory,
                    action: FactoryAction::Target(crate::message::TargetAction::SetAmount {
                        target,
                        amount: 1.0 + (i % 11) as f64,
                    }),
                })
                .unwrap();
            let snapshot = runtime.solve_snapshot_inputs(project, factory).unwrap();
            let access = snapshot.resolve_accessibility();
            let mut costs = [0.0; 3];
            for mode in [i % 3, (i + 1) % 3, (i + 2) % 3] {
                let start = Instant::now();
                let result = solve_document(
                    &snapshot,
                    &access,
                    (mode != 0).then_some(&snapshot.edit_sessions.factory),
                    (mode == 2).then_some(&snapshot.edit_sessions.prepared),
                    None,
                )
                .unwrap();
                if i > 0 {
                    timings[mode].push(start.elapsed());
                }
                let SolveStatus::Solved { cost, .. } = result.status else {
                    panic!("edit failed")
                };
                costs[mode] = cost;
            }
            for cost in &costs[1..] {
                assert!((costs[0] - cost).abs() < 1e-8 * costs[0].abs().max(1.0));
            }
        }
        for (name, mut times) in ["cold", "edit", "prepared"].into_iter().zip(timings) {
            times.sort();
            eprintln!("{name} median={:?} p95={:?}", times[49], times[94]);
        }
    }

    #[test]
    fn plan_reports_preserve_writeback_counts_and_universe_dimensions() {
        let mut result = crate::SolveResult {
            revision: 0,
            project: ProjectId(1),
            factory: FactoryId(2),
            report: crate::solve::SolveDiagnostics {
                variables_before: 7,
                variables_after: 3,
                solver: metatorio_solver::LpSolver::Microlp,
                ..Default::default()
            },
            status: SolveStatus::Solved {
                cost: 8.0,
                mechanics: vec![],
                flows: vec![],
            },
        };
        let report = crate::solve::AutoPlanReport {
            planning_notices: vec!["notice".to_owned()],
            variables_before: 100,
            variables_after: 2,
            solver: metatorio_solver::LpSolver::Soplex,
            cutoff: 1e-6,
            candidates_total: 100,
            candidates_considered: 90,
            candidates_used: 2,
            temperature_witnesses: 1,
        };
        let mut universe = crate::universe::UniverseSolveResult {
            revision: 1,
            project: result.project,
            universe: crate::id::UniverseId(3),
            status: crate::universe::UniverseSolveStatus::Solved {
                cost: 8.0,
                flows: vec![],
                mechanics: vec![],
            },
            report: result.report.clone(),
        };
        attach_universe_plan_report(&mut universe, report.clone());
        attach_auto_plan_report(&mut result, report);
        let json = serde_json::to_value(&result).unwrap();
        assert_eq!(json["report"]["variables_before"], 100);
        assert_eq!(json["report"]["temperature_witnesses"], 1);
        assert_eq!(json["report"]["planning_notices"][0], "notice");
        assert_eq!(result.report.variables_after, 2);
        assert_eq!(result.report.solver, metatorio_solver::LpSolver::Soplex);
        let expected = SolveDiagnostics {
            variables_before: 7,
            variables_after: 3,
            solver: metatorio_solver::LpSolver::Microlp,
            ..result.report
        };
        assert_eq!(universe.report, expected);
    }

    #[test]
    fn existing_candidates_are_deduplicated_and_disabled_entries_stay_excluded() {
        let make = |name: &str| {
            Mechanic::Recipe(metatorio_core::RecipeMechanic {
                recipe: IdWithQuality::new(name, "normal"),
                machine: IdWithQuality::new("machine", "normal"),
                module_config: Default::default(),
                fuel: None,
            })
        };
        let manual = make("manual");
        let disabled = make("disabled");
        let generated = make("generated");
        let factory = FactoryDocument {
            mechanics: vec![
                crate::document::MechanicEntry {
                    id: MechanicId(1),
                    enabled: true,
                    mechanic: manual.clone(),
                },
                crate::document::MechanicEntry {
                    id: MechanicId(2),
                    enabled: false,
                    mechanic: disabled.clone(),
                },
            ],
            ..Default::default()
        };
        let mut candidates = vec![generated.clone(), disabled.clone()];
        include_existing_candidates(&mut candidates, &factory);
        assert_eq!(candidates, vec![generated, manual]);
        let first = candidates.clone();
        include_existing_candidates(&mut candidates, &factory);
        assert_eq!(candidates, first);
        assert!(!factory.mechanics[1].enabled);
    }

    #[test]
    fn failed_planning_explains_existing_recipe_surface_mismatch() {
        let store=PrototypeStore::load(&json!({
            "recipe":{"space-only":{"type":"recipe","name":"space-only","ingredients":[],"results":[],"surface_conditions":[{"property":"gravity","min":0,"max":0}]}},
            "planet":{"nauvis":{"type":"planet","name":"nauvis","surface_properties":{"gravity":10}}},
            "surface":{"space-platform":{"type":"surface","name":"space-platform","surface_properties":{"gravity":0}}}
        })).unwrap();
        let mut factory = FactoryDocument::default();
        factory.settings.planet = Some("nauvis".into());
        factory.mechanics.push(crate::document::MechanicEntry {
            id: MechanicId(1),
            enabled: true,
            mechanic: Mechanic::Recipe(metatorio_core::RecipeMechanic {
                recipe: IdWithQuality::new("space-only", "normal"),
                machine: IdWithQuality::new("machine", "normal"),
                module_config: Default::default(),
                fuel: None,
            }),
        });
        let note = existing_recipe_surface_note(&store, &factory);
        assert!(note.contains("space-only") && note.contains("gravity"));
        factory.settings.planet = None;
        factory.settings.surface = Some("space-platform".into());
        assert!(existing_recipe_surface_note(&store, &factory).is_empty());
        factory.settings.surface = None;
        factory.settings.planet = Some("nauvis".into());
        factory.mechanics[0].enabled = false;
        assert!(existing_recipe_surface_note(&store, &factory).is_empty());
    }

    /// 求解不是 `Solved` 时没有任何"这个机制用没用"的信息：`mechanic_usage`
    /// 必须返回 `None`，让调用方拒绝清理，而不是拿空表把机制删光。
    #[test]
    fn mechanic_usage_is_none_when_not_solved() {
        let result = SolveResult {
            revision: 0,
            project: ProjectId(1),
            factory: FactoryId(2),
            report: SolveDiagnostics::default(),
            status: SolveStatus::NotSolved {
                no_provider: vec![],
                no_consumer: vec![],
                description: "not solved".to_string(),
            },
        };
        assert!(mechanic_usage(&result).is_none());
    }

    fn load_runtime() -> Runtime {
        let mut runtime = Runtime::new();
        let dump = json!({
            "item": {
                "iron-plate": {"type": "item", "name": "iron-plate", "stack_size": 100},
                "iron-gear-wheel": {"type": "item", "name": "iron-gear-wheel", "stack_size": 100}
            },
            "recipe": {
                "iron-gear-wheel": {
                    "type": "recipe",
                    "name": "iron-gear-wheel",
                    "category": "crafting",
                    "energy_required": 0.5,
                    "ingredients": [{"type": "item", "name": "iron-plate", "amount": 2}],
                    "results": [{"type": "item", "name": "iron-gear-wheel", "amount": 1}]
                }
            },
            "assembling-machine": {
                "assembling-machine-1": {
                    "type": "assembling-machine",
                    "name": "assembling-machine-1",
                    "crafting_categories": ["crafting"],
                    "crafting_speed": 0.5,
                    "energy_usage": "90kW",
                    "energy_source": {"type": "electric"}
                }
            }
        });
        runtime.install_context(
            "test-context".to_string(),
            PrototypeStore::load(&dump).unwrap(),
        );
        runtime.set_active_context(Some("test-context".to_string()));
        runtime
    }

    /// 可达性测试专用合成 dump：科技链 + 解锁配方链 + 手工制造。
    fn load_accessibility_runtime() -> Runtime {
        let mut runtime = Runtime::new();
        let dump = json!({
            "item": {
                "iron-ore": { "type": "item", "name": "iron-ore" },
                "iron-plate": { "type": "item", "name": "iron-plate" },
                "steel-plate": { "type": "item", "name": "steel-plate" },
                "magic-item": { "type": "item", "name": "magic-item" },
                "assembling-machine-1": {
                    "type": "item", "name": "assembling-machine-1",
                    "place_result": "assembling-machine-1"
                }
            },
            "fluid": {},
            "technology": {
                "tech-base": {
                    "type": "technology", "name": "tech-base",
                    "prerequisites": [], "enabled": true,
                    "effects": [], "unit": { "count": 10, "time": 10, "ingredients": [] }
                },
                "tech-steel": {
                    "type": "technology", "name": "tech-steel",
                    "prerequisites": ["tech-base"], "enabled": false,
                    "effects": [{ "type": "unlock-recipe", "recipe": "steel-plate" }],
                    "unit": { "count": 10, "time": 10, "ingredients": [] }
                }
            },
            "recipe": {
                "iron-ore": {
                    "type": "recipe", "name": "iron-ore",
                    "energy_required": 1,
                    "ingredients": [],
                    "results": [{ "type": "item", "name": "iron-ore", "amount": 1 }],
                    "categories": ["crafting"], "enabled": true
                },
                "iron-plate": {
                    "type": "recipe", "name": "iron-plate",
                    "energy_required": 1,
                    "ingredients": [{ "type": "item", "name": "iron-ore", "amount": 1 }],
                    "results": [{ "type": "item", "name": "iron-plate", "amount": 1 }],
                    "categories": ["crafting"], "enabled": true
                },
                "steel-plate": {
                    "type": "recipe", "name": "steel-plate",
                    "energy_required": 1,
                    "ingredients": [{ "type": "item", "name": "iron-plate", "amount": 1 }],
                    "results": [{ "type": "item", "name": "steel-plate", "amount": 1 }],
                    "categories": ["crafting"], "enabled": false
                }
            },
            "assembling-machine": {
                "assembling-machine-1": {
                    "type": "assembling-machine", "name": "assembling-machine-1",
                    "crafting_categories": ["crafting"], "crafting_speed": 1,
                    "module_slots": 0, "energy_usage": "90kW",
                    "energy_source": { "type": "electric", "drain": "0J" }
                }
            }
        });
        runtime.install_context(
            "test-context".to_string(),
            PrototypeStore::load(&dump).unwrap(),
        );
        runtime.set_active_context(Some("test-context".to_string()));
        runtime
    }

    /// 产能测试专用合成 dump：两个无限产能科技（采矿 + 配方）。
    fn load_productivity_runtime() -> Runtime {
        let mut runtime = Runtime::new();
        let dump = json!({
            "item": {
                "iron-plate": { "type": "item", "name": "iron-plate" },
                "steel-plate": { "type": "item", "name": "steel-plate" }
            },
            "fluid": {},
            "technology": {
                "mining-prod": {
                    "type": "technology", "name": "mining-prod",
                    "prerequisites": [], "enabled": true, "max_level": "infinite",
                    "effects": [{ "type": "mining-drill-productivity-bonus", "modifier": 0.1 }],
                    "unit": { "count": 1, "time": 1, "ingredients": [] }
                },
                "steel-prod": {
                    "type": "technology", "name": "steel-prod",
                    "prerequisites": [], "enabled": true, "max_level": "infinite",
                    "effects": [{ "type": "change-recipe-productivity", "recipe": "steel-plate", "change": 0.1 }],
                    "unit": { "count": 1, "time": 1, "ingredients": [] }
                }
            },
            // 产能覆盖需要配方原型存在（dispatch 会校验原型名）。
            "recipe": {
                "steel-plate": {
                    "type": "recipe", "name": "steel-plate", "energy_required": 1.0,
                    "ingredients": [], "results": [], "enabled": true
                }
            },
            "assembling-machine": {}
        });
        runtime.install_context(
            "test-context".to_string(),
            PrototypeStore::load(&dump).unwrap(),
        );
        runtime.set_active_context(Some("test-context".to_string()));
        runtime
    }

    fn new_project(runtime: &mut Runtime) -> ProjectId {
        runtime
            .dispatch(AppMessage::Application(
                crate::message::ApplicationAction::NewProject {
                    name: "test project".to_string(),
                },
            ))
            .unwrap();
        runtime.state.document().projects.last().unwrap().id
    }

    fn dispatch_project(runtime: &mut Runtime, project: ProjectId, action: ProjectAction) {
        runtime
            .dispatch(AppMessage::Project { project, action })
            .unwrap();
    }

    /// 撤销/重做是可 dispatch 的消息（GUI 与 MCP 同一入口）：经 Runtime::dispatch
    /// 走同一管线、不改可达性；撤销回退文档、重做再应用，且 revision 前进。
    #[test]
    fn history_messages_dispatch_through_the_runtime() {
        use crate::message::HistoryAction;

        let mut runtime = load_runtime();
        let project = new_project(&mut runtime);
        dispatch_project(
            &mut runtime,
            project,
            ProjectAction::SetName {
                name: "renamed".to_string(),
            },
        );
        assert_eq!(runtime.state.project(project).unwrap().name, "renamed");

        let undone = runtime
            .dispatch(AppMessage::History(HistoryAction::Undo))
            .unwrap();
        assert!(undone.changed);
        assert_eq!(runtime.state.project(project).unwrap().name, "test project");

        runtime
            .dispatch(AppMessage::History(HistoryAction::Redo))
            .unwrap();
        assert_eq!(runtime.state.project(project).unwrap().name, "renamed");
    }

    #[test]
    fn accessibility_milestones_are_forced_overrides() {
        let mut runtime = load_accessibility_runtime();
        let project = new_project(&mut runtime);

        // 默认自动层：iron-plate 可达（enabled 配方），steel-plate 可达
        // （tech-steel 由 tech-base 解锁），无来源的 magic-item 不可达。
        let result = runtime.project_accessibility(project).unwrap();
        assert!(result.is_item_accessible("iron-plate"));
        assert!(result.is_item_accessible("steel-plate"));
        assert!(!result.is_item_accessible("magic-item"));

        // 强制可达：magic-item 无任何来源，里程碑 unlocked=true → 强制可达，
        // 自动解析（无来源应不可达）被覆盖。
        dispatch_project(
            &mut runtime,
            project,
            ProjectAction::AddMilestone {
                node: Accessible::Item("magic-item".to_string()),
                unlocked: true,
            },
        );
        assert!(
            runtime
                .project_accessibility(project)
                .unwrap()
                .is_item_accessible("magic-item"),
            "里程碑 unlocked=true 应强制可达（覆盖自动解析）"
        );

        // 强制不可达：iron-plate 自动解析可达，但里程碑 unlocked=false 强制不可达，
        // 自动解析被覆盖，且阻断依赖它的对象（steel-plate）。
        dispatch_project(
            &mut runtime,
            project,
            ProjectAction::AddMilestone {
                node: Accessible::Item("iron-plate".to_string()),
                unlocked: false,
            },
        );
        let result = runtime.project_accessibility(project).unwrap();
        assert!(
            !result.is_item_accessible("iron-plate"),
            "强制不可达应覆盖自动可达"
        );
        assert!(
            !result.is_item_accessible("steel-plate"),
            "强制不可达应阻断依赖"
        );

        // 移除里程碑 → 恢复自动状态（iron-plate 重新可达）。
        dispatch_project(
            &mut runtime,
            project,
            ProjectAction::RemoveMilestone {
                node: Accessible::Item("iron-plate".to_string()),
            },
        );
        assert!(
            runtime
                .project_accessibility(project)
                .unwrap()
                .is_item_accessible("iron-plate")
        );

        // 科技里程碑 unlocked=false 剪枝科技子树。
        dispatch_project(
            &mut runtime,
            project,
            ProjectAction::AddMilestone {
                node: Accessible::Tech("tech-base".to_string()),
                unlocked: false,
            },
        );
        let result = runtime.project_accessibility(project).unwrap();
        assert!(!result.is_accessible(&Accessible::Tech("tech-steel".to_string())));
        assert!(
            !result.is_item_accessible("steel-plate"),
            "未解锁里程碑应阻断科技子树"
        );

        // 无视可达性：全可达。
        dispatch_project(
            &mut runtime,
            project,
            ProjectAction::SetAllAccessible { enabled: true },
        );
        let result = runtime.project_accessibility(project).unwrap();
        assert!(result.is_item_accessible("magic-item"));
        assert!(result.is_item_accessible("steel-plate"));
    }

    #[test]
    fn milestone_settings_persist_in_document() {
        let mut runtime = load_accessibility_runtime();
        let project = new_project(&mut runtime);
        dispatch_project(
            &mut runtime,
            project,
            ProjectAction::AddMilestone {
                node: Accessible::Item("magic-item".to_string()),
                unlocked: true,
            },
        );
        dispatch_project(
            &mut runtime,
            project,
            ProjectAction::AddMilestone {
                node: Accessible::Recipe("steel-plate".to_string()),
                unlocked: false,
            },
        );
        let settings = &runtime.state.project(project).unwrap().settings;
        assert_eq!(
            settings.milestones,
            vec![
                crate::document::Milestone {
                    node: Accessible::Item("magic-item".to_string()),
                    unlocked: true,
                },
                crate::document::Milestone {
                    node: Accessible::Recipe("steel-plate".to_string()),
                    unlocked: false,
                },
            ]
        );
        // 文档 roundtrip（serde 持久化）：Milestone 的 Accessible 外部标签格式。
        let encoded = serde_json::to_string(&runtime.state.document()).unwrap();
        let decoded: crate::document::AppDocument = serde_json::from_str(&encoded).unwrap();
        assert_eq!(&decoded, runtime.state.document());
    }

    /// 默认里程碑 = 科技瓶物品（实验室 LabComponent.inputs），unlocked=true；
    /// 锁定科技瓶物品里程碑 → 该物品剪枝。
    #[test]
    fn default_milestones_are_lab_science_packs() {
        let mut runtime = Runtime::new();
        let dump = json!({
            "item": {
                "automation-science-pack": { "type": "item", "name": "automation-science-pack" },
                "chemical-science-pack": { "type": "item", "name": "chemical-science-pack" },
                "secret-science-pack": { "type": "item", "name": "secret-science-pack" }
            },
            "fluid": {},
            "recipe": {
                "chemical-science-pack": {
                    "type": "recipe", "name": "chemical-science-pack",
                    "energy_required": 1, "ingredients": [],
                    "results": [{ "type": "item", "name": "chemical-science-pack", "amount": 1 }],
                    "categories": ["crafting"], "enabled": true
                }
            },
            "technology": {},
            "lab": {
                "lab": {
                    "type": "lab", "name": "lab",
                    "energy_usage": "60kW",
                    "energy_source": { "type": "electric", "drain": "0J" },
                    "researching_speed": 1,
                    "inputs": ["automation-science-pack", "chemical-science-pack"]
                },
                "hidden-lab": {
                    "type": "lab", "name": "hidden-lab",
                    "hidden": true,
                    "energy_usage": "60kW",
                    "energy_source": { "type": "electric", "drain": "0J" },
                    "researching_speed": 1,
                    "inputs": ["secret-science-pack"]
                }
            }
        });
        runtime.install_context(
            "test-context".to_string(),
            PrototypeStore::load(&dump).unwrap(),
        );
        runtime.set_active_context(Some("test-context".to_string()));
        let project = new_project(&mut runtime);

        assert!(runtime.set_default_milestones(project).unwrap().changed);
        let settings = &runtime.state.project(project).unwrap().settings;
        let nodes: Vec<Accessible> = settings
            .milestones
            .iter()
            .map(|milestone| milestone.node.clone())
            .collect();
        assert_eq!(
            nodes,
            vec![
                Accessible::Item("automation-science-pack".to_string()),
                Accessible::Item("chemical-science-pack".to_string()),
            ],
            "默认里程碑应为实验室输入的科技瓶物品"
        );
        assert!(
            !nodes.contains(&Accessible::Item("secret-science-pack".to_string())),
            "隐藏实验室（hidden）的输入不应进入默认里程碑"
        );
        assert!(settings.milestones.iter().all(|m| m.unlocked));

        // 锁定科技瓶里程碑 → 该物品剪枝（不可达）。
        dispatch_project(
            &mut runtime,
            project,
            ProjectAction::SetMilestoneUnlocked {
                node: Accessible::Item("automation-science-pack".to_string()),
                unlocked: false,
            },
        );
        let result = runtime.project_accessibility(project).unwrap();
        assert!(!result.is_item_accessible("automation-science-pack"));
        assert!(result.is_item_accessible("chemical-science-pack"));

        // 移除里程碑 → 列表恢复。
        dispatch_project(
            &mut runtime,
            project,
            ProjectAction::RemoveMilestone {
                node: Accessible::Item("automation-science-pack".to_string()),
            },
        );
        assert_eq!(
            runtime
                .state
                .project(project)
                .unwrap()
                .settings
                .milestones
                .len(),
            1
        );
    }

    /// 默认里程碑必须走完整 dispatch 管线：revision 递增 + 标记脏 + 落盘 +
    /// 重解项目内全部工厂（里程碑是可达性级别的设置）。
    ///
    /// 历史缺陷：该操作曾是 Tauri 命令直接调用 `RuntimeState::replace_milestones`，
    /// 只改内存、不递增 revision、不落盘、不重解——前端只能手写补偿逻辑
    /// （清可达性缓存 + 重取里程碑），求解结果仍是陈旧的。
    #[test]
    fn default_milestones_message_persists_and_recomputes() {
        let mut runtime = Runtime::new();
        let dump = json!({
            "item": {
                "automation-science-pack": { "type": "item", "name": "automation-science-pack" }
            },
            "fluid": {},
            "recipe": {},
            "technology": {},
            "lab": {
                "lab": {
                    "type": "lab", "name": "lab",
                    "energy_usage": "60kW",
                    "energy_source": { "type": "electric", "drain": "0J" },
                    "researching_speed": 1,
                    "inputs": ["automation-science-pack"]
                }
            }
        });
        runtime.install_context(
            "test-context".to_string(),
            PrototypeStore::load(&dump).unwrap(),
        );
        runtime.set_active_context(Some("test-context".to_string()));
        let project = new_project(&mut runtime);
        dispatch_project(
            &mut runtime,
            project,
            ProjectAction::AddFactory {
                name: "test factory".to_string(),
                template: crate::message::FactoryTemplate::Empty,
            },
        );
        let factory = runtime.state.project(project).unwrap().factories[0].id;
        let revision = runtime.state.revision;

        let result = runtime
            .dispatch(AppMessage::Project {
                project,
                action: ProjectAction::SetDefaultMilestones,
            })
            .unwrap();

        assert!(result.changed, "默认里程碑改变了文档");
        assert_eq!(result.revision, revision.wrapping_add(1), "revision 应递增");
        assert!(
            result.commands.contains(&RuntimeCommand::Persist {
                project,
                path: None
            }),
            "改变了文档必须落盘：{:?}",
            result.commands
        );
        assert!(
            result
                .commands
                .contains(&RuntimeCommand::Recompute { project, factory }),
            "可达性变化必须重解全部工厂：{:?}",
            result.commands
        );

        // 幂等：同样的默认集合再发一次 → 无变化、无副作用命令。
        let again = runtime
            .dispatch(AppMessage::Project {
                project,
                action: ProjectAction::SetDefaultMilestones,
            })
            .unwrap();
        assert!(!again.changed, "集合未变不应报 changed");
        assert!(again.commands.is_empty(), "{:?}", again.commands);

        // 没有原型仓库时给出明确错误（而不是 panic / 静默成功）。
        let mut bare = Runtime::new();
        let bare_project = new_project(&mut bare);
        assert!(matches!(
            bare.dispatch(AppMessage::Project {
                project: bare_project,
                action: ProjectAction::SetDefaultMilestones,
            }),
            Err(RuntimeError::DataNotLoaded)
        ));

        // 绕过 Runtime 直接喂 reducer 时应报错，而不是静默成功。
        assert!(matches!(
            bare.state.dispatch(AppMessage::Project {
                project: bare_project,
                action: ProjectAction::SetDefaultMilestones,
            }),
            Err(RuntimeError::InvalidOperation(_))
        ));
    }

    /// 「使用最佳插件」是**项目级**批量操作：每个插件类别取 tier 最高的插件
    /// （并列取名字最小者，保证确定性），按当前可达性过滤，整体替换
    /// `planning.enumerate_modules`，并走 finish（revision/落盘/重解全部工厂）。
    ///
    /// 品质语义：显式 quality 优先；`None` = 项目品质上限（未设置时 normal），
    /// 而不是某个工厂的主品质——旧签名把 factory/mechanic 塞进项目级设置里。
    #[test]
    fn use_best_modules_replaces_the_enumeration_at_project_quality() {
        let mut runtime = Runtime::new();
        let module = |name: &str, category: &str, tier: u32| {
            json!({
                "type": "module", "name": name, "category": category, "tier": tier
            })
        };
        // 插件在 dump 里位于顶层 `module` 段（COMPONENT_LIST 的键），加载后
        // 因带 ItemComponent 而归入 Item 组。
        let dump = json!({
            "module": {
                "speed-module-1": module("speed-module-1", "speed", 1),
                "speed-module-2": module("speed-module-2", "speed", 2),
                "speed-module-3-alpha": module("speed-module-3-alpha", "speed", 3),
                "speed-module-3-zeta": module("speed-module-3-zeta", "speed", 3),
                "prod-module-1": module("prod-module-1", "productivity", 1),
                "quality-module-1": module("quality-module-1", "quality", 1)
            },
            "item": {
                "iron-plate": { "type": "item", "name": "iron-plate" }
            },
            "fluid": {},
            "recipe": {},
            "technology": {}
        });
        runtime.install_context(
            "test-context".to_string(),
            PrototypeStore::load(&dump).unwrap(),
        );
        runtime.set_active_context(Some("test-context".to_string()));
        let project = new_project(&mut runtime);
        dispatch_project(
            &mut runtime,
            project,
            ProjectAction::AddFactory {
                name: "test factory".to_string(),
                template: crate::message::FactoryTemplate::Empty,
            },
        );
        let factory = runtime.state.project(project).unwrap().factories[0].id;
        // 可达性：用「强制可达」里程碑精确控制哪些插件算可达
        // （quality-module-1 故意不可达 → 不应进入枚举列表）。
        for name in [
            "speed-module-1",
            "speed-module-2",
            "speed-module-3-alpha",
            "speed-module-3-zeta",
            "prod-module-1",
        ] {
            dispatch_project(
                &mut runtime,
                project,
                ProjectAction::AddMilestone {
                    node: Accessible::Item(name.to_string()),
                    unlocked: true,
                },
            );
        }
        let revision = runtime.state.revision;
        // 品质由调用方给出——GUI 传的就是当前工厂的主品质。
        let project_quality = |runtime: &Runtime| {
            runtime
                .state
                .project(project)
                .unwrap()
                .settings
                .major_quality
                .clone()
        };
        let use_best = |quality: String| AppMessage::Project {
            project,
            action: ProjectAction::Planning(PlanningAction::UseBestModules { quality }),
        };

        let result = runtime
            .dispatch(use_best(project_quality(&runtime)))
            .unwrap();

        let enumerated = |runtime: &Runtime| {
            runtime
                .state
                .project(project)
                .unwrap()
                .planning
                .enumerate_modules
                .iter()
                .map(|module| (module.id.clone(), module.quality.clone()))
                .collect::<Vec<_>>()
        };
        assert_eq!(
            enumerated(&runtime),
            vec![
                ("prod-module-1".to_string(), "normal".to_string()),
                ("speed-module-3-alpha".to_string(), "normal".to_string()),
            ],
            "每类别取最高 tier、并列取名字最小者、不可达插件被过滤；品质默认 normal"
        );
        assert!(result.changed);
        assert_eq!(result.revision, revision.wrapping_add(1));
        assert!(
            result.commands.contains(&RuntimeCommand::Persist {
                project,
                path: None
            }),
            "改了文档必须落盘：{:?}",
            result.commands
        );
        assert!(
            result
                .commands
                .contains(&RuntimeCommand::Recompute { project, factory }),
            "枚举列表变化必须重解：{:?}",
            result.commands
        );

        // 幂等：同一仓库 + 同一品质 → 集合不变 → 无变化、无副作用命令。
        let again = runtime
            .dispatch(use_best(project_quality(&runtime)))
            .unwrap();
        assert!(!again.changed, "集合未变不应报 changed");
        assert!(again.commands.is_empty(), "{:?}", again.commands);

        // 换工厂主品质（GUI 的品质来源）→ 枚举列表按新品质重写。
        runtime
            .dispatch(AppMessage::Project {
                project,
                action: crate::message::ProjectAction::SetMajorQuality {
                    quality: "rare".to_string(),
                },
            })
            .unwrap();
        assert_eq!(project_quality(&runtime), "rare");
        runtime
            .dispatch(use_best(project_quality(&runtime)))
            .unwrap();
        assert!(
            enumerated(&runtime)
                .iter()
                .all(|(_, quality)| quality == "rare"),
            "应使用调用方给出的品质：{:?}",
            enumerated(&runtime)
        );

        // **不做品质推断**：项目品质上限只在别处使用，不得影响本操作
        // （品质解锁 ≠ 可大规模量产，所以不能拿「上限」当默认）。
        dispatch_project(
            &mut runtime,
            project,
            ProjectAction::SetQualityLimit {
                quality: Some("epic".to_string()),
            },
        );
        runtime
            .dispatch(use_best(project_quality(&runtime)))
            .unwrap();
        assert!(
            enumerated(&runtime)
                .iter()
                .all(|(_, quality)| quality == "rare"),
            "改项目品质上限不应改变本操作的结果：{:?}",
            enumerated(&runtime)
        );

        // 调用方给出的品质就是最终品质（不做任何钳制/提升）。
        runtime.dispatch(use_best("legendary".to_string())).unwrap();
        assert!(
            enumerated(&runtime)
                .iter()
                .all(|(_, quality)| quality == "legendary"),
            "{:?}",
            enumerated(&runtime)
        );

        // 没有原型仓库时报错而不是静默成功。
        let mut bare = Runtime::new();
        let bare_project = new_project(&mut bare);
        assert!(matches!(
            bare.dispatch(AppMessage::Project {
                project: bare_project,
                action: ProjectAction::Planning(PlanningAction::UseBestModules {
                    quality: "normal".to_string(),
                }),
            }),
            Err(RuntimeError::DataNotLoaded)
        ));
        // 绕过 Runtime 直接喂 reducer 时报错（reducer 拿不到 store）。
        assert!(matches!(
            bare.state.dispatch(AppMessage::Project {
                project: bare_project,
                action: ProjectAction::Planning(PlanningAction::UseBestModules {
                    quality: "normal".to_string(),
                }),
            }),
            Err(RuntimeError::InvalidOperation(_))
        ));
    }

    /// 品质必须真实存在于当前上下文：调用方给什么就校验什么，运行时既不默认
    /// 也不提升——「解锁某品质」不等于「能大规模量产该品质的插件」。
    #[test]
    fn use_best_modules_rejects_unknown_quality() {
        let mut runtime = Runtime::new();
        let dump = json!({
            "quality": {
                "normal": { "level": 0, "color": [0, 0, 0, 1], "order": "a", "next": "rare" },
                "rare": { "level": 1, "color": [0, 0, 1, 1], "order": "b" }
            },
            "module": {
                "speed-module-1": {
                    "type": "module", "name": "speed-module-1",
                    "category": "speed", "tier": 1
                }
            },
            "item": {},
            "fluid": {},
            "recipe": {},
            "technology": {}
        });
        runtime.install_context(
            "test-context".to_string(),
            PrototypeStore::load(&dump).unwrap(),
        );
        runtime.set_active_context(Some("test-context".to_string()));
        let project = new_project(&mut runtime);
        dispatch_project(
            &mut runtime,
            project,
            ProjectAction::AddMilestone {
                node: Accessible::Item("speed-module-1".to_string()),
                unlocked: true,
            },
        );

        let use_best = |quality: &str| AppMessage::Project {
            project,
            action: ProjectAction::Planning(PlanningAction::UseBestModules {
                quality: quality.to_string(),
            }),
        };
        let enumerated = |runtime: &Runtime| {
            runtime
                .state
                .project(project)
                .unwrap()
                .planning
                .enumerate_modules
                .clone()
        };

        // 上下文里不存在的品质 → 校验拒绝，文档不变。
        assert!(matches!(
            runtime.dispatch(use_best("legendary")),
            Err(RuntimeError::InvalidValue(_))
        ));
        assert!(enumerated(&runtime).is_empty());

        // 存在的品质 → 接受，并原样写入（不钳制到上限、不向上升级）。
        runtime.dispatch(use_best("rare")).unwrap();
        assert_eq!(
            enumerated(&runtime)
                .iter()
                .map(|module| module.quality.clone())
                .collect::<Vec<_>>(),
            vec!["rare".to_string()]
        );

        // 项目品质上限与本操作无关：即使上限更高也不改变结果。
        dispatch_project(
            &mut runtime,
            project,
            ProjectAction::SetQualityLimit {
                quality: Some("rare".to_string()),
            },
        );
        runtime.dispatch(use_best("normal")).unwrap();
        assert_eq!(
            enumerated(&runtime)
                .iter()
                .map(|module| module.quality.clone())
                .collect::<Vec<_>>(),
            vec!["normal".to_string()],
            "调用方给的品质就是最终品质（上限只约束文档里出现的品质）"
        );
    }

    #[test]
    fn recipe_target_dispatch_and_solve_form_one_closed_loop() {
        let mut runtime = load_runtime();
        runtime
            .dispatch(AppMessage::Application(
                crate::message::ApplicationAction::NewProject {
                    name: "test project".to_string(),
                },
            ))
            .unwrap();
        let project_id = runtime.state.document().projects[0].id;
        runtime
            .dispatch(AppMessage::Project {
                project: project_id,
                action: crate::message::ProjectAction::AddFactory {
                    name: "test factory".to_string(),
                    template: crate::message::FactoryTemplate::Empty,
                },
            })
            .unwrap();
        let factory_id = runtime.state.project(project_id).unwrap().factories[0].id;
        runtime
            .dispatch(AppMessage::Factory {
                project: project_id,
                factory: factory_id,
                action: FactoryAction::MechanicList(MechanicListAction::Add {
                    kind: MechanicKind::Recipe,
                }),
            })
            .unwrap();
        let mechanic_id = runtime
            .state
            .factory(project_id, factory_id)
            .unwrap()
            .mechanics[0]
            .id;
        runtime
            .dispatch(AppMessage::Factory {
                project: project_id,
                factory: factory_id,
                action: FactoryAction::Mechanic {
                    mechanic: mechanic_id,
                    action: MechanicAction::Recipe(RecipeMechanicAction::SetRecipe {
                        recipe: IdWithQuality::new("iron-gear-wheel", "normal"),
                    }),
                },
            })
            .unwrap();
        runtime
            .dispatch(AppMessage::Factory {
                project: project_id,
                factory: factory_id,
                action: FactoryAction::Mechanic {
                    mechanic: mechanic_id,
                    action: MechanicAction::Recipe(RecipeMechanicAction::SetMachine {
                        machine: IdWithQuality::new("assembling-machine-1", "normal"),
                    }),
                },
            })
            .unwrap();
        runtime
            .dispatch(AppMessage::Factory {
                project: project_id,
                factory: factory_id,
                action: FactoryAction::Flow(FlowAction::AddToTarget {
                    flow: DualVar::Item(IdWithQuality::new("iron-gear-wheel", "normal")),
                    amount: 1.0,
                }),
            })
            .unwrap();

        let result = runtime.solve_factory(project_id, factory_id).unwrap();
        let SolveStatus::Solved {
            flows, mechanics, ..
        } = result.status
        else {
            panic!("expected the one-recipe factory to solve");
        };
        assert!(
            mechanics
                .iter()
                .any(|item| item.mechanic == mechanic_id && item.amount > 0.0)
        );
        assert!(flows.iter().any(|item| item.amount > 0.0));

        let update = runtime
            .dispatch(AppMessage::Factory {
                project: project_id,
                factory: factory_id,
                action: FactoryAction::Solve(SolveAction::Recompute),
            })
            .unwrap();
        assert!(update.commands.contains(&RuntimeCommand::Recompute {
            project: project_id,
            factory: factory_id,
        }));
    }

    #[test]
    fn run_command_processes_recompute_and_auto_plan() {
        // 模拟 MCP/无 UI 流程：发 AppMessage 得到 RuntimeCommand，再用 run_command
        // 统一执行（不经过任何框架层）。
        let mut runtime = load_runtime();
        let project = new_project(&mut runtime);
        runtime
            .dispatch(AppMessage::Project {
                project,
                action: ProjectAction::AddFactory {
                    name: "f".to_string(),
                    template: crate::message::FactoryTemplate::Empty,
                },
            })
            .unwrap();
        let factory = runtime.state.project(project).unwrap().factories[0].id;
        runtime
            .dispatch(AppMessage::Factory {
                project,
                factory,
                action: FactoryAction::MechanicList(MechanicListAction::Add {
                    kind: crate::document::MechanicKind::Recipe,
                }),
            })
            .unwrap();
        let mechanic = runtime.state.factory(project, factory).unwrap().mechanics[0].id;
        runtime
            .dispatch(AppMessage::Factory {
                project,
                factory,
                action: FactoryAction::Mechanic {
                    mechanic,
                    action: MechanicAction::Recipe(RecipeMechanicAction::SetRecipe {
                        recipe: metatorio_core::IdWithQuality::new("iron-gear-wheel", "normal"),
                    }),
                },
            })
            .unwrap();
        runtime
            .dispatch(AppMessage::Factory {
                project,
                factory,
                action: FactoryAction::Mechanic {
                    mechanic,
                    action: MechanicAction::Recipe(RecipeMechanicAction::SetMachine {
                        machine: metatorio_core::IdWithQuality::new(
                            "assembling-machine-1",
                            "normal",
                        ),
                    }),
                },
            })
            .unwrap();
        runtime
            .dispatch(AppMessage::Factory {
                project,
                factory,
                action: FactoryAction::Flow(FlowAction::AddToTarget {
                    flow: DualVar::Item(metatorio_core::IdWithQuality::new(
                        "iron-gear-wheel",
                        "normal",
                    )),
                    amount: 1.0,
                }),
            })
            .unwrap();

        // dispatch(solve:recompute) 产生 RuntimeCommand::Recompute → run_command。
        let update = runtime
            .dispatch(AppMessage::Factory {
                project,
                factory,
                action: FactoryAction::Solve(SolveAction::Recompute),
            })
            .unwrap();
        let cmd = update
            .commands
            .iter()
            .find_map(|c| match c {
                RuntimeCommand::Recompute { .. } => Some(c.clone()),
                _ => None,
            })
            .expect("应有 Recompute 命令");
        let effect = runtime.run_command(&cmd).unwrap();
        assert!(
            matches!(effect, CommandEffect::Solve(_)),
            "recompute 应产出 Solve 效果"
        );
    }

    /// 自动规划**总是**按严格供给求解——即使工厂的 `strict_source` 是 false。
    ///
    /// 这正是当初的困惑来源：同一个工厂，普通重解（按工厂设置、允许「凭空借入」）
    /// 能给出一个可解但依赖未声明供给的计划，而自动规划会拒绝它。两者用不同语义
    /// 就会给出两套结果，人/agent 无从判断哪个算数。所以自动规划必须始终严格，
    /// 并且回写时把工厂标记过来（见下一个测试）。
    #[test]
    fn auto_plan_always_solves_strict_even_when_the_factory_is_not_strict() {
        let mut runtime = load_runtime();
        let project = new_project(&mut runtime);
        // 此测试只验证供给语义，显式解锁合成仓库中没有制造来源的机器。
        dispatch_project(
            &mut runtime,
            project,
            ProjectAction::AddMilestone {
                node: Accessible::Entity("assembling-machine-1".to_string()),
                unlocked: true,
            },
        );
        dispatch_project(
            &mut runtime,
            project,
            ProjectAction::AddFactory {
                name: "f".to_string(),
                template: crate::message::FactoryTemplate::Empty,
            },
        );
        let factory = runtime.state.project(project).unwrap().factories[0].id;
        // 工厂里放一条现有机制，这样普通重解有东西可解（自动规划不看现有机制，
        // 它按枚举偏好从仓库重新生成候选）。
        runtime
            .dispatch(AppMessage::Factory {
                project,
                factory,
                action: FactoryAction::MechanicList(MechanicListAction::Add {
                    kind: MechanicKind::Recipe,
                }),
            })
            .unwrap();
        let mechanic = runtime.state.factory(project, factory).unwrap().mechanics[0].id;
        for action in [
            MechanicAction::Recipe(RecipeMechanicAction::SetRecipe {
                recipe: IdWithQuality::new("iron-gear-wheel", "normal"),
            }),
            MechanicAction::Recipe(RecipeMechanicAction::SetMachine {
                machine: IdWithQuality::new("assembling-machine-1", "normal"),
            }),
        ] {
            runtime
                .dispatch(AppMessage::Factory {
                    project,
                    factory,
                    action: FactoryAction::Mechanic { mechanic, action },
                })
                .unwrap();
        }
        // 目标需要 iron-plate，而仓库里没有任何 iron-plate 的来源。
        runtime
            .dispatch(AppMessage::Factory {
                project,
                factory,
                action: FactoryAction::Flow(FlowAction::AddToTarget {
                    flow: DualVar::Item(IdWithQuality::new("iron-gear-wheel", "normal")),
                    amount: 1.0,
                }),
            })
            .unwrap();
        assert!(
            !runtime
                .state
                .factory(project, factory)
                .unwrap()
                .strict_source
        );

        // 非严格重解：可以凭空借入 iron-plate，所以能解。
        let borrowed = runtime.solve_factory(project, factory).unwrap();
        assert!(
            matches!(borrowed.status, SolveStatus::Solved { .. }),
            "非严格重解会借入缺失原料：{:?}",
            borrowed.status
        );

        // 自动规划：严格供给 → iron-plate 无供给，必须报错而不是给一个借入的计划。
        let update = runtime
            .dispatch(AppMessage::Factory {
                project,
                factory,
                action: FactoryAction::Solve(SolveAction::AutoPlan),
            })
            .unwrap();
        let command = update
            .commands
            .iter()
            .find(|command| matches!(command, RuntimeCommand::AutoPlan { .. }))
            .cloned()
            .expect("应有 AutoPlan 命令");
        let error = runtime
            .run_command(&command)
            .expect_err("严格供给下缺失原料应让自动规划失败");
        let diagnostic = crate::Diagnostic::from(error.clone());
        assert_eq!(diagnostic.code, "auto-plan-not-solved");
        assert!(
            diagnostic
                .no_provider
                .contains(&DualVar::Item(IdWithQuality::new("iron-plate", "normal")))
        );
        assert!(!diagnostic.message.contains("Item("));
        let value = serde_json::to_value(&diagnostic).unwrap();
        assert!(
            value["no_provider"]
                .as_array()
                .unwrap()
                .iter()
                .any(|flow| flow["Item"]["id"] == "iron-plate")
        );
        assert!(
            error.to_string().contains("无供给"),
            "错误应指出缺失的供给：{error}"
        );
    }

    /// 走完整消息链路（`dispatch(solve:auto-plan)` → `RuntimeCommand::AutoPlan` →
    /// `run_command`）验证自动规划回写会把工厂标记为**严格供给**：规划本身按严格
    /// 供给算，文档必须落在同一模式，否则之后任何一次普通重解又会给出另一套结果。
    #[test]
    fn auto_plan_command_forces_strict_source_end_to_end() {
        let mut runtime = load_runtime();
        let project = new_project(&mut runtime);
        dispatch_project(
            &mut runtime,
            project,
            ProjectAction::AddMilestone {
                node: Accessible::Entity("assembling-machine-1".to_string()),
                unlocked: true,
            },
        );
        dispatch_project(
            &mut runtime,
            project,
            ProjectAction::AddFactory {
                name: "f".to_string(),
                template: crate::message::FactoryTemplate::Empty,
            },
        );
        let factory = runtime.state.project(project).unwrap().factories[0].id;
        // 严格供给下 iron-plate 没有产出配方，必须显式声明为外部输入，
        // 否则 LP 会把该配方剪掉、规划无解（这本身就是严格供给的语义）。
        // 电同理：合成仓库里没有发电机制。
        for flow in [
            DualVar::Item(IdWithQuality::new("iron-plate", "normal")),
            DualVar::Electricity,
        ] {
            runtime
                .dispatch(AppMessage::Factory {
                    project,
                    factory,
                    action: FactoryAction::Flow(FlowAction::AddToExternalInput {
                        flow,
                        penalty: 1.0,
                    }),
                })
                .unwrap();
        }
        runtime
            .dispatch(AppMessage::Factory {
                project,
                factory,
                action: FactoryAction::Flow(FlowAction::AddToTarget {
                    flow: DualVar::Item(IdWithQuality::new("iron-gear-wheel", "normal")),
                    amount: 1.0,
                }),
            })
            .unwrap();
        assert!(
            !runtime
                .state
                .factory(project, factory)
                .unwrap()
                .strict_source,
            "前置：工厂默认不是严格供给"
        );

        let update = runtime
            .dispatch(AppMessage::Factory {
                project,
                factory,
                action: FactoryAction::Solve(SolveAction::AutoPlan),
            })
            .unwrap();
        let command = update
            .commands
            .iter()
            .find(|command| matches!(command, RuntimeCommand::AutoPlan { .. }))
            .cloned()
            .expect("应有 AutoPlan 命令");
        let effect = runtime
            .run_command(&command)
            .unwrap_or_else(|error| panic!("auto-plan 应成功：{error}"));
        assert!(
            matches!(effect, CommandEffect::Solve(_)),
            "auto-plan 应产出 Solve 效果"
        );
        assert!(
            runtime
                .state
                .factory(project, factory)
                .unwrap()
                .strict_source,
            "自动规划回写必须把工厂标记为严格供给"
        );
        assert!(
            !runtime
                .state
                .factory(project, factory)
                .unwrap()
                .mechanics
                .is_empty(),
            "自动规划应回写被选中的机制"
        );
    }

    #[test]
    fn auto_plan_progress_covers_full_model_and_writeback_verification() {
        let mut runtime = load_runtime();
        let project = new_project(&mut runtime);
        dispatch_project(
            &mut runtime,
            project,
            ProjectAction::AddMilestone {
                node: Accessible::Entity("assembling-machine-1".into()),
                unlocked: true,
            },
        );
        dispatch_project(
            &mut runtime,
            project,
            ProjectAction::AddFactory {
                name: "progress".into(),
                template: crate::message::FactoryTemplate::Empty,
            },
        );
        let factory = runtime.state.project(project).unwrap().factories[0].id;
        for flow in [
            DualVar::Item(IdWithQuality::new("iron-plate", "normal")),
            DualVar::Electricity,
        ] {
            runtime
                .dispatch(AppMessage::Factory {
                    project,
                    factory,
                    action: FactoryAction::Flow(FlowAction::AddToExternalInput {
                        flow,
                        penalty: 1.0,
                    }),
                })
                .unwrap();
        }
        runtime
            .dispatch(AppMessage::Factory {
                project,
                factory,
                action: FactoryAction::Flow(FlowAction::AddToTarget {
                    flow: DualVar::Item(IdWithQuality::new("iron-gear-wheel", "normal")),
                    amount: 1.0,
                }),
            })
            .unwrap();
        let snapshot = runtime.solve_snapshot_inputs(project, factory).unwrap();
        let accessibility = snapshot.resolve_accessibility();
        let mut updates = Vec::new();
        let (mechanics, report) =
            plan_auto_plan_with_progress(&snapshot, &accessibility, |update| updates.push(update))
                .unwrap();
        assert!(!mechanics.is_empty());
        assert_eq!(
            updates.iter().map(|u| u.stage).collect::<Vec<_>>(),
            vec![
                AutoPlanStage::Enumerating,
                AutoPlanStage::Building,
                AutoPlanStage::Solving,
            ]
        );
        assert_eq!(updates[0].variables, None);
        assert_eq!(updates[2].variables, Some(report.variables_before));
        assert!(updates[2].constraints.unwrap() > 0);
    }

    #[test]
    fn cancelled_snapshot_and_auto_plan_remain_unfinished() {
        let mut runtime = load_runtime();
        let project = new_project(&mut runtime);
        runtime
            .dispatch(AppMessage::Project {
                project,
                action: ProjectAction::AddFactory {
                    name: "f".into(),
                    template: crate::message::FactoryTemplate::Empty,
                },
            })
            .unwrap();
        let factory = runtime.state.project(project).unwrap().factories[0].id;
        let snapshot = runtime.solve_snapshot_inputs(project, factory).unwrap();
        let access = snapshot.resolve_accessibility();
        let token = metatorio_solver::control::CancellationToken::default();
        token.cancel();
        token.scope(|| {
            assert!(matches!(
                solve_snapshot(&snapshot),
                Err(RuntimeError::InvalidOperation("求解已取消，计算未完成"))
            ));
            assert!(matches!(
                plan_auto_plan_with_progress(&snapshot, &access, |_| panic!(
                    "cancelled planning must not start"
                )),
                Err(RuntimeError::InvalidOperation("求解已取消，计算未完成"))
            ));
        });
        assert!(
            solve_snapshot(&snapshot).is_ok(),
            "cancellation must not leak into the next solve"
        );
    }

    /// 求解快照必须与 runtime 解耦：取了快照之后文档怎么改，快照算出来的
    /// 都是当时的结果。这是「锁外求解 + revision 戳」的前提。
    #[test]
    fn solve_snapshot_is_decoupled_from_later_document_edits() {
        let mut runtime = load_runtime();
        let project = new_project(&mut runtime);
        runtime
            .dispatch(AppMessage::Project {
                project,
                action: ProjectAction::AddFactory {
                    name: "f".to_string(),
                    template: crate::message::FactoryTemplate::Empty,
                },
            })
            .unwrap();
        let factory = runtime.state.project(project).unwrap().factories[0].id;
        runtime
            .dispatch(AppMessage::Factory {
                project,
                factory,
                action: FactoryAction::MechanicList(MechanicListAction::Add {
                    kind: MechanicKind::Recipe,
                }),
            })
            .unwrap();
        let mechanic = runtime.state.factory(project, factory).unwrap().mechanics[0].id;
        for action in [
            MechanicAction::Recipe(RecipeMechanicAction::SetRecipe {
                recipe: IdWithQuality::new("iron-gear-wheel", "normal"),
            }),
            MechanicAction::Recipe(RecipeMechanicAction::SetMachine {
                machine: IdWithQuality::new("assembling-machine-1", "normal"),
            }),
        ] {
            runtime
                .dispatch(AppMessage::Factory {
                    project,
                    factory,
                    action: FactoryAction::Mechanic { mechanic, action },
                })
                .unwrap();
        }
        runtime
            .dispatch(AppMessage::Factory {
                project,
                factory,
                action: FactoryAction::Flow(FlowAction::AddToTarget {
                    flow: DualVar::Item(IdWithQuality::new("iron-gear-wheel", "normal")),
                    amount: 1.0,
                }),
            })
            .unwrap();

        // 冷缓存：快照不带可达性，需要现算。
        let snapshot = runtime.solve_snapshot_inputs(project, factory).unwrap();
        assert!(!snapshot.has_cached_accessibility());
        let before = solve_snapshot(&snapshot).unwrap();
        assert!(
            matches!(before.status, SolveStatus::Solved { .. }),
            "非严格供给下应可解：{:?}",
            before.status
        );

        // 文档变更：目标量放大 42 倍。旧快照不应受影响。
        let target = runtime.state.factory(project, factory).unwrap().targets[0].id;
        runtime
            .dispatch(AppMessage::Factory {
                project,
                factory,
                action: FactoryAction::Target(crate::message::TargetAction::SetAmount {
                    target,
                    amount: 42.0,
                }),
            })
            .unwrap();
        let after = runtime.solve_factory(project, factory).unwrap();
        assert_ne!(after, before, "改目标量后求解结果应变化");
        assert_eq!(
            solve_snapshot(&snapshot).unwrap(),
            before,
            "快照必须与后续文档改动解耦"
        );
        assert!(snapshot.revision < runtime.state.revision);

        // 同一版本下，快照路径与 solve_factory 结果一致；可达性已回填缓存。
        let snapshot = runtime.solve_snapshot_inputs(project, factory).unwrap();
        assert!(
            snapshot.has_cached_accessibility(),
            "solve_factory 应回填可达性缓存"
        );
        assert_eq!(
            solve_snapshot(&snapshot).unwrap().revision,
            snapshot.revision
        );
        assert_eq!(snapshot.revision, runtime.state.revision);
        assert_eq!(solve_snapshot(&snapshot).unwrap(), after);

        let cached = || {
            snapshot
                .edit_sessions
                .prepared
                .lock()
                .unwrap()
                .clone()
                .unwrap()
        };
        let initial = cached();
        let mut duplicate = snapshot.clone();
        duplicate
            .factory_doc
            .targets
            .push(snapshot.factory_doc.targets[0].clone());
        duplicate.factory_doc.targets[0].amount = 0.0;
        assert_eq!(solve_snapshot(&duplicate).unwrap(), after);
        let merged = cached();
        assert!(!Arc::ptr_eq(&initial, &merged));
        duplicate.factory_doc.targets[0].amount = 2.0;
        duplicate.factory_doc.targets[1].amount -= 2.0;
        assert_eq!(solve_snapshot(&duplicate).unwrap(), after);
        assert!(Arc::ptr_eq(&merged, &cached()));
        duplicate.factory_doc.mechanics[0].enabled = false;
        assert!(matches!(
            solve_snapshot(&duplicate).unwrap().status,
            SolveStatus::NotSolved { .. }
        ));
        assert_eq!(solve_snapshot(&snapshot).unwrap(), after);
    }

    /// 落盘必须是「临时文件 + 改名」，且能覆盖已存在的文件（Windows 上
    /// rename 不能覆盖，需先删目标）。
    #[test]
    fn write_document_file_roundtrips_and_overwrites() {
        let dir = std::env::temp_dir().join(format!(
            "metatorio-save-test-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("project.json");

        let mut runtime = load_runtime();
        let project = new_project(&mut runtime);
        let document = runtime.document_for_save(project).unwrap();
        write_document_file(&document, &path).unwrap();

        // 覆盖写：改个名再写，文件内容应更新，且不留下临时文件。
        runtime
            .dispatch(AppMessage::Project {
                project,
                action: ProjectAction::SetName {
                    name: "renamed".to_string(),
                },
            })
            .unwrap();
        let document = runtime.document_for_save(project).unwrap();
        write_document_file(&document, &path).unwrap();

        let raw = std::fs::read_to_string(&path).unwrap();
        let read: AppDocument = serde_json::from_str(&raw).unwrap();
        assert_eq!(read.projects[0].name, "renamed");
        assert!(!dir.join("project.json.tmp").exists(), "临时文件应被改名走");

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 回写前的冲突检查必须**只盯目标工厂**：并行规划时别的工厂/项目的无关
    /// 改动不应把自动规划的回写拒掉。
    #[test]
    fn document_matches_is_scoped_to_the_planned_factory() {
        let mut runtime = load_runtime();
        let project = new_project(&mut runtime);
        let add_factory = |runtime: &mut Runtime, name: &str| {
            runtime
                .dispatch(AppMessage::Project {
                    project,
                    action: ProjectAction::AddFactory {
                        name: name.to_string(),
                        template: crate::message::FactoryTemplate::Empty,
                    },
                })
                .unwrap();
            runtime
                .state
                .project(project)
                .unwrap()
                .factories
                .last()
                .unwrap()
                .id
        };
        let planned = add_factory(&mut runtime, "planned");
        let other = add_factory(&mut runtime, "other");

        let snapshot = runtime.solve_snapshot_inputs(project, planned).unwrap();
        assert!(runtime.document_matches(&snapshot), "刚取快照时应匹配");

        // 另一个工厂改名：不影响目标工厂 → 仍然匹配（修复点）。
        runtime
            .dispatch(AppMessage::Factory {
                project,
                factory: other,
                action: FactoryAction::SetName {
                    name: "renamed".to_string(),
                },
            })
            .unwrap();
        assert!(
            runtime.document_matches(&snapshot),
            "别的工厂改动不应误报冲突：{:?}",
            snapshot.revision
        );

        // 项目规划偏好变化：参与自动规划枚举 → 不匹配。
        runtime
            .dispatch(AppMessage::Project {
                project,
                action: ProjectAction::Planning(
                    crate::message::PlanningAction::SetAlternativeCount { count: 9 },
                ),
            })
            .unwrap();
        assert!(
            !runtime.document_matches(&snapshot),
            "规划偏好变化应使快照失效"
        );

        // 目标工厂自身变化 → 不匹配。
        let snapshot = runtime.solve_snapshot_inputs(project, planned).unwrap();
        runtime
            .dispatch(AppMessage::Factory {
                project,
                factory: planned,
                action: FactoryAction::MechanicList(MechanicListAction::Add {
                    kind: MechanicKind::Recipe,
                }),
            })
            .unwrap();
        assert!(
            !runtime.document_matches(&snapshot),
            "目标工厂变化应使快照失效"
        );
    }

    /// 求解结果必须自带可比量 `rate` 与虚拟变量标记，agent 不必自己猜
    /// `amount/scale` 语义、也不会把 `u64::MAX` 当成悬空机制 id。
    #[test]
    fn solve_solution_exposes_rate_and_virtual_marker() {
        let mut runtime = load_runtime();
        let project = new_project(&mut runtime);
        runtime
            .dispatch(AppMessage::Project {
                project,
                action: ProjectAction::AddFactory {
                    name: "f".to_string(),
                    template: crate::message::FactoryTemplate::Empty,
                },
            })
            .unwrap();
        let factory = runtime.state.project(project).unwrap().factories[0].id;
        runtime
            .dispatch(AppMessage::Factory {
                project,
                factory,
                action: FactoryAction::MechanicList(MechanicListAction::Add {
                    kind: MechanicKind::Recipe,
                }),
            })
            .unwrap();
        let mechanic = runtime.state.factory(project, factory).unwrap().mechanics[0].id;
        for action in [
            MechanicAction::Recipe(RecipeMechanicAction::SetRecipe {
                recipe: IdWithQuality::new("iron-gear-wheel", "normal"),
            }),
            MechanicAction::Recipe(RecipeMechanicAction::SetMachine {
                machine: IdWithQuality::new("assembling-machine-1", "normal"),
            }),
        ] {
            runtime
                .dispatch(AppMessage::Factory {
                    project,
                    factory,
                    action: FactoryAction::Mechanic { mechanic, action },
                })
                .unwrap();
        }
        runtime
            .dispatch(AppMessage::Factory {
                project,
                factory,
                action: FactoryAction::Flow(FlowAction::AddToTarget {
                    flow: DualVar::Item(IdWithQuality::new("iron-gear-wheel", "normal")),
                    amount: 1.0,
                }),
            })
            .unwrap();

        let result = runtime.solve_factory(project, factory).unwrap();
        let SolveStatus::Solved {
            mechanics, flows, ..
        } = &result.status
        else {
            panic!("应可解：{:?}", result.status);
        };
        assert!(!mechanics.is_empty());
        for solution in mechanics {
            assert!(
                (solution.rate - solution.amount / solution.scale.max(1e-12)).abs() < 1e-12,
                "rate 应等于 amount/scale：{solution:?}"
            );
            assert_eq!(solution.is_virtual, solution.mechanic.0 == u64::MAX);
            assert!(
                serde_json::to_value(solution)
                    .unwrap()
                    .get("variant")
                    .is_none()
            );
        }
        assert!(
            mechanics.iter().any(|solution| !solution.is_virtual),
            "应有真实机制变量"
        );
        for balance in flows {
            assert!(
                (balance.rate - balance.amount / balance.scale.max(1e-12)).abs() < 1e-12,
                "flow rate 应等于 amount/scale：{balance:?}"
            );
        }
    }

    #[test]
    fn project_pinned_context_wins_over_active_context() {
        let mut runtime = load_runtime();
        // A second, distinct context becomes active.
        let other = json!({ "item": {} });
        runtime.install_context("other".to_string(), PrototypeStore::load(&other).unwrap());
        runtime.set_active_context(Some("other".to_string()));

        runtime
            .dispatch(AppMessage::Application(
                crate::message::ApplicationAction::NewProject {
                    name: "pinned".to_string(),
                },
            ))
            .unwrap();
        let project_id = runtime.state.document().projects[0].id;

        // Unpinned project resolves to the active context.
        assert!(runtime.context_store(project_id).is_ok());

        // Pinning the project to "test-context" overrides the active context.
        runtime
            .dispatch(AppMessage::Project {
                project: project_id,
                action: crate::message::ProjectAction::SetContext {
                    context: Some("test-context".to_string()),
                },
            })
            .unwrap();
        assert_eq!(
            runtime
                .state
                .project(project_id)
                .unwrap()
                .context_id
                .as_deref(),
            Some("test-context")
        );
        assert!(runtime.context_store(project_id).is_ok());

        // A pinned context that is not loaded → ContextNotFound.
        runtime
            .dispatch(AppMessage::Project {
                project: project_id,
                action: crate::message::ProjectAction::SetContext {
                    context: Some("nope".to_string()),
                },
            })
            .unwrap();
        assert_eq!(
            runtime.context_store(project_id).unwrap_err(),
            RuntimeError::ContextNotFound("nope".to_string())
        );
    }

    #[test]
    fn project_productivity_auto_and_user() {
        let mut runtime = load_productivity_runtime();
        let project = new_project(&mut runtime);
        // 全可达，让两个无限产能科技都可达（等级 1）。
        dispatch_project(
            &mut runtime,
            project,
            ProjectAction::SetAllAccessible { enabled: true },
        );

        let view = runtime.project_productivity(project).unwrap();
        assert!(
            (view.auto_mining - 0.1).abs() < 1e-9,
            "自动采矿应为 0.1，实际 {}",
            view.auto_mining
        );
        assert!((view.mining - 0.1).abs() < 1e-9, "最终采矿应为 0.1");
        let steel = view
            .recipes
            .iter()
            .find(|r| r.recipe == "steel-plate")
            .unwrap();
        assert!((steel.value - 0.1).abs() < 1e-9, "steel-plate 自动应 0.1");
        assert_eq!(steel.source, "auto");

        // 2.b：用户把 mining-prod 研究到 50 级 → 最终采矿 = 0.1×50 = 5.0。
        dispatch_project(
            &mut runtime,
            project,
            ProjectAction::SetInfiniteTechLevel {
                level: InfiniteTechLevel {
                    tech: "mining-prod".to_string(),
                    level: 50,
                },
            },
        );
        let view = runtime.project_productivity(project).unwrap();
        // 自动采矿基准（无用户等级）仍是 0.1；最终采矿被 2.b 覆盖为 5.0。
        assert!((view.auto_mining - 0.1).abs() < 1e-9, "自动采矿基准应不变");
        assert!(
            (view.mining - 5.0).abs() < 1e-9,
            "最终采矿应 5.0，实际 {}",
            view.mining
        );

        // 2.a：用户把 steel-plate 的产能固定为 0.5 → source=user，替换自动 0.1。
        dispatch_project(
            &mut runtime,
            project,
            ProjectAction::SetRecipeProductivity {
                productivity: RecipeProductivity {
                    recipe: "steel-plate".to_string(),
                    productivity: 0.5,
                },
            },
        );
        let view = runtime.project_productivity(project).unwrap();
        let steel = view
            .recipes
            .iter()
            .find(|r| r.recipe == "steel-plate")
            .unwrap();
        assert!((steel.value - 0.5).abs() < 1e-9, "2.a 用户值应替换自动");
        assert_eq!(steel.source, "user");

        // 2.c：忽略产能 → 自动采矿 0；但用户 2.b 等级仍生效（采矿 5.0）。
        dispatch_project(
            &mut runtime,
            project,
            ProjectAction::SetIgnoreProductivity { ignore: true },
        );
        let view = runtime.project_productivity(project).unwrap();
        assert!((view.auto_mining - 0.0).abs() < 1e-9, "忽略时自动采矿应 0");
        assert!((view.mining - 5.0).abs() < 1e-9, "忽略时用户 2.b 仍生效");
        assert!(view.ignore);
    }

    /// 燃料兼容：燃料物品供给键（ItemFuelSupply，可多类别）与 burner 需求键
    /// （ItemFuel）只要有重叠即可用。回归：KR/SE 里燃料使用者 fuel_categories
    /// 为多类别，煤炭只有 chemical，此前二者 ItemFuel 身份不相等 → 自动规划
    /// 选不中燃煤发电。
    #[test]
    fn conversion_ids_are_independent_and_not_limited_to_u16() {
        let store = PrototypeStore::load(&serde_json::json!({})).unwrap();
        let narrow = DualVar::Fluid {
            name: "water".into(),
            temperature: [15, 15],
        };
        let broad = DualVar::Fluid {
            name: "water".into(),
            temperature: [15, 500],
        };
        let real_id = ExpandedVarId::Mechanic(MechanicId(u64::MAX));
        let old_conversion = ExpandedVarId::Conversion(65_536);
        let real_flow: Flow = [(narrow, 1.0)].into_iter().collect();
        let mut flows = [
            (real_id, (real_flow.clone(), 2.0)),
            (old_conversion, (Flow::default(), 0.0)),
        ]
        .into_iter()
        .collect();
        let target = [(broad, 1.0)].into_iter().collect();
        add_conversion_flows(&mut flows, &store, &target, &Flow::default());
        assert_eq!(flows.len(), 3);
        assert_eq!(flows[&real_id], (real_flow, 2.0));
        assert!(flows[&old_conversion].0.is_empty());
        assert!(flows.contains_key(&ExpandedVarId::Conversion(65_537)));
    }

    #[test]
    fn fuel_category_overlap_conversion_allows_multi_category_fuel() {
        let store = PrototypeStore::load(&serde_json::json!({})).expect("空 dump 应可加载");
        let narrow = vec!["chemical".to_string()];
        let wide = vec![
            "chemical".to_string(),
            "kr-vehicle-fuel".to_string(),
            "processed-chemical".to_string(),
        ];
        let mut flows = AIndexMap::default();
        let supply_var = ExpandedVarId::Mechanic(MechanicId(1));
        let boiler_var = ExpandedVarId::Mechanic(MechanicId(2));
        let mut supply_flow = Flow::default();
        supply_flow.insert(
            DualVar::ItemFuelSupply {
                category: narrow.clone(),
                has_burnt_result: false,
            },
            100.0,
        );
        flows.insert(supply_var, (supply_flow, 1.0));
        let mut boiler_flow = Flow::default();
        boiler_flow.insert(
            DualVar::ItemFuel {
                category: wide.clone(),
                has_burnt_result: false,
            },
            -100.0,
        );
        flows.insert(boiler_var, (boiler_flow, 1.0));
        add_conversion_flows(&mut flows, &store, &Flow::default(), &Flow::default());
        let has_conversion = flows.values().any(|(flow, _)| {
            flow.get(&DualVar::ItemFuelSupply {
                category: narrow.clone(),
                has_burnt_result: false,
            })
            .copied()
            .unwrap_or(0.0)
                < 0.0
                && flow
                    .get(&DualVar::ItemFuel {
                        category: wide.clone(),
                        has_burnt_result: false,
                    })
                    .copied()
                    .unwrap_or(0.0)
                    > 0.0
        });
        assert!(
            has_conversion,
            "单类别 chemical 供给应能供给 chemical + kr-vehicle-fuel + processed-chemical 的锅炉"
        );
    }

    /// 多类别燃料（ItemFuelSupply 携带完整集合）与只接受其中一个类别的机器
    /// 重叠即可兼容；与两个类别都不重叠的机器不兼容（重叠不可传递，供给与
    /// 需求分列两种 DualVar 以避免经中间键桥接）。
    #[test]
    fn fuel_category_overlap_does_not_bridge_unrelated_categories() {
        let store = PrototypeStore::load(&serde_json::json!({})).expect("空 dump 应可加载");
        let ab = vec!["a".to_string(), "b".to_string()];
        let a = vec!["a".to_string()];
        let b = vec!["b".to_string()];
        let supply = DualVar::ItemFuelSupply {
            category: ab.clone(),
            has_burnt_result: false,
        };
        let demand = |category: &Vec<String>| DualVar::ItemFuel {
            category: category.clone(),
            has_burnt_result: false,
        };
        let mut flows = AIndexMap::default();
        let mut supply_flow = Flow::default();
        supply_flow.insert(supply.clone(), 100.0);
        flows.insert(ExpandedVarId::Mechanic(MechanicId(1)), (supply_flow, 1.0));
        for (index, category) in [a.clone(), b.clone()].into_iter().enumerate() {
            let mut flow = Flow::default();
            flow.insert(demand(&category), -100.0);
            flows.insert(
                ExpandedVarId::Mechanic(MechanicId(index as u64 + 2)),
                (flow, 1.0),
            );
        }
        add_conversion_flows(&mut flows, &store, &Flow::default(), &Flow::default());
        let has_edge = |to: &Vec<String>| {
            flows.values().any(|(flow, _)| {
                flow.get(&supply).copied().unwrap_or(0.0) < 0.0
                    && flow.get(&demand(to)).copied().unwrap_or(0.0) > 0.0
            })
        };
        assert!(has_edge(&a), "a+b 燃料应能供给只接受 a 的机器（重叠）");
        assert!(has_edge(&b), "a+b 燃料应能供给只接受 b 的机器（重叠）");
        let c = vec!["c".to_string()];
        assert!(!has_edge(&c), "a+b 燃料不应供给只接受 c 的机器（无重叠）");
    }

    /// 带燃尽产物的燃料只能供给带燃尽产物物品栏的机器；无燃尽产物的燃料
    /// 可供给任何机器。
    #[test]
    fn fuel_burnt_result_limits_compatibility() {
        let store = PrototypeStore::load(&serde_json::json!({})).expect("空 dump 应可加载");
        let category = vec!["chemical".to_string()];
        let supply = |burnt: bool| DualVar::ItemFuelSupply {
            category: category.clone(),
            has_burnt_result: burnt,
        };
        let demand = |burnt: bool| DualVar::ItemFuel {
            category: category.clone(),
            has_burnt_result: burnt,
        };
        let mut flows = AIndexMap::default();
        let mut supply_flow = Flow::default();
        supply_flow.insert(supply(true), 100.0);
        supply_flow.insert(supply(false), 100.0);
        flows.insert(ExpandedVarId::Mechanic(MechanicId(1)), (supply_flow, 1.0));
        for (index, burnt) in [false, true].into_iter().enumerate() {
            let mut flow = Flow::default();
            flow.insert(demand(burnt), -100.0);
            flows.insert(
                ExpandedVarId::Mechanic(MechanicId(index as u64 + 2)),
                (flow, 1.0),
            );
        }
        add_conversion_flows(&mut flows, &store, &Flow::default(), &Flow::default());
        let has_edge = |from_burnt: bool, to_burnt: bool| {
            flows.values().any(|(flow, _)| {
                flow.get(&supply(from_burnt)).copied().unwrap_or(0.0) < 0.0
                    && flow.get(&demand(to_burnt)).copied().unwrap_or(0.0) > 0.0
            })
        };
        assert!(has_edge(false, false), "无燃尽产物燃料可供给无燃尽槽机器");
        assert!(has_edge(false, true), "无燃尽产物燃料可供给带燃尽槽机器");
        assert!(has_edge(true, true), "带燃尽产物燃料可供给带燃尽槽机器");
        assert!(
            !has_edge(true, false),
            "带燃尽产物燃料不应供给无燃尽产物物品栏的机器"
        );
    }

    /// **热力学第二定律护栏**：定点温度互转只允许降温，不允许升温。
    ///
    /// `FluidHeat` 是**无温度的标量**，模型无法表达「热源必须比目标更热」。
    /// 一旦允许「消耗热量把低温流体升到任意高温」，温度梯度就变成可以自持周转的
    /// 东西——汽轮机在高温端取功、排气冷却放出的热再拿去重新升温，等于从单一温度
    /// 热源净提取功，卡诺上限被绕过。想要某个温度，必须由原型声明的产出点提供
    /// （锅炉 `target_temperature` / 配方产物温度 / 流体默认温度）。
    #[test]
    fn temperature_conversion_only_cools_never_heats() {
        let store = PrototypeStore::load(&serde_json::json!({})).expect("空 dump 应可加载");
        let cold = DualVar::Fluid {
            name: "steam".to_string(),
            temperature: [165, 165],
        };
        let hot = DualVar::Fluid {
            name: "steam".to_string(),
            temperature: [415, 415],
        };
        let mut flows = AIndexMap::default();
        let mut flow = Flow::default();
        flow.insert(cold.clone(), 100.0);
        flow.insert(hot.clone(), 100.0);
        flows.insert(ExpandedVarId::Mechanic(MechanicId(1)), (flow, 1.0));
        add_conversion_flows(&mut flows, &store, &Flow::default(), &Flow::default());

        let edge = |from: &DualVar, to: &DualVar| {
            flows.values().any(|(flow, _)| {
                flow.get(from).copied().unwrap_or(0.0) < 0.0
                    && flow.get(to).copied().unwrap_or(0.0) > 0.0
            })
        };
        assert!(edge(&hot, &cold), "降温（415 → 165）应保留");
        assert!(
            !edge(&cold, &hot),
            "升温（165 → 415）必须不存在：那等于没有火用代价的自由升温"
        );
    }

    /// 目标可以把流体温度声明成**区间**（默认就是 [default_temperature,
    /// max_temperature]）：区间内任何定点产出都能满足它。
    ///
    /// 这是 GUI「目标可编辑流体温度范围」依赖的语义——目标写成一个点意味着
    /// 「只有恰好这个温度才行」，而没人产出那个温度时整条链直接不可解。
    #[test]
    fn narrow_producer_satisfies_a_wide_fluid_target_range() {
        let store = PrototypeStore::load(&serde_json::json!({})).expect("空 dump 应可加载");
        let produced = DualVar::Fluid {
            name: "steam".to_string(),
            temperature: [415, 415],
        };
        let target = DualVar::Fluid {
            name: "steam".to_string(),
            temperature: [15, 5000],
        };
        let mut flows = AIndexMap::default();
        let mut flow = Flow::default();
        flow.insert(produced.clone(), 100.0);
        flows.insert(ExpandedVarId::Mechanic(MechanicId(1)), (flow, 1.0));
        // 目标区间要作为 ~target~ 传进去——转换图只认「求解中实际出现的流键」，
        // 目标自己就是其中之一（~seen~ 从 target + sources + flows 收集）。
        let mut target_flow = Flow::default();
        target_flow.insert(target.clone(), -1.0);
        add_conversion_flows(&mut flows, &store, &target_flow, &Flow::default());
        let satisfies = flows.values().any(|(flow, _)| {
            flow.get(&produced).copied().unwrap_or(0.0) < 0.0
                && flow.get(&target).copied().unwrap_or(0.0) > 0.0
        });
        assert!(
            satisfies,
            "415°C 的产出必须能满足 [15, 5000] 的区间目标（窄 ⊆ 宽 的子类型规则）"
        );
    }

    /// 人体工学：新建工厂默认星球为 nauvis（避免"无星球"导致环境/隐式资源缺失）。
    #[test]
    fn new_factory_defaults_to_nauvis_planet() {
        let mut runtime = load_runtime();
        let project = new_project(&mut runtime);
        runtime
            .dispatch(AppMessage::Project {
                project,
                action: ProjectAction::AddFactory {
                    name: "test factory".to_string(),
                    template: crate::message::FactoryTemplate::Empty,
                },
            })
            .unwrap();
        let factory_id = runtime.state.project(project).unwrap().factories[0].id;
        let settings = &runtime.state.factory(project, factory_id).unwrap().settings;
        assert_eq!(settings.planet.as_deref(), Some("nauvis"));
    }

    /// 可达性缓存失效守卫：只有可能改变可达性的消息才清空 accessibilities。
    #[test]
    fn message_accessibility_guard_targets_only_relevant_actions() {
        use crate::message::ApplicationAction;
        let project = ProjectId(1);
        let proj = |action| AppMessage::Project { project, action };
        // 相关 → true
        assert!(message_affects_accessibility(&proj(
            ProjectAction::SetAllAccessible { enabled: true }
        )));
        assert!(message_affects_accessibility(&proj(
            ProjectAction::AddMilestone {
                node: Accessible::Item("x".to_string()),
                unlocked: true,
            }
        )));
        assert!(message_affects_accessibility(&proj(
            ProjectAction::SetMilestoneUnlocked {
                node: Accessible::Item("x".to_string()),
                unlocked: false,
            }
        )));
        assert!(message_affects_accessibility(&proj(
            ProjectAction::RemoveMilestone {
                node: Accessible::Item("x".to_string()),
            }
        )));
        assert!(message_affects_accessibility(&proj(
            ProjectAction::SetContext {
                context: Some("c".to_string()),
            }
        )));
        assert!(message_affects_accessibility(&AppMessage::Application(
            ApplicationAction::LoadCachedContext
        )));
        // 无关 → false
        assert!(!message_affects_accessibility(&proj(
            ProjectAction::SetMiningProductivity { productivity: 1.0 }
        )));
        assert!(!message_affects_accessibility(&proj(
            ProjectAction::SetRecipeProductivity {
                productivity: RecipeProductivity {
                    recipe: "iron-plate".to_string(),
                    productivity: 0.1,
                },
            }
        )));
        assert!(!message_affects_accessibility(&AppMessage::Application(
            ApplicationAction::InstallUpdate
        )));
    }

    /// 临时基准：py(Pyanodon) 上下文下各命令的 Rust 侧耗时（诊断用）。
    /// 机器上没有该 dump 时跳过；本地运行看各 eprintln 的毫秒。
    #[test]
    #[ignore = "需要本机 py dump（C:\\Users\\mirac\\...）"]
    fn py_context_command_timings() {
        let path = "C:\\Users\\mirac\\AppData\\Roaming\\com.mirac.metatorio-app\\contexts\\c3544821b3232cf9\\data-raw-dump.json";
        if !std::path::Path::new(path).exists() {
            eprintln!("[skip] 无 py dump（{path}），跳过");
            return;
        }
        let raw = std::fs::read(path).expect("读 dump");
        let dump: serde_json::Value = serde_json::from_slice(&raw).expect("解析 dump");
        let store = PrototypeStore::load(&dump).expect("dump 加载失败");
        let mut runtime = Runtime::new();
        runtime.install_context("py".to_string(), store);
        runtime.set_active_context(Some("py".to_string()));
        let project = new_project(&mut runtime);
        runtime
            .dispatch(AppMessage::Project {
                project,
                action: ProjectAction::AddFactory {
                    name: "f".to_string(),
                    template: crate::message::FactoryTemplate::Empty,
                },
            })
            .unwrap();
        let factory = runtime.state.project(project).unwrap().factories[0].id;
        runtime
            .dispatch(AppMessage::Factory {
                project,
                factory,
                action: crate::message::FactoryAction::Context(
                    crate::message::FactoryContextAction::SetPlanet {
                        planet: Some("nauvis".to_string()),
                    },
                ),
            })
            .unwrap();

        let now = std::time::Instant::now;
        let t = now();
        runtime.set_default_milestones(project).unwrap();
        eprintln!(
            "[py] set_default_milestones: {} ms",
            t.elapsed().as_millis()
        );
        let t = now();
        runtime.project_accessibility(project).unwrap();
        eprintln!("[py] project_accessibility: {} ms", t.elapsed().as_millis());
        let t = now();
        runtime.ordered_project_milestones(project).unwrap();
        eprintln!(
            "[py] ordered_project_milestones: {} ms",
            t.elapsed().as_millis()
        );
        let t = now();
        runtime.project_productivity(project).unwrap();
        eprintln!("[py] project_productivity: {} ms", t.elapsed().as_millis());
        let t = now();
        runtime.solve_factory(project, factory).unwrap();
        eprintln!("[py] solve_factory(空工厂): {} ms", t.elapsed().as_millis());
        let t = now();
        let _ = crate::planet::planet_autoplaced_flows(
            runtime.context_store(project).unwrap(),
            "nauvis",
        );
        eprintln!(
            "[py] planet_autoplaced_flows(nauvis): {} ms",
            t.elapsed().as_millis()
        );
        let t = now();
        let _graph = metatorio_core::build_graph(runtime.context_store(project).unwrap());
        eprintln!("[py] build_graph: {} ms", t.elapsed().as_millis());
        let nodes: Vec<Accessible> = runtime
            .state
            .project(project)
            .unwrap()
            .settings
            .milestones
            .iter()
            .map(|m| m.node.clone())
            .collect();
        let t = now();
        let _ = metatorio_core::milestone_order(runtime.context_store(project).unwrap(), &nodes);
        eprintln!(
            "[py] milestone_order ({} 个里程碑): {} ms",
            nodes.len(),
            t.elapsed().as_millis()
        );
    }

    /// 诊断:py 上下文下"默认设置"(新项目、未点"设置默认里程碑"、空里程碑,
    /// 即什么都不强制可达)时,研究中心输入物品(广义科技包)的可达性。
    ///
    /// 目的:找出哪些科技包不可达、以及默认设置下不可达的原因——为
    /// "py 下大量物品/配方不可达"定位根因(是不是科技包链路本身断了)。
    #[test]
    #[ignore = "需要本机 py dump（C:\\Users\\mirac\\...）"]
    fn py_science_pack_reachability() {
        let path = "C:\\Users\\mirac\\AppData\\Roaming\\com.mirac.metatorio-app\\contexts\\c3544821b3232cf9\\data-raw-dump.json";
        if !std::path::Path::new(path).exists() {
            eprintln!("[skip] 无 py dump（{path}），跳过");
            return;
        }
        let raw = std::fs::read(path).expect("读 dump");
        let dump: serde_json::Value = serde_json::from_slice(&raw).expect("解析 dump");
        let store = PrototypeStore::load(&dump).expect("dump 加载失败");
        use metatorio_data::store::PrototypeGroup;
        use metatorio_data::{RecipeComponent, TechnologyComponent};

        let mut runtime = Runtime::new();
        runtime.install_context("py".to_string(), store.clone());
        runtime.set_active_context(Some("py".to_string()));
        let project = new_project(&mut runtime);
        // 默认设置:空里程碑(未设置默认里程碑) → forced 空集。
        let access = runtime.project_accessibility(project).unwrap();

        // 研究中心输入物品 = 实验室 LabComponent.inputs(广义科技包)。
        let mut packs: Vec<String> = store
            .group(PrototypeGroup::Entity)
            .filter_map(|record| {
                record
                    .component::<LabComponent>()
                    .map(|lab| lab.inputs.clone())
            })
            .flatten()
            .collect();
        packs.sort();
        packs.dedup();

        // 物品全集(Item 组 ∪ 配方原料/产物),统计可达比例。
        let mut all_items: Vec<String> = store
            .group(PrototypeGroup::Item)
            .map(|record| record.name.clone())
            .collect();
        for record in store.group(PrototypeGroup::Recipe) {
            let Some(recipe) = record.component::<RecipeComponent>() else {
                continue;
            };
            for ingredient in &recipe.ingredients {
                if let metatorio_data::types::Ingredient::Item(item) = ingredient {
                    all_items.push(item.name.clone());
                }
            }
            for result in &recipe.results {
                if let metatorio_data::types::Product::Item(product) = result {
                    all_items.push(product.name.clone());
                }
            }
        }
        all_items.sort();
        all_items.dedup();
        let reachable_items = all_items
            .iter()
            .filter(|name| access.is_item_accessible(name))
            .count();
        eprintln!(
            "\n[py] 物品: 总 {} , 默认可达 {} ({:.1}%)",
            all_items.len(),
            reachable_items,
            100.0 * reachable_items as f64 / all_items.len().max(1) as f64
        );

        // 科技/配方总量回顾。
        let tech_count = store.group(PrototypeGroup::Technology).count();
        let recipe_count = store.group(PrototypeGroup::Recipe).count();
        let tech_reachable = store
            .group(PrototypeGroup::Technology)
            .filter(|r| {
                r.name.len() > 0
                    && access.is_accessible(&metatorio_core::Accessible::Tech(r.name.clone()))
            })
            .count();
        let recipe_reachable = store
            .group(PrototypeGroup::Recipe)
            .filter(|r| access.is_accessible(&metatorio_core::Accessible::Recipe(r.name.clone())))
            .count();
        eprintln!(
            "[py] 科技: 总 {tech_count} , 默认可达 {tech_reachable};配方: 总 {recipe_count} , 默认可达 {recipe_reachable}"
        );

        // 建 物品→产出配方 反查表(等价 GraphData.recipes_by_product)。
        use std::collections::HashMap;
        let mut recipes_by_product: HashMap<String, Vec<String>> = HashMap::new();
        for record in store.group(PrototypeGroup::Recipe) {
            let Some(recipe) = record.component::<RecipeComponent>() else {
                continue;
            };
            for result in &recipe.results {
                match result {
                    metatorio_data::types::Product::Item(product) => {
                        recipes_by_product
                            .entry(product.name.clone())
                            .or_default()
                            .push(record.name.clone());
                    }
                    metatorio_data::types::Product::Fluid(product) => {
                        recipes_by_product
                            .entry(product.name.clone())
                            .or_default()
                            .push(record.name.clone());
                    }
                }
            }
        }
        // 建 配方→解锁科技 表(等价 GraphData.techs_by_unlock)。
        let mut unlock_by_recipe: HashMap<String, Vec<String>> = HashMap::new();
        for record in store.group(PrototypeGroup::Technology) {
            let Some(tech) = record.component::<TechnologyComponent>() else {
                continue;
            };
            for effect in &tech.effects {
                if let metatorio_data::types::Modifier::UnlockRecipe(unlock) = effect {
                    unlock_by_recipe
                        .entry(unlock.recipe.clone())
                        .or_default()
                        .push(record.name.clone());
                }
            }
        }

        eprintln!("\n[py] 科技包(实验室输入物品)共 {} 个:", packs.len());
        let mut unreachable_packs: Vec<&String> = Vec::new();
        for pack in &packs {
            if access.is_item_accessible(pack) {
                eprintln!("  [可达] {pack}");
                continue;
            }
            unreachable_packs.push(pack);
            let producers = recipes_by_product.get(pack).cloned().unwrap_or_default();
            eprintln!("  [不可达] {pack}");
            if producers.is_empty() {
                eprintln!("      · 无产出配方(仅能经矿藏/变质/发射/星球获得或纯运行时机制)");
                continue;
            }
            for recipe_name in &producers {
                let Some(recipe) = store
                    .get(PrototypeGroup::Recipe, recipe_name)
                    .and_then(|r| r.component::<RecipeComponent>())
                else {
                    continue;
                };
                let enabled = recipe.enabled;
                let r_reachable =
                    access.is_accessible(&metatorio_core::Accessible::Recipe(recipe_name.clone()));
                let unlock_techs = unlock_by_recipe
                    .get(recipe_name)
                    .cloned()
                    .unwrap_or_default();
                let mut blocked: Vec<String> = Vec::new();
                for ingredient in &recipe.ingredients {
                    match ingredient {
                        metatorio_data::types::Ingredient::Item(item)
                            if !access.is_item_accessible(&item.name) =>
                        {
                            blocked.push(format!("物品:{}", item.name));
                        }
                        metatorio_data::types::Ingredient::Fluid(fluid)
                            if !access.is_accessible(&metatorio_core::Accessible::Fluid(
                                fluid.name.clone(),
                            )) =>
                        {
                            blocked.push(format!("流体:{}", fluid.name));
                        }
                        _ => {}
                    }
                }
                eprintln!(
                    "      · 配方 {recipe_name}: enabled={enabled} reachable={r_reachable} unlock_techs={unlock_techs:?} 缺原料={blocked:?}"
                );
            }
        }
        eprintln!(
            "\n[py] 不可达科技包共 {} 个:\n  {}",
            unreachable_packs.len(),
            unreachable_packs
                .iter()
                .map(|s| s.as_str())
                .collect::<Vec<_>>()
                .join("\n  ")
        );
    }

    /// 诊断:沿"可达配方 → 第一个不可达原料"递归下钻,定位科技包不可达的
    /// 根因链(哪一环先断、以及为什么——无配方/配方不可达/原料不可达)。
    #[test]
    #[ignore = "需要本机 py dump（C:\\Users\\mirac\\...）"]
    fn py_trace_science_pack_ingredients() {
        let path = "C:\\Users\\mirac\\AppData\\Roaming\\com.mirac.metatorio-app\\contexts\\c3544821b3232cf9\\data-raw-dump.json";
        if !std::path::Path::new(path).exists() {
            eprintln!("[skip] 无 py dump（{path}），跳过");
            return;
        }
        let raw = std::fs::read(path).expect("读 dump");
        let dump: serde_json::Value = serde_json::from_slice(&raw).expect("解析 dump");
        let store = PrototypeStore::load(&dump).expect("dump 加载失败");
        use metatorio_data::store::PrototypeGroup;
        use metatorio_data::{BoilerComponent, RecipeComponent, TechnologyComponent};

        let mut runtime = Runtime::new();
        runtime.install_context("py".to_string(), store.clone());
        runtime.set_active_context(Some("py".to_string()));
        let project = new_project(&mut runtime);
        let access = runtime.project_accessibility(project).unwrap();

        use std::collections::HashMap;
        let mut recipes_by_product: HashMap<String, Vec<String>> = HashMap::new();
        for record in store.group(PrototypeGroup::Recipe) {
            let Some(recipe) = record.component::<RecipeComponent>() else {
                continue;
            };
            for result in &recipe.results {
                match result {
                    metatorio_data::types::Product::Item(product) => recipes_by_product
                        .entry(product.name.clone())
                        .or_default()
                        .push(record.name.clone()),
                    metatorio_data::types::Product::Fluid(product) => recipes_by_product
                        .entry(product.name.clone())
                        .or_default()
                        .push(record.name.clone()),
                }
            }
        }
        let mut unlock_by_recipe: HashMap<String, Vec<String>> = HashMap::new();
        for record in store.group(PrototypeGroup::Technology) {
            let Some(tech) = record.component::<TechnologyComponent>() else {
                continue;
            };
            for effect in &tech.effects {
                if let metatorio_data::types::Modifier::UnlockRecipe(unlock) = effect {
                    unlock_by_recipe
                        .entry(unlock.recipe.clone())
                        .or_default()
                        .push(record.name.clone());
                }
            }
        }

        // 递归链条:选一个"可用配方"(enable 或解锁科技可达),沿其第一个
        // 不可达原料下钻,直到无配方 / 配方不可达 / 深度耗尽。
        fn chain(
            access: &metatorio_core::Accessibility,
            store: &PrototypeStore,
            recipes_by_product: &HashMap<String, Vec<String>>,
            unlock_by_recipe: &HashMap<String, Vec<String>>,
            name: &str,
            depth: usize,
            seen: &mut Vec<String>,
        ) -> String {
            if access.is_item_accessible(name) {
                return "可达".to_string();
            }
            if depth > 5 {
                return format!("…(深度 {depth}, {name})");
            }
            if seen.contains(&name.to_string()) {
                return format!("→ 循环({name})");
            }
            seen.push(name.to_string());
            let producers = recipes_by_product.get(name).cloned().unwrap_or_default();
            if producers.is_empty() {
                return format!("({name}: 无产出配方/无矿藏变质发射起源)");
            }
            // 选可用配方:优先 enabled,其次解锁科技可达。
            let mut chosen: Option<String> = None;
            for recipe_name in &producers {
                let Some(recipe) = store
                    .get(PrototypeGroup::Recipe, recipe_name)
                    .and_then(|r| r.component::<RecipeComponent>())
                else {
                    continue;
                };
                if recipe.enabled {
                    chosen = Some(recipe_name.clone());
                    break;
                }
                if access.is_accessible(&metatorio_core::Accessible::Recipe(recipe_name.clone())) {
                    chosen = Some(recipe_name.clone());
                }
            }
            let Some(recipe_name) = chosen else {
                let reasons: Vec<String> = producers
                    .iter()
                    .map(|recipe_name| {
                        let unlock = unlock_by_recipe
                            .get(recipe_name)
                            .cloned()
                            .unwrap_or_default();
                        format!("{recipe_name}(enabled=false, 解锁科技={unlock:?})")
                    })
                    .collect();
                return format!("({name}: 所有产出配方均不可达 → {})", reasons.join("; "));
            };
            let recipe = store
                .get(PrototypeGroup::Recipe, &recipe_name)
                .and_then(|r| r.component::<RecipeComponent>())
                .expect("选中的配方应存在");
            let mut blocked: Vec<String> = Vec::new();
            for ingredient in &recipe.ingredients {
                match ingredient {
                    metatorio_data::types::Ingredient::Item(item) => {
                        if !access.is_item_accessible(&item.name) {
                            blocked.push(item.name.clone());
                        }
                    }
                    metatorio_data::types::Ingredient::Fluid(fluid) => {
                        if !access
                            .is_accessible(&metatorio_core::Accessible::Fluid(fluid.name.clone()))
                        {
                            blocked.push(format!("流体:{}", fluid.name));
                        }
                    }
                }
            }
            if blocked.is_empty() {
                return format!("({name} ← {recipe_name}: 配方可用但不可达?)");
            }
            // 从第一个不可达原料下钻。
            let next = blocked.remove(0);
            let reason = chain(
                access,
                store,
                recipes_by_product,
                unlock_by_recipe,
                &next,
                depth + 1,
                seen,
            );
            format!("{name} ← {recipe_name} 缺原料 → {reason}")
        }

        for target in [
            "py-science-pack-1",
            "logistic-science-pack",
            "chemical-science-pack",
        ] {
            let mut seen = Vec::new();
            let c = chain(
                &access,
                &store,
                &recipes_by_product,
                &unlock_by_recipe,
                target,
                0,
                &mut seen,
            );
            eprintln!("\n[chain] {target}:\n  {c}");
        }

        // 单独看 fawogae-substrate / flask:是否连"可用配方"都没有。
        for probe in [
            "fawogae-substrate",
            "flask",
            "alien-sample01",
            "solidified-sarcorus",
            "advanced-circuit",
            "optical-fiber",
            "workers-food-03",
            "nv-center",
            "pi-josephson-junction",
        ] {
            let mut seen = Vec::new();
            let c = chain(
                &access,
                &store,
                &recipes_by_product,
                &unlock_by_recipe,
                probe,
                0,
                &mut seen,
            );
            eprintln!("[probe] {probe}:\n  {c}");
        }

        // 流体侧:steam / water 到底怎么来的?有没有产出配方、是否星球自动资源。
        let nauvis_flows = crate::planet::planet_autoplaced_flows(&store, "nauvis");
        let flu = |name: &str| {
            let producers = recipes_by_product.get(name).cloned().unwrap_or_default();
            let mut info = Vec::new();
            for recipe_name in &producers {
                let Some(recipe) = store
                    .get(PrototypeGroup::Recipe, recipe_name)
                    .and_then(|r| r.component::<RecipeComponent>())
                else {
                    continue;
                };
                let unlock = unlock_by_recipe
                    .get(recipe_name)
                    .cloned()
                    .unwrap_or_default();
                info.push(format!(
                    "{recipe_name}(enabled={}, reachable={}, 解锁={unlock:?})",
                    recipe.enabled,
                    access.is_accessible(&metatorio_core::Accessible::Recipe(recipe_name.clone()))
                ));
            }
            let in_nauvis_any = nauvis_flows.iter().any(|(flow, _)| matches!(flow, metatorio_core::DualVar::Fluid { name: n, .. } if n == name));
            let node_reachable =
                access.is_accessible(&metatorio_core::Accessible::Fluid(name.to_string()));
            eprintln!(
                "[fluid] {name}: 可达(node)={node_reachable}, 产出配方={info:?}, nauvis自动流={in_nauvis_any}"
            );
        };
        flu("steam");
        flu("water");
        flu("pure-water");
        flu("hot-water");

        // 锅炉机制:steam 由锅炉加热水而来,不是普通配方。看锅炉实体本身
        // 及其 place_result 物品在默认设置下是否可达(可达则锅炉应能产 steam)。
        eprintln!("\n[py] 锅炉实体:");
        let mut boiler_count = 0usize;
        let mut boiler_reachable = 0usize;
        for record in store.group(PrototypeGroup::Entity) {
            let Some(boiler) = record.component::<BoilerComponent>() else {
                continue;
            };
            boiler_count += 1;
            let out_filter = boiler
                .output_fluid_box
                .filter
                .as_deref()
                .or(boiler.fluid_box.filter.as_deref())
                .unwrap_or("");
            // 该实体能否产出 steam。
            let makes_steam = out_filter.contains("steam");
            // 实体可达性:实体节点(通过 place_result/placeable_by)。
            let entity_reachable =
                access.is_accessible(&metatorio_core::Accessible::Entity(record.name.clone()));
            if makes_steam {
                eprintln!(
                    "  · {} (→ {out_filter}) 实体可达={entity_reachable}",
                    record.name
                );
            }
            if entity_reachable {
                boiler_reachable += 1;
            }
        }
        eprintln!("[py] 锅炉实体: 总 {boiler_count}, 默认可达(实体节点) {boiler_reachable}");
    }

    // ── 「传说虫卵」自动规划复现 ─────────────────────────────────────

    /// 装载「传说虫卵」工程（`tests/data/legendary-biter-egg.json`）+ 该工程 pin
    /// 的上下文的真实 dump。
    ///
    /// 优先用本机 app-data 缓存里**该 context id 的那份 dump**（内容哈希与工程
    /// 一致，最忠实复现）；没有时回退到仓库内 `assets/data-raw-dump.json`——但
    /// 两者原型集合若有差异，可能**复现不出**同一问题。
    fn legendary_biter_egg_runtime() -> Option<(Runtime, ProjectId, FactoryId)> {
        let doc: crate::document::AppDocument =
            serde_json::from_str(include_str!("../tests/data/legendary-biter-egg.json"))
                .expect("工程文档解析失败");
        let project = doc.projects[0].id;
        let factory = doc.projects[0].factories[0].id;
        let context_id = doc.projects[0]
            .context_id
            .clone()
            .expect("工程应绑定上下文");

        let user_dump = format!(
            "C:\\Users\\mirac\\AppData\\Roaming\\com.mirac.metatorio-app\\contexts\\{context_id}\\data-raw-dump.json"
        );
        let dump_path = if std::path::Path::new(&user_dump).exists() {
            user_dump
        } else {
            concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/../../assets/data-raw-dump.json"
            )
            .to_string()
        };
        if !std::path::Path::new(&dump_path).exists() {
            eprintln!("[skip] 无 dump（{dump_path}），跳过");
            return None;
        }
        eprintln!("[dump] {dump_path}");
        let raw = std::fs::read(&dump_path).expect("读 dump");
        let dump: serde_json::Value = serde_json::from_slice(&raw).expect("解析 dump");
        let store = PrototypeStore::load(&dump).expect("dump 加载失败");

        let mut runtime = Runtime::from_document(doc).unwrap();
        runtime.install_context(context_id, store);
        Some((runtime, project, factory))
    }

    /// 复现「传说虫卵」：同一份文档，**固定机制能解**，但**自动规划得不到可解
    /// 结果**。
    ///
    /// 真实 dump 上自动规划要全量枚举候选（数十秒），故 `#[ignore]`；诊断时用：
    /// `cargo test -p metatorio-runtime --lib legendary_biter_egg -- --ignored --nocapture`
    #[test]
    #[ignore = "真实 dump 全量枚举候选，耗时较长；复现/诊断时手动运行"]
    fn legendary_biter_egg_document_solves_but_auto_plan_fails() {
        // 1) 固定机制：正常重解应可解（用户确认「正常是能计算的」）。
        let Some((mut runtime, project, factory)) = legendary_biter_egg_runtime() else {
            return;
        };
        let direct = runtime
            .solve_factory(project, factory)
            .expect("固定机制重解不应报错");
        eprintln!("[direct] {:?}", direct.status);
        assert!(
            matches!(direct.status, SolveStatus::Solved { .. }),
            "固定机制文档应可解，实际：{:?}",
            direct.status
        );

        // 2) 自动规划：同一文档应能规划出可解方案；当前失败/不可解 → 复现。
        let Some((mut planned, project, factory)) = legendary_biter_egg_runtime() else {
            return;
        };
        match planned.auto_plan(project, factory) {
            Ok(result) => {
                eprintln!("[auto_plan] {:?}", result.status);
                eprintln!("[auto_plan] report = {:?}", result.report);
                assert!(
                    matches!(result.status, SolveStatus::Solved { .. }),
                    "自动规划应解出可解方案，实际：{:?}",
                    result.status
                );
            }
            Err(error) => panic!("自动规划报错：{error}"),
        }
    }

    /// 诊断：用**任意真实工程**复现「自动规划成功，但回写的机制集合自己解不出目标」。
    ///
    /// 通过环境变量提供输入，未设置时跳过（不依赖本机固定路径，可长期保留）：
    /// - `AUTOPLAN_FIXTURE`：AppDocument JSON（工程文档）
    /// - `AUTOPLAN_DUMP`：该工程绑定上下文的 `data-raw-dump.json`
    ///
    /// ```text
    /// AUTOPLAN_FIXTURE=... AUTOPLAN_DUMP=... \
    ///   cargo test -p metatorio-runtime --lib autoplan_writeback -- --ignored --nocapture
    /// ```
    #[test]
    #[ignore = "需要真实工程 fixture + dump（AUTOPLAN_FIXTURE / AUTOPLAN_DUMP）"]
    fn autoplan_writeback_fixture_solves() {
        let (Ok(fixture), Ok(dump_path)) = (
            std::env::var("AUTOPLAN_FIXTURE"),
            std::env::var("AUTOPLAN_DUMP"),
        ) else {
            eprintln!("[skip] 未设置 AUTOPLAN_FIXTURE / AUTOPLAN_DUMP");
            return;
        };
        let doc: crate::document::AppDocument =
            serde_json::from_str(&std::fs::read_to_string(&fixture).expect("读 fixture"))
                .expect("解析工程文档");
        let project = doc.projects[0].id;
        let factory = doc.projects[0].factories[0].id;
        let context_id = doc.projects[0]
            .context_id
            .clone()
            .expect("工程应绑定上下文");
        let raw = std::fs::read(&dump_path).expect("读 dump");
        let dump: serde_json::Value = serde_json::from_slice(&raw).expect("解析 dump");
        let store = PrototypeStore::load(&dump).expect("dump 加载失败");
        let mut runtime = Runtime::from_document(doc).unwrap();
        runtime.install_context(context_id, store);
        let result = runtime.auto_plan(project, factory).expect("自动规划");
        eprintln!("[fixture] report = {:?}", result.report);
        match &result.status {
            SolveStatus::Solved { mechanics, .. } => {
                eprintln!("[fixture] Solved：写回 {} 条机制", mechanics.len());
            }
            other => panic!("自动规划回写后应可解，实际：{other:?}"),
        }
    }

    #[test]
    fn project_accessibility_returns_context_not_found_instead_of_panicking() {
        let mut runtime = Runtime::new();
        runtime.set_active_context(Some("missing-ctx".to_string()));
        let project = new_project(&mut runtime);

        let err = runtime
            .project_accessibility(project)
            .expect_err("未载入上下文时应返回 ContextNotFound 而非 panic");
        assert!(
            matches!(err, RuntimeError::ContextNotFound(ref id) if id == "missing-ctx"),
            "unexpected error: {err:?}"
        );
    }
}
