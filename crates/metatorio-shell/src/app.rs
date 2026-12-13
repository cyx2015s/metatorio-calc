//! 框架无关的 `metatorio-runtime` 业务外壳适配层。
//!
//! 前端或 MCP 通过 `dispatch` 提交 `AppMessage` JSON；运行时 reducer 返回
//! [`DispatchResult`]，再由此处执行副作用（[`RuntimeCommand`]）——长耗时求解在
//! 阻塞工作线程池运行，结果通过宿主 `emit` 推送（如 `solve-result` 事件）。
//!
//! 本层同时管理游戏上下文缓存（多份独立导出的原型仓库与图标目录，缓存于
//! `<app_data>/contexts/<content-hash>/`）以及工程文件持久化；项目通过
//! `ProjectDocument::context_id` 绑定其规划时所用的上下文。

use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::{SystemTime, UNIX_EPOCH},
};

use crate::host::Host;
use crate::options::Options;
use metatorio_core::{Accessible, DualVar, IdWithQuality, Mechanic};
use metatorio_data::store::{PrototypeGroup, PrototypeRecord, PrototypeStore};
use metatorio_data::types::{Ingredient, Product, TechnologyMaxLevel};
use metatorio_data::{
    BeaconComponent, BoilerComponent, BurnerGeneratorComponent, CraftingMachineComponent,
    EntityComponent, FluidComponent, FusionGeneratorComponent, FusionReactorComponent,
    GeneratorComponent, ItemComponent, MiningDrillComponent, ModuleComponent,
    PrototypeBaseComponent, QualityComponent, ReactorComponent, RecipeComponent,
    ResourceEntityComponent, TechnologyComponent,
};
use metatorio_runtime::{
    auto_plan,
    document::AppDocument,
    id::{FactoryId, MechanicId, ProjectId},
    message::{
        AppMessage, FactoryAction, MechanicAction, MiningMechanicAction, ModuleAction,
        ProjectAction, RecipeMechanicAction, RuntimeCommand,
    },
    prototype::{
        effective_module_slots, effective_probability, effective_recipe_categories,
        effective_resource_category, fluid_fuel_info, fluid_tags, item_fuel_info, item_tags,
        surface_condition_text,
    },
    solve::{Runtime, attach_auto_plan_report},
    state::DispatchResult,
};
use serde::{Deserialize, Serialize};

// 求解任务调度（长求解移出 `Mutex<Runtime>`）；实现已抽到 `metatorio-shell`。
use crate::solve_jobs;

/// 内嵌最小游戏数据 dump，保证应用开箱即可测试求解；实际使用可通过界面加载真实游戏数据。
pub(crate) const DEMO_DUMP: &str =
    include_str!("../../../metatorio-app/src-tauri/dumps/demo_dump.json");

// ── 受管状态 ──────────────────────────────────────────────────────

pub struct AppState {
    pub(crate) runtime: Mutex<Runtime>,
    /// 求解调度器：长求解在锁外跑，按 (project, factory) 单飞 + latest-wins。
    pub(crate) solve_jobs: solve_jobs::SolveJobs<metatorio_runtime::SolveResult>,
    /// 自动规划调度器：产出 `(快照, 候选机制, 候选过滤记录)`，回写前用快照
    /// 校验版本；过滤记录随求解结果返回（见 `SolveDiagnostics`）。
    pub(crate) autoplan_jobs: solve_jobs::SolveJobs<
        (
            metatorio_runtime::SolveSnapshot,
            Vec<metatorio_core::Mechanic>,
            metatorio_runtime::solve::AutoPlanReport,
        ),
        metatorio_runtime::Diagnostic,
    >,
    pub(crate) universe_jobs: solve_jobs::SolveJobs<
        metatorio_runtime::universe::UniverseSolveResult,
        String,
        metatorio_runtime::solve::UniverseSnapshot,
    >,
    pub(crate) universe_plan_jobs: solve_jobs::SolveJobs<
        (
            metatorio_runtime::solve::UniverseSnapshot,
            Vec<metatorio_core::LocatedMechanic>,
            metatorio_runtime::solve::AutoPlanReport,
        ),
        metatorio_runtime::Diagnostic,
        metatorio_runtime::solve::UniverseSnapshot,
    >,
    /// 上下文载入的按键串行锁（同一上下文只读盘解析一次）。
    pub(crate) context_loads: solve_jobs::KeyLocks,
    pub(crate) contexts: Mutex<ContextRegistry>,
    pub(crate) project_paths: Mutex<HashMap<ProjectId, String>>,
    /// 规范化工程源文件路径 → 从该文件打开的项目 ID 列表（含合集）。
    project_files: Mutex<HashMap<String, Vec<ProjectId>>>,
    project_loads: solve_jobs::KeyLocks,
    /// 上下文 id → 本地化名映射（来自游戏 `--dump-prototype-locale` 的
    /// `prototype-locale.json`，键为 `"{type}/{name}"`）。
    pub(crate) locales: Mutex<HashMap<String, HashMap<String, String>>>,
    /// MCP `dispatch` 的幂等缓存：request_id → 上次返回的载荷。
    pub(crate) dispatch_cache: Mutex<DispatchCache>,
    /// 异步自动规划的状态（MCP 的 `auto_plan` 工具用）：按 (project, factory)
    /// 记录「运行中 / 完成（含求解结果）/ 失败」，供 agent 稍后查询。
    pub(crate) auto_plans: Mutex<HashMap<(ProjectId, FactoryId), AutoPlanState>>,
}

/// 一次**异步**自动规划的状态（`auto_plan` 工具立即返回后由 agent 轮询）。
///
/// 为什么不让 `get_planning_state(recompute=true)` 直接当轮询入口：那条路会**重新**
/// 求解**当前**文档——规划还没回写时它算的是旧文档，agent 会拿到与计划无关的结果。
/// 所以这里把「这次规划自己的结果」存下来，由 `get_planning_state` 一并返回。
#[derive(Debug, Clone)]
pub enum AutoPlanState {
    /// 已受理，枚举/求解/回写进行中。
    Running,
    /// 完成：`revision` 是回写后的文档版本，`result` 是回写后的重解结果。
    Done {
        revision: u64,
        result: Box<metatorio_runtime::SolveResult>,
    },
    /// 失败（无解 / 版本冲突 / 上下文缺失等）：原样带上错误信息。
    Failed(metatorio_runtime::Diagnostic),
}

/// MCP `dispatch` / `auto_plan` 的幂等缓存（有界 FIFO）。
///
/// 工具调用超时后 agent 会重试；没有幂等键时「添加目标/机制」会被重复应用。
/// agent 传 `request_id` 后，同一个 id 只应用一次，重试直接拿回上次的载荷。
///
/// **并发**重试同样只能应用一次：所以一个键在「出结果」之前先有一个**处理中
/// 占位**（见 [`DispatchCache::reserve`]）。占位由 [`RequestClaim`] 持有——
/// 正常结束写入结果，失败或提前返回则释放，让重试能重新处理。
#[derive(Default)]
pub(crate) struct DispatchCache {
    order: std::collections::VecDeque<String>,
    entries: HashMap<String, CacheSlot>,
}

enum CacheSlot {
    /// 同 id 的请求正在处理；等待者持有这个 Notify 等它结束。
    InFlight(Arc<tokio::sync::Notify>),
    /// 已出结果（载荷 + 是否错误）。
    Ready(serde_json::Value, bool),
}

/// [`DispatchCache::reserve`] 的结果。
pub(crate) enum Reservation {
    /// 已有结果，直接回放。
    Ready(serde_json::Value, bool),
    /// 同 id 的请求正在处理：等它结束后回放，或在它失败/取消后自己接手。
    Wait(Arc<tokio::sync::Notify>),
    /// 本次调用拿到处理权：结束后必须 [`RequestClaim::finish`]。
    Proceed,
}

impl DispatchCache {
    /// 最多记住多少次调用（超出后淘汰最早的**已完成**条目）。
    const CAPACITY: usize = 256;

    /// 取已缓存的结果（只认已完成的条目）。
    pub(crate) fn get(&self, request_id: &str) -> Option<(serde_json::Value, bool)> {
        match self.entries.get(request_id) {
            Some(CacheSlot::Ready(payload, is_error)) => Some((payload.clone(), *is_error)),
            _ => None,
        }
    }

    /// 这个键是否正被某个请求处理。
    pub(crate) fn is_in_flight(&self, request_id: &str) -> bool {
        matches!(self.entries.get(request_id), Some(CacheSlot::InFlight(_)))
    }

    /// 占用幂等键：已完成 → 回放；处理中 → 等待；否则本次调用负责处理。
    ///
    /// 这一步必须在任何 `.await` **之前**完成。旧写法只在入口「读」缓存、在配置
    /// 完成之后才「写」，中间隔着异步读目录，于是并发重试都能查空、各建一个项目
    /// （见 `mcp::auto_plan_assets_tests::simultaneous_same_request_id_*`）。
    pub(crate) fn reserve(&mut self, request_id: &str) -> Reservation {
        match self.entries.get(request_id) {
            Some(CacheSlot::Ready(payload, is_error)) => {
                Reservation::Ready(payload.clone(), *is_error)
            }
            Some(CacheSlot::InFlight(notify)) => Reservation::Wait(notify.clone()),
            None => {
                self.entries.insert(
                    request_id.to_string(),
                    CacheSlot::InFlight(Arc::new(tokio::sync::Notify::new())),
                );
                self.order.push_back(request_id.to_string());
                Reservation::Proceed
            }
        }
    }

    /// 处理完成：写入结果并唤醒等待者。
    pub(crate) fn complete(
        &mut self,
        request_id: &str,
        payload: serde_json::Value,
        is_error: bool,
    ) {
        let notify = match self
            .entries
            .insert(request_id.to_string(), CacheSlot::Ready(payload, is_error))
        {
            Some(CacheSlot::InFlight(notify)) => Some(notify),
            _ => None,
        };
        self.evict();
        if let Some(notify) = notify {
            notify.notify_waiters();
        }
    }

    /// 处理失败/取消：撤掉占位（**不**记录结果），让同 id 能重试。
    pub(crate) fn release(&mut self, request_id: &str) {
        let notify = match self.entries.remove(request_id) {
            Some(CacheSlot::InFlight(notify)) => Some(notify),
            Some(other) => {
                // 已有结果就不删了（不该发生，保守处理）。
                self.entries.insert(request_id.to_string(), other);
                None
            }
            None => None,
        };
        self.order.retain(|id| id != request_id);
        if let Some(notify) = notify {
            notify.notify_waiters();
        }
    }

    /// 超容量时淘汰最早的**已完成**条目；处理中的不能淘汰（等待者还持有它的 Notify）。
    fn evict(&mut self) {
        while self.entries.len() > Self::CAPACITY {
            let Some(index) = self
                .order
                .iter()
                .position(|id| matches!(self.entries.get(id), Some(CacheSlot::Ready(..))))
            else {
                break;
            };
            if let Some(id) = self.order.remove(index) {
                self.entries.remove(&id);
            }
        }
    }
}

/// [`claim_request_id`] 的结果。
pub(crate) enum Claimed {
    /// 已有结果：直接回放（第二项表示「这个结果本身是错误」）。
    Replay(serde_json::Value, bool),
    /// 本次调用拿到处理权。
    Own(RequestClaim),
    /// 同 id 的请求长时间没有结束（对端可能卡住）。
    Busy,
}

/// 幂等键的处理权守卫。
///
/// 正常结束走 [`RequestClaim::finish`]；若处理函数提前返回（任何 `?` / 错误路径），
/// `Drop` 会释放占位——**绝不能把一个键永久占住**，否则同 id 的重试会一直等。
pub(crate) struct RequestClaim {
    host: Arc<dyn Host>,
    request_id: String,
    /// 已结算（写结果或释放）：Drop 不必再动。
    settled: bool,
}

impl RequestClaim {
    /// 处理完成。`is_error` 为真时只释放占位（失败必须允许同 id 重试）。
    pub(crate) fn finish(&mut self, payload: serde_json::Value, is_error: bool) {
        if let Ok(mut cache) = self.host.state().dispatch_cache.lock() {
            if is_error {
                cache.release(&self.request_id);
            } else {
                cache.complete(&self.request_id, payload, false);
            }
        }
        self.settled = true;
    }
}

impl Drop for RequestClaim {
    fn drop(&mut self) {
        if self.settled {
            return;
        }
        if let Ok(mut cache) = self.host.state().dispatch_cache.lock() {
            cache.release(&self.request_id);
        }
    }
}

/// 为 `request_id` 取得幂等处理权。
///
/// 「读缓存」与「占位」必须在**同一个**临界区里完成（[`DispatchCache::reserve`]），
/// 否则并发请求会同时看到「没有结果」而各跑一遍。
pub(crate) async fn claim_request_id(host: &Arc<dyn Host>, request_id: &str) -> Claimed {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(120);
    loop {
        let reservation = {
            let mut cache = match host.state().dispatch_cache.lock() {
                Ok(cache) => cache,
                // 锁坏了不能让请求卡死：退化为「无幂等」继续处理。
                Err(_) => {
                    return Claimed::Own(RequestClaim {
                        host: host.clone(),
                        request_id: request_id.to_string(),
                        settled: true,
                    });
                }
            };
            cache.reserve(request_id)
        };
        match reservation {
            Reservation::Ready(payload, is_error) => return Claimed::Replay(payload, is_error),
            Reservation::Proceed => {
                return Claimed::Own(RequestClaim {
                    host: host.clone(),
                    request_id: request_id.to_string(),
                    settled: false,
                });
            }
            Reservation::Wait(notify) => {
                // 先注册等待者、再复查状态：对端若在我们拿到 Notify 之后完成，
                // 这次复查就能看到结果；否则 `notify_waiters` 会唤醒我们。两边都不漏。
                let notified = notify.notified();
                tokio::pin!(notified);
                notified.as_mut().enable();
                {
                    if let Ok(cache) = host.state().dispatch_cache.lock() {
                        if let Some((payload, is_error)) = cache.get(request_id) {
                            return Claimed::Replay(payload, is_error);
                        }
                        if !cache.is_in_flight(request_id) {
                            // 对端失败/取消：自己接手。
                            continue;
                        }
                    }
                }
                let now = std::time::Instant::now();
                if now >= deadline {
                    return Claimed::Busy;
                }
                let _ = tokio::time::timeout(deadline - now, notified).await;
            }
        }
    }
}

impl Default for AppState {
    fn default() -> Self {
        Self {
            runtime: Mutex::new(Runtime::new()),
            solve_jobs: solve_jobs::SolveJobs::default(),
            universe_jobs: solve_jobs::SolveJobs::default(),
            universe_plan_jobs: solve_jobs::SolveJobs::for_auto_plan(),
            autoplan_jobs: solve_jobs::SolveJobs::for_auto_plan(),
            context_loads: solve_jobs::KeyLocks::default(),
            contexts: Mutex::new(ContextRegistry::default()),
            project_paths: Mutex::new(HashMap::new()),
            project_files: Mutex::new(HashMap::new()),
            project_loads: solve_jobs::KeyLocks::default(),
            locales: Mutex::new(HashMap::new()),
            dispatch_cache: Mutex::new(DispatchCache::default()),
            auto_plans: Mutex::new(HashMap::new()),
        }
    }
}

impl AppState {
    /// 按启动选项构造（目前只有求解等待上限需要覆盖）。
    pub fn with_options(options: &Options) -> Self {
        let mut state = Self::default();
        if let Some(ms) = options.solve_timeout_ms {
            let timeout = std::time::Duration::from_millis(ms);
            state.universe_jobs = solve_jobs::SolveJobs::default().with_timeout(timeout);
            state.universe_plan_jobs = solve_jobs::SolveJobs::default().with_timeout(timeout);
            state.solve_jobs = solve_jobs::SolveJobs::default().with_timeout(timeout);
            state.autoplan_jobs = solve_jobs::SolveJobs::default().with_timeout(timeout);
        }
        state
    }
}

/// 组合入口（MCP 的 `auto_plan`）在「先把文档配好」阶段只跑这些**便宜的收敛命令**。
///
/// 它们修正文档内部一致性（品质上限 / 机器兼容 / 插件数钳制），代价微秒级。
/// `Recompute`/`AutoPlan` 会在最后统一跑一次，`Persist` 对新项目本就是 no-op
/// （没有保存路径），因此这里跳过它们——否则一次组合配置会触发六次整厂求解，
/// 「立即返回」就成了空话。
pub(crate) fn is_consistency_command(command: &metatorio_runtime::message::RuntimeCommand) -> bool {
    use metatorio_runtime::message::RuntimeCommand;
    matches!(
        command,
        RuntimeCommand::EnsureQualityLimit { .. }
            | RuntimeCommand::ClampModules { .. }
            | RuntimeCommand::EnsureMachineCompat { .. }
    )
}

/// 触发一次**异步**自动规划：立刻返回，把状态写进 `AppState::auto_plans` 供轮询。
///
/// `execute_command` 的 `AutoPlan` 分支本身是「锁外枚举 → 版本校验 → 回写 → 重解」
/// （py 上下文实测 70s+），所以这里只负责把它丢到后台任务，并把**这次规划自己的**
/// 结果回报出去——不要让 agent 用 `recompute` 去猜（那会去算规划尚未回写的旧文档）。
pub(crate) fn spawn_auto_plan(
    host: Arc<dyn Host>,
    project: ProjectId,
    factory: FactoryId,
    command: metatorio_runtime::message::RuntimeCommand,
) {
    if let Ok(mut plans) = host.state().auto_plans.lock() {
        plans.insert((project, factory), AutoPlanState::Running);
    }
    tokio::spawn(async move {
        let outcome = execute_command(&host, host.state(), &command).await;
        let revision =
            with_runtime(host.state(), |runtime| Ok(runtime.state.revision)).unwrap_or(0);
        let next = if !outcome.errors.is_empty() {
            AutoPlanState::Failed(
                outcome
                    .diagnostics
                    .into_iter()
                    .next()
                    .unwrap_or_else(|| outcome.errors.join("；").into()),
            )
        } else {
            match outcome.effect {
                Some(metatorio_runtime::CommandEffect::Solve(result)) => AutoPlanState::Done {
                    revision,
                    result: Box::new(result),
                },
                _ => AutoPlanState::Failed("自动规划没有产出求解结果".into()),
            }
        };
        if let Ok(mut plans) = host.state().auto_plans.lock() {
            plans.insert((project, factory), next);
        }
        host.emit("document-changed", serde_json::json!(revision));
    });
}

/// 缓存在 `<app_data>/contexts/<id>/` 下的游戏上下文磁盘索引。
///
/// 注册表只保存清单元数据；已加载的原型仓库在 [`Runtime::contexts`] 中保持单份内存副本。
/// `id` 是原始 dump 的内容哈希，因此相同导出自动去重且 ID 跨机器稳定。
#[derive(Default)]
pub(crate) struct ContextRegistry {
    dir: PathBuf,
    meta: HashMap<String, ContextMeta>,
}

/// 导出时启用的一个 mod（名字 + 版本）。
///
/// 只记「启用了哪些 mod、什么版本」——**不记 mod 目录与可执行文件路径**：那些只在导出那一刻
/// 有意义（导出时就用它们渲染图标），存进上下文只会在换机器/改 mod 目录后变成误导。
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ModEntry {
    pub name: String,
    /// 版本号；拿不到时是空串（不猜）。
    pub version: String,
}

#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct ContextMeta {
    id: String,
    name: String,
    created_at: u64,
    /// 导出时的游戏版本；内嵌 dump / 用户自备 dump 拿不到 → `None`。
    #[serde(default)]
    game_version: Option<String>,
    /// 导出时**启用**的 mod（不含 `base`）。老缓存没有这个字段 → 空表。
    #[serde(default)]
    mods: Vec<ModEntry>,
}

#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Clone, Serialize)]
pub struct ContextInfo {
    pub id: String,
    pub name: String,
    pub created_at: u64,
    /// 导出时的游戏版本（拿不到 → `null`）。
    pub game_version: Option<String>,
    /// 导出时启用的 mod（不含 `base`）。
    pub mods: Vec<ModEntry>,
    pub loaded: bool,
    pub groups: Vec<GroupCount>,
    pub icon_root: Option<String>,
    pub active: bool,
}

#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Clone, Serialize)]
pub struct ContextList {
    pub active: Option<String>,
    pub contexts: Vec<ContextInfo>,
}

#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Clone, Serialize)]
pub struct GroupCount {
    pub name: String,
    pub count: usize,
}

/// 目录索引条目：一次性下发到前端，筛选/分组/排序全部前端本地做。
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Clone, Default, Serialize)]
pub struct IndexEntry {
    /// 配方是否支持流体输入（独立于流体燃料）。
    pub supports_fluid_input: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tile: Option<metatorio_core::planet::TileCapabilities>,
    pub kind: String,
    pub name: String,
    /// 本地化显示名（来自 `--dump-prototype-locale`；无翻译时为空串）。
    pub localized_name: String,
    pub group: String,
    pub subgroup: String,
    pub icon_type: String,
    pub module_slots: Option<u16>,
    /// 兼容性类别：machine→crafting_categories、recipe→categories、
    /// mining-machine→resource_categories、resource→category。
    pub categories: Vec<String>,
    /// 物品燃料类别（可多个；非燃料物品为空数组）；供前端燃料选择筛选。
    pub fuel_categories: Vec<String>,
    /// 物品/流体燃料热值（焦耳；非燃料为 null）；供前端燃料选择筛选。
    pub fuel_value_j: Option<f64>,
    /// 科技等级上限：`U32(n)` → `Some(n)`，`Infinite` → `None`（无限）。
    /// 仅 technology 条目填充；其余为 None。前端据此筛选"可多次研究"的科技。
    pub technology_max_level: Option<u32>,
    /// 科技最低等级（名字 `-<number>` 后缀；无后缀为 0）。仅 technology 条目填充。
    /// max_level 与 base 共同决定该科技是否可配置（max > base 或无限）。
    pub technology_base_level: u32,
}

#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Clone, Serialize)]
pub struct CatalogIndex {
    pub context_id: String,
    /// 可用品质（normal 起，按 order）。
    pub qualities: Vec<String>,
    /// **不在 `entries` 里的本地化名**：`"<section>/<name>" → 中文名`。
    /// 包含分组、燃料/插件/配方/资源类别、表面属性等辅助原型，严格保留所属命名空间。
    pub names: std::collections::BTreeMap<String, String>,
    pub entries: Vec<IndexEntry>,
}

/// 一次「名字 ↔ 本地化名」查询命中的条目。
///
/// `matched_by` 说明命中方式，便于调用方区分「就是它」和「只是像」：
/// `name-exact` / `localized-exact` / `localized-prefix` / `name-prefix` /
/// `localized-contains` / `name-contains` / `typo`。
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Clone, Serialize)]
pub struct ResolvedName {
    pub kind: String,
    pub name: String,
    pub localized_name: String,
    pub group: String,
    pub matched_by: &'static str,
    /// 仅 `typo` 命中带距离（其它命中为 null，序列化时省略）。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub distance: Option<usize>,
}

/// 配方原料/产物条目（含概率/产能/品质修饰）。
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Clone, Default, Serialize)]
pub struct FlowAmount {
    /// 速度为 1 时的期望每秒速率；周期时间未知时为空。
    pub base_rate: Option<f64>,
    pub kind: String,
    pub name: String,
    /// 单次期望量（概率已折算）。
    pub amount: f64,
    /// 产出概率（0..1；常规产物为 1）。
    pub probability: f64,
    /// 有概率时的原始量区间（amount_min/amount_max）。
    pub amount_min: Option<f64>,
    pub amount_max: Option<f64>,
    /// 产能加成作用的期望产量基数（仅产物），不是已结算额外产量。
    pub productivity: f64,
    /// 流体温度。
    pub temperature: Option<f64>,
    pub min_temperature: Option<f64>,
    pub max_temperature: Option<f64>,
    /// 产物品质下限/上限（如 "uncommon"）。
    pub quality_min: Option<String>,
    pub quality_max: Option<String>,
    /// 品质偏移（品质等级偏移量，0 不显示）。
    pub quality_change: Option<i32>,
}

#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Clone, Default, Serialize)]
pub struct PrototypeDetail {
    pub calculation: crate::prototype_calculation::CalculationDetail,
    pub name: String,
    pub localized_name: String,
    pub kind: String,
    pub subgroup: Option<String>,
    pub order: String,
    pub hidden: bool,
    // item
    pub stack_size: Option<f64>,
    /// 燃料能量（焦耳）。
    pub fuel_value_j: Option<f64>,
    /// 燃料类别（可多个，如 ["chemical"]）。
    pub fuel_categories: Vec<String>,
    /// 燃烧产物。
    pub burnt_result: String,
    /// 变质产物。
    pub spoil_result: String,
    /// 变质时间（刻）。
    pub spoil_ticks: Option<u32>,
    /// 种植产物（种子 → 实体）。
    pub plant_result: String,
    /// 是否可火箭发射。
    pub launchable: bool,
    /// 火箭发射产物物品名列表（`rocket_launch_products`，如 satellite）。
    pub rocket_launch_products: Vec<String>,
    // recipe
    pub category: Option<String>,
    pub categories: Vec<String>,
    pub energy_required: Option<f64>,
    /// 配方最大产能加成（默认 3.0）。
    pub maximum_productivity: Option<f64>,
    /// 配方表面条件（如 "gravity: 1"）。
    pub surface_conditions: Vec<String>,
    pub ingredients: Vec<FlowAmount>,
    pub results: Vec<FlowAmount>,
    // machine
    pub crafting_speed: Option<f64>,
    pub module_slots: Option<u16>,
    /// 机器允许的插件类别（空 = 不限制）。
    pub allowed_module_categories: Vec<String>,
    /// 焦耳/刻（功率）；前端换算为 W。
    pub energy_usage_j: Option<f64>,
    /// 机器能量源类型（electric/burner/fluid/heat/void）。前端据此判断
    /// 是否显示燃料配置（burner 机器需要物品燃料，electric 等不需要）。
    pub machine_energy_source: Option<String>,
    /// burner 机器可接受的燃料类别（electric/fluid 为空）；燃料选择筛选用。
    pub burner_fuel_categories: Vec<String>,
    /// 机器是否接受**插件塔**效果（`EffectReceiver.uses_beacon_effects`）；
    /// `None` = 该原型没有 EffectReceiver（按 true 处理），false 时前端不应
    /// 允许添加插件塔。
    pub uses_beacon_effects: Option<bool>,
    /// 机器是否接受**自身插件**效果（`EffectReceiver.uses_module_effects`）；
    /// `None` = 未声明（按 true 处理）。
    pub uses_module_effects: Option<bool>,
    // generator / boiler / reactor
    /// 发电效率。
    pub effectivity: Option<f64>,
    /// 最大出力（焦耳/刻）。
    pub max_power_output_j: Option<f64>,
    /// 最高/目标温度。
    pub maximum_temperature: Option<f64>,
    /// 发电机是否燃烧流体。
    pub burns_fluid: Option<bool>,
    /// 发电机流体用量（单位/刻）。
    pub fluid_usage_per_tick: Option<f64>,
    /// 锅炉能耗（焦耳/刻）。
    pub energy_consumption_j: Option<f64>,
    /// 锅炉目标温度。
    pub target_temperature: Option<f64>,
    /// 锅炉工作模式（"heat-fluid-inside" / "output-to-separate-pipe"）。
    pub boiler_mode: Option<String>,
    /// 反应堆相邻加成。
    pub neighbour_bonus: Option<f64>,
    /// 反应堆加热半径。
    pub heating_radius: Option<f64>,
    /// 反应堆热输出（焦耳/刻）。
    pub heat_output_j: Option<f64>,
    /// 流体箱过滤（如 "steam"）。
    pub fluid_filter: Option<String>,
    pub output_fluid_filter: Option<String>,
    pub fusion_fuel_power_j: Option<f64>,
    // beacon
    pub beacon_module_slots: Option<u16>,
    // fluid
    pub default_temperature: Option<f64>,
    // quality（kind = "quality"）
    pub quality_level: Option<u32>,
    pub quality_next: Option<String>,
    pub quality_next_probability: Option<f64>,
    pub quality_crafting_speed: Option<f64>,
    pub quality_module_speed: Option<f64>,
    pub quality_module_productivity: Option<f64>,
}

// ── Registry helpers ──────────────────────────────────────────────

impl ContextRegistry {
    fn store_dir(&self, id: &str) -> PathBuf {
        self.dir.join(id)
    }

    fn dump_path(&self, id: &str) -> PathBuf {
        self.store_dir(id).join("data-raw-dump.json")
    }

    fn manifest_path(&self, id: &str) -> PathBuf {
        self.store_dir(id).join("context.json")
    }

    fn locale_path(&self, id: &str) -> PathBuf {
        self.store_dir(id).join("locale.json")
    }

    fn icon_root(&self, id: &str) -> PathBuf {
        self.store_dir(id).join("icons")
    }

    /// 从磁盘清单重建 `meta`。点号开头的目录为快速删除回收目录：此处跳过并在后台线程清理。
    fn scan(&mut self) {
        if self.dir.as_os_str().is_empty() {
            return;
        }
        let Ok(entries) = std::fs::read_dir(&self.dir) else {
            return;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if !path.is_dir() {
                continue;
            }
            let Some(name) = path
                .file_name()
                .and_then(|name| name.to_str())
                .map(str::to_string)
            else {
                continue;
            };
            if name.starts_with('.') {
                spawn_delete(path);
                continue;
            }
            if let Some(meta) = read_manifest(&path.join("context.json")) {
                self.meta.insert(name, meta);
            }
        }
    }

    /// 为新的上下文 ID 创建缓存目录并写入清单。
    fn register(
        &mut self,
        id: String,
        name: String,
        game_version: Option<String>,
        mods: Vec<ModEntry>,
    ) {
        let created_at = now_secs();
        let meta = ContextMeta {
            id: id.clone(),
            name,
            created_at,
            game_version,
            mods,
        };
        let _ = std::fs::create_dir_all(self.store_dir(&id));
        write_manifest(&self.manifest_path(&id), &meta);
        self.meta.insert(id, meta);
    }

    fn rename(&mut self, id: &str, name: String) -> Option<()> {
        let manifest_path = self.manifest_path(id);
        let meta = self.meta.get_mut(id)?;
        meta.name = name;
        write_manifest(&manifest_path, meta);
        Some(())
    }

    /// 快速删除：将缓存目录重命名为点号开头的回收名并在后台线程清理，避免海量图标阻塞界面；
    /// 残留的回收目录会在下次 [`Self::scan`] 启动扫描时续清。
    fn remove(&mut self, id: &str) {
        let Some(_meta) = self.meta.remove(id) else {
            return;
        };
        let store = self.store_dir(id);
        let trash = self.dir.join(format!(".trash-{id}"));
        // 清掉可能残留的同名 trash，避免 rename 失败。
        let _ = std::fs::remove_dir_all(&trash);
        if std::fs::rename(&store, &trash).is_ok() {
            spawn_delete(trash);
        } else {
            // rename 失败（跨卷等）：就地删，慢一点但保证删除。
            let _ = std::fs::remove_dir_all(&store);
        }
    }
}

/// 在 UI 线程之外异步清理整个目录树。
pub(crate) fn spawn_delete(dir: PathBuf) {
    std::thread::spawn(move || {
        if let Err(error) = std::fs::remove_dir_all(&dir) {
            eprintln!("failed to purge {dir:?}: {error}");
        }
    });
}

pub(crate) fn read_manifest(path: &Path) -> Option<ContextMeta> {
    let raw = std::fs::read_to_string(path).ok()?;
    serde_json::from_str(&raw).ok()
}

pub(crate) fn write_manifest(path: &Path, meta: &ContextMeta) {
    if let Ok(json) = serde_json::to_string_pretty(meta) {
        let _ = std::fs::write(path, json);
    }
}

pub(crate) fn now_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_secs())
        .unwrap_or(0)
}

pub(crate) fn context_id_of(raw: &[u8]) -> String {
    format!("{:016x}", xxhash_rust::xxh3::xxh3_64(raw))
}

/// 解析单个 `{category}-locale.json`（游戏导出格式，见 metatorio-egui 的
/// `LOCALE_CATEGORIES`）：顶层是 `{"names": {name: label}, "descriptions": …}`。
/// 容忍顶层直接就是 `{name: label}` 的扁平形式。产出 `"{category}/{name}" → label`。
pub(crate) fn parse_locale_category(raw: &[u8], category: &str) -> HashMap<String, String> {
    let Ok(value) = serde_json::from_slice::<serde_json::Value>(raw) else {
        return HashMap::new();
    };
    let names = value.get("names").unwrap_or(&value);
    let Some(object) = names.as_object() else {
        return HashMap::new();
    };
    let mut map = HashMap::new();
    for (name, label) in object {
        if let Some(label) = label.as_str() {
            map.entry(format!("{category}/{name}"))
                .or_insert_with(|| label.to_string());
        }
    }
    map
}

/// 解析合并格式的 locale.json（本应用缓存：顶层即 `"{category}/{name}" → label`）。
pub(crate) fn parse_flat_locale_map(raw: &[u8]) -> HashMap<String, String> {
    let Ok(value) = serde_json::from_slice::<serde_json::Value>(raw) else {
        return HashMap::new();
    };
    let Some(object) = value.as_object() else {
        return HashMap::new();
    };
    let mut map = HashMap::new();
    for (key, label) in object {
        if let Some(label) = label.as_str() {
            map.entry(key.clone()).or_insert_with(|| label.to_string());
        }
    }
    map
}

/// 扫描目录合并翻译：逐类读取 `*-locale.json`（游戏导出格式），也接受
/// 单独的 `locale.json`（本应用已合并的缓存格式）。
pub(crate) fn collect_locale_map(dir: &Path) -> HashMap<String, String> {
    let mut map = HashMap::new();
    let Ok(entries) = std::fs::read_dir(dir) else {
        return map;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let Some(file_name) = path.file_name().and_then(|name| name.to_str()) else {
            continue;
        };
        let Ok(raw) = std::fs::read(&path) else {
            continue;
        };
        if file_name == "locale.json" {
            let merged = parse_flat_locale_map(&raw);
            for (key, label) in merged {
                map.entry(key).or_insert(label);
            }
        } else if let Some(category) = file_name.strip_suffix("-locale.json") {
            let category_map = parse_locale_category(&raw, category);
            for (key, label) in category_map {
                map.entry(key).or_insert(label);
            }
        }
    }
    map
}

/// 读上下文缓存的 locale.json（合并格式）并缓存到 AppState（缺失/解析失败 = 空映射）。
pub(crate) fn locale_map_of(state: &AppState, id: &str) -> HashMap<String, String> {
    {
        let locales = state.locales.lock().ok();
        if let Some(map) = locales.and_then(|locales| locales.get(id).cloned()) {
            return map;
        }
    }
    let path = {
        let registry = state.contexts.lock().ok();
        registry.map(|registry| registry.locale_path(id))
    };
    let map = path
        .and_then(|path| std::fs::read(path).ok())
        .map(|raw| parse_flat_locale_map(&raw))
        .unwrap_or_default();
    if let Ok(mut locales) = state.locales.lock() {
        locales.insert(id.to_string(), map.clone());
    }
    map
}

/// 按 kind 查询本地化名。
///
/// 目录索引里的 `kind` 是**界面归类**（`machine` / `module` / `resource` / `planet` …），
/// 而 locale 的 section 用的是**游戏的类型名**，两者不总一致，所以要映射：
/// - `planet` → `space-location`（星球原型的汉化就存在 `space-location-name.*` 里，
///   实测 locale.json 里只有 `space-location/nauvis`，**没有** `planet/…`）；
/// - 其余没有映射的 kind（`machine`/`module`/`resource`/`beacon`/…）按归类回退到
///   `entity` / `item` / `recipe` / `fluid` / `technology`。
///
/// 都查不到时返回空串（调用方自己决定显示原 id）。
pub(crate) fn localized_name(map: &HashMap<String, String>, kind: &str, name: &str) -> String {
    let section = match kind {
        "planet" => "space-location",
        other => other,
    };
    let direct = format!("{section}/{name}");
    if let Some(label) = map.get(&direct) {
        return label.clone();
    }
    for fallback in [
        "entity",
        "item",
        "recipe",
        "fluid",
        "technology",
        "space-location",
    ] {
        let key = format!("{fallback}/{name}");
        if let Some(label) = map.get(&key) {
            return label.clone();
        }
    }
    String::new()
}

// ── Context loading / registration ────────────────────────────────

/// 上下文的 dump 文件路径（短暂持有 registry 锁）。
pub(crate) fn context_dump_path(state: &AppState, id: &str) -> Result<PathBuf, String> {
    let registry = state
        .contexts
        .lock()
        .map_err(|_| "contexts 锁损坏".to_string())?;
    if !registry.meta.contains_key(id) {
        return Err(format!("上下文 {id} 不存在于缓存"));
    }
    Ok(registry.dump_path(id))
}

/// 读 dump 并构建原型仓库。**不碰 runtime / runtime 锁**，可在锁外或阻塞
/// 线程池上执行（大 dump 解析可达数秒）。
pub(crate) fn load_store_from_dump(dump_path: &Path) -> Result<PrototypeStore, String> {
    let raw = std::fs::read(dump_path).map_err(|error| error.to_string())?;
    let dump: serde_json::Value =
        serde_json::from_slice(&raw).map_err(|error| error.to_string())?;
    PrototypeStore::load(&dump).map_err(|error| error.to_string())
}

/// 同步版：调用方已持有 runtime 锁时用（读盘仍在锁内）。
pub(crate) fn ensure_context_loaded(
    state: &AppState,
    runtime: &mut Runtime,
    id: &str,
) -> Result<(), String> {
    if runtime.context_store_by_id(id).is_some() {
        return Ok(());
    }
    let dump_path = context_dump_path(state, id)?;
    let prototype = load_store_from_dump(&dump_path)?;
    runtime.install_context(id.to_string(), prototype);
    Ok(())
}

/// 锁外版：读盘/解析在阻塞线程池上完成，只在最后短暂上锁装入 store。
///
/// 同一上下文并发请求会串行（`context_loads`），避免大 dump 被解析多次。
pub(crate) async fn ensure_context_loaded_offlock(
    state: &AppState,
    id: &str,
) -> Result<(), String> {
    if with_runtime(state, |runtime| {
        Ok(runtime.context_store_by_id(id).is_some())
    })? {
        return Ok(());
    }
    let _guard = state.context_loads.lock(id.to_string()).await;
    // 等锁期间别人可能已经装好。
    if with_runtime(state, |runtime| {
        Ok(runtime.context_store_by_id(id).is_some())
    })? {
        return Ok(());
    }
    let dump_path = context_dump_path(state, id)?;
    let prototype = tokio::task::spawn_blocking(move || load_store_from_dump(&dump_path))
        .await
        .map_err(|error| error.to_string())??;
    with_runtime(state, |runtime| {
        runtime.install_context(id.to_string(), prototype);
        Ok(())
    })
}

/// 图标来源。
///
/// **不再调用游戏的 `--dump-icon-sprites`**：Steam 版启动时要用户确认，自动导出会被
/// 打断；图标改为在**本进程内**用 dump 里的 `IconData` 定义自己渲染
/// （[`metatorio_icons`]），渲染结果与官方导出的差异由 `examples/compare.rs` 量化。
pub(crate) enum IconSource {
    None,
    /// 外部已经准备好的图标目录 → 拷贝（例如用户自己用游戏导出的贴图目录）。
    Copy(PathBuf),
    /// **自己渲染**：给游戏数据目录（`<游戏>`，内部再找 `data/*`）与可选 mod 目录。
    Render {
        game_root: PathBuf,
        mod_dir: Option<PathBuf>,
    },
}

/// 图标缓存布局版本：口径变化时 +1，让旧缓存重新渲染（见 `register_context_files`）。
/// 1 → 2：从「按原型 `type` 建目录」改成「按归类建目录」（`item/`、`entity/`、
/// `space-location/`），否则物品子类型与实体的图标前端全都取不到。
/// 3：补齐地格图标，重建历史缺图缓存。
pub(crate) const ICON_LAYOUT_VERSION: u32 = 3;

/// 图标缓存目录里的布局版本标记（`.layout`）。
pub(crate) fn read_layout_marker(icon_root: &Path) -> Option<u32> {
    std::fs::read_to_string(icon_root.join(".layout"))
        .ok()?
        .trim()
        .parse()
        .ok()
}

pub(crate) fn write_layout_marker(icon_root: &Path) -> Result<(), String> {
    std::fs::write(
        icon_root.join(".layout"),
        format!("{ICON_LAYOUT_VERSION}\n"),
    )
    .map_err(|error| format!("写布局标记失败: {error}"))
}

pub(crate) fn copy_dir(src: &Path, dst: &Path) {
    if !src.is_dir() {
        return;
    }
    let _ = std::fs::create_dir_all(dst);
    if let Ok(entries) = std::fs::read_dir(src) {
        for entry in entries.flatten() {
            let path = entry.path();
            let target = dst.join(entry.file_name());
            if path.is_dir() {
                copy_dir(&path, &target);
            } else {
                let _ = std::fs::copy(&path, &target);
            }
        }
    }
}

/// 注册上下文：写注册表 + 落盘 dump/locale，并**按图标来源建/拷图标目录**。
///
/// 返回 `(上下文 id, 本次是否刚建出图标目录)`——第二个值让调用方只在「需要图标」时
/// 才去渲染，复用已有缓存时不重复渲染。
///
/// 不碰 runtime，也不长时间持有 registry 锁（几十 MB 的 dump 写入与图标目录
/// 拷贝都在锁外完成；注册表只在开头做一次 check-and-set）。
pub(crate) fn register_context_files(
    state: &AppState,
    name: String,
    game_version: Option<String>,
    mods: Vec<ModEntry>,
    raw: &[u8],
    locale_raw: Option<&[u8]>,
    icon: &IconSource,
) -> Result<(String, bool), String> {
    let id = context_id_of(raw);
    let (is_new, dump_path, locale_path, icon_root) = {
        let mut registry = state
            .contexts
            .lock()
            .map_err(|_| "contexts 锁损坏".to_string())?;
        let is_new = !registry.meta.contains_key(&id);
        if is_new {
            registry.register(id.clone(), name, game_version, mods);
        }
        (
            is_new,
            registry.dump_path(&id),
            registry.locale_path(&id),
            registry.icon_root(&id),
        )
    };
    if is_new {
        std::fs::write(&dump_path, raw).map_err(|error| error.to_string())?;
    }
    // 翻译：合并后的 `{category}/{name}` 映射写入 locale.json（id 只由
    // dump 内容决定，翻译变化不影响上下文 id；缺失/历史缓存则补写）。
    if !locale_path.is_file()
        && let Some(locale_raw) = locale_raw
    {
        let _ = std::fs::write(&locale_path, locale_raw);
    }
    // 图标：新上下文，或历史注册时缺图标（早期路径 bug 留下的缓存）都要处理——
    // 重新导出同内容时 id 相同、注册被跳过，但图标仍需补齐。
    //
    // **布局版本**：缓存里的 PNG 是按当时的布局写的；布局口径变了（例如从「按原型 type
    // 建目录」改成「按归类：item/ entity/»」）之后，旧缓存里那些目录名就是错的，重新导入
    // 同内容也会因为「目录已存在」被跳过、永远修不好。所以渲染出来的目录里放一个版本标记，
    // 版本对不上就**丢掉重渲染**（只在能重建时丢：`Copy`/`None` 的缓存不是我们写的，不动）。
    let layout_stale = matches!(icon, IconSource::Render { .. })
        && icon_root.is_dir()
        && read_layout_marker(&icon_root) != Some(ICON_LAYOUT_VERSION);
    if layout_stale {
        eprintln!("图标缓存布局版本不符，重新渲染：{}", icon_root.display());
        std::fs::remove_dir_all(&icon_root)
            .map_err(|error| format!("清理旧图标缓存失败: {error}"))?;
    }
    let mut needs_icons = false;
    if !icon_root.is_dir() || icon_root.join(".incomplete").is_file() {
        needs_icons = true;
        match icon {
            IconSource::None => {}
            IconSource::Copy(src) => copy_dir(src, &icon_root),
            // 自己渲染：先占位建目录，真正的渲染在阻塞线程池里做
            // （见 `render_icons_into`），避免这里长时间阻塞调用方。
            IconSource::Render { .. } => {
                std::fs::create_dir_all(&icon_root).map_err(|error| error.to_string())?;
            }
        }
    }
    Ok((id, needs_icons))
}

/// 用游戏数据把**所有带图标定义的原型**渲染进 `icon_root`（**同步重活**，调用方负责
/// 放进阻塞线程池）。只吃普通数据（dump 字节 + 输出目录 + 游戏目录），不碰 runtime，
/// 因此既可以放进 `spawn_blocking`，也能在测试里直接调用。
///
/// 返回 `(原型图标报告, 非原型 GUI 素材报告)`：后者来自 dump 的 `utility-sprites`
/// （空槽背景、`fuel_icon` …，见 `crate::utility`），与原型无关但界面要用。
pub(crate) fn render_icons_into(
    raw: &[u8],
    icon_root: &Path,
    game_root: &Path,
    mod_dir: Option<&Path>,
) -> Result<
    (
        metatorio_icons::RenderReport,
        metatorio_icons::UtilityReport,
    ),
    String,
> {
    let dump: serde_json::Value =
        serde_json::from_slice(raw).map_err(|error| format!("解析 dump 失败: {error}"))?;
    let store = metatorio_data::store::PrototypeStore::load(&dump)
        .map_err(|error| format!("加载原型仓库失败: {error}"))?;
    let sources = metatorio_icons::IconSources::from_game_root(game_root, mod_dir)?;
    let icons = metatorio_icons::render_all_icons(
        &store,
        &sources,
        icon_root,
        metatorio_icons::RenderOptions::default(),
    )?;
    // 非原型图标：`utility-sprites` 里的 GUI 素材（空槽背景、燃料图标 …）。
    let parsed = metatorio_icons::parse_utility_sprites(&dump);
    let utility = metatorio_icons::render_utility_icons(
        &sources,
        &parsed.sprites,
        parsed.skipped.len(),
        icon_root,
    )?;
    // 缺素材/解码失败是可恢复的：保留已经生成的图标，下次重新导入时重试。
    // 无定义和不支持的 GUI 形态不参与此标记，避免永久不支持的原型反复重建。
    let incomplete = icon_root.join(".incomplete");
    if icons.missing_source
        + icons.decode_failed
        + icons.derived_missing
        + utility.missing_source
        + utility.decode_failed
        > 0
    {
        std::fs::create_dir_all(icon_root).map_err(|error| error.to_string())?;
        std::fs::write(&incomplete, b"retry\n").map_err(|error| error.to_string())?;
    } else if incomplete.exists() {
        std::fs::remove_file(&incomplete).map_err(|error| error.to_string())?;
    }
    // 记下布局版本：下次布局口径变了就能认出这份缓存是旧的（见 `register_context_files`）。
    if icons.written > 0 || utility.written > 0 {
        write_layout_marker(icon_root)?;
    }
    Ok((icons, utility))
}

/// 注册上下文并激活：注册文件 → （必要时）自己渲染图标 → 锁外载入 store → 短暂上锁激活。
pub(crate) async fn register_context_and_activate(
    state: &AppState,
    name: String,
    game_version: Option<String>,
    mods: Vec<ModEntry>,
    raw: &[u8],
    locale_raw: Option<&[u8]>,
    icon: IconSource,
) -> Result<ContextInfo, String> {
    let (id, needs_icons) =
        register_context_files(state, name, game_version, mods, raw, locale_raw, &icon)?;
    if needs_icons && let IconSource::Render { game_root, mod_dir } = &icon {
        let icon_root = {
            let registry = state
                .contexts
                .lock()
                .map_err(|_| "contexts 锁损坏".to_string())?;
            registry.icon_root(&id)
        };
        // 渲染要解码/编码几千张 PNG（py 规模更久），绝不占着调用线程。
        // 只把普通数据搬进阻塞任务（dump 复制一份，避免把借用带过 await）。
        let dump = raw.to_vec();
        let game_root = game_root.clone();
        let mods = mod_dir.clone();
        let render_root = icon_root.clone();
        let render = tokio::task::spawn_blocking(move || {
            render_icons_into(&dump, &render_root, &game_root, mods.as_deref())
        })
        .await
        .map_err(|error| format!("图标渲染任务失败: {error}"))?;
        match render {
            Ok((report, utility)) => {
                eprintln!(
                    "图标渲染完成：写出 {} 张（其中按官方规则推导 {} 张；{}），无图标定义 {}、\
                         推导失败 {}、缺文件 {}、解码失败 {}",
                    report.written,
                    report.written_derived,
                    report
                        .by_type
                        .iter()
                        .map(|(type_, count)| format!("{type_} {count}"))
                        .collect::<Vec<_>>()
                        .join("、"),
                    report.no_icon,
                    report.derived_missing,
                    report.missing_source,
                    report.decode_failed
                );
                eprintln!(
                    "非原型图标（utility-sprites）：写出 {} 张，缺文件 {}、解码失败 {}、\
                         形态不支持 {}",
                    utility.written,
                    utility.missing_source,
                    utility.decode_failed,
                    utility.unsupported
                );
                for sample in report.samples.iter().chain(&utility.samples) {
                    eprintln!("图标未生成: {sample}");
                }
                if report.written == 0 && utility.written == 0 {
                    // 一张都没渲染出来：别留一个空目录冒充「有图标」。
                    let _ = std::fs::remove_dir_all(&icon_root);
                }
            }
            // 图标是 best-effort：渲染失败不挡上下文注册，但必须说出来，
            // 并且把空目录收掉（`icon_root` 不存在 = 前端用占位图标）。
            Err(error) => {
                eprintln!("图标渲染失败（该上下文将没有图标）: {error}");
                let _ = std::fs::remove_dir_all(&icon_root);
            }
        }
    }
    ensure_context_loaded_offlock(state, &id).await?;
    with_runtime(state, |runtime| {
        runtime.set_active_context(Some(id.clone()));
        context_info_of(state, runtime, &id).ok_or_else(|| "上下文信息缺失".to_string())
    })
}

pub(crate) fn context_info_from(
    registry: &ContextRegistry,
    runtime: &Runtime,
    id: &str,
) -> Option<ContextInfo> {
    let meta = registry.meta.get(id)?.clone();
    let store = runtime.context_store_by_id(id);
    let icon_root = registry.icon_root(id);
    Some(ContextInfo {
        id: meta.id,
        name: meta.name,
        created_at: meta.created_at,
        game_version: meta.game_version,
        mods: meta.mods,
        loaded: store.is_some(),
        groups: store
            .map(|store| {
                store
                    .groups
                    .iter()
                    .map(|(group, records)| GroupCount {
                        name: format!("{group:?}"),
                        count: records.len(),
                    })
                    .collect()
            })
            .unwrap_or_default(),
        icon_root: icon_root
            .is_dir()
            .then(|| icon_root.to_string_lossy().to_string()),
        active: runtime.active_context() == Some(id),
    })
}

pub(crate) fn context_info_of(
    state: &AppState,
    runtime: &Runtime,
    id: &str,
) -> Option<ContextInfo> {
    let registry = state.contexts.lock().ok()?;
    context_info_from(&registry, runtime, id)
}

/// 构建上下文列表。调用方若已持有 runtime 锁，请用
/// [`context_list_with`]（避免 std Mutex 不可重入导致死锁）。
pub(crate) fn context_list(state: &AppState) -> ContextList {
    let runtime = state.runtime.lock().ok();
    let Some(runtime) = runtime.as_ref() else {
        return ContextList {
            active: None,
            contexts: Vec::new(),
        };
    };
    context_list_with(runtime, state)
}

/// 是否有项目绑定到该上下文（删除前的引用检查）。
///
/// 抽成纯函数是为了可单测：GUI 命令与消息层共用同一条守卫，避免 agent 走
/// dispatch 时绕过「先解除关联」的限制。
pub(crate) fn context_referenced(document: &AppDocument, id: &str) -> bool {
    document
        .projects
        .iter()
        .any(|project| project.context_id.as_deref() == Some(id))
}

pub(crate) fn context_list_with(runtime: &Runtime, state: &AppState) -> ContextList {
    let registry = state.contexts.lock().ok();
    let Some(registry) = registry.as_ref() else {
        return ContextList {
            active: None,
            contexts: Vec::new(),
        };
    };
    let active = runtime.active_context().map(str::to_string);
    let mut contexts: Vec<ContextInfo> = registry
        .meta
        .keys()
        .filter_map(|id| context_info_from(registry, runtime, id))
        .collect();
    contexts.sort_by_key(|x| std::cmp::Reverse(x.created_at));
    ContextList { active, contexts }
}

/// 调用方持有 runtime 锁时传 `Some(runtime)`，否则传 `None`。
pub(crate) fn emit_contexts_changed(
    host: &Arc<dyn Host>,
    state: &AppState,
    runtime: Option<&Runtime>,
) {
    let list = match runtime {
        Some(runtime) => context_list_with(runtime, state),
        None => context_list(state),
    };
    emit(host, "contexts-changed", list);
}

// ── Game export (executable) ──────────────────────────────────────

pub(crate) fn game_export_dir(host: &Arc<dyn Host>) -> Result<PathBuf, String> {
    let dir = host.app_data_dir().join("game-export");
    std::fs::create_dir_all(&dir).map_err(|error| error.to_string())?;
    Ok(dir)
}

pub(crate) fn run_game(
    exe: &Path,
    config: &Path,
    args: &[&str],
    extra: &[String],
) -> Result<(), String> {
    let mut command = std::process::Command::new(exe);
    command.args(args).arg("--config").arg(config);
    if !extra.is_empty() {
        command.args(extra);
    }
    let status = command
        .status()
        .map_err(|error| format!("启动游戏失败: {error}"))?;
    if !status.success() {
        return Err("游戏导出命令失败".to_string());
    }
    Ok(())
}

/// 跑游戏导出并读回产物（纯 IO + 子进程，**不碰 runtime / registry 锁**）。
///
/// 返回 `(name, source, dump 原始字节, locale 字节, 图标源目录)`；图标源为
/// `None` 表示本次没导出贴图（无头/无图形环境），上下文照常可用、只是没图标。
/// 一次游戏导出的产物：dump 字节、翻译、图标来源，以及**要记进上下文元数据**的
/// 游戏版本与启用 mod（路径不进元数据）。
pub(crate) struct GameExport {
    name: String,
    game_version: Option<String>,
    mods: Vec<ModEntry>,
    raw: Vec<u8>,
    locale_raw: Option<Vec<u8>>,
    icon: IconSource,
}

/// 从可执行文件路径推断游戏的 **data 目录**（`read-data` 要指向它本身，
/// 与 Factorio 默认的 `__PATH__executable__/../../data` 一致）。
///
/// 覆盖常见布局：`<root>/bin/x64/factorio(.exe)`、`<root>/bin/factorio`、
/// `<root>/factorio`。找不到 `data/` 目录时返回 `None`（不写 `read-data`，
/// 让游戏按自己的默认逻辑找数据）。
pub(crate) fn factorio_data_dir(exe: &Path) -> Option<PathBuf> {
    let mut dir = exe.parent()?;
    if dir
        .file_name()
        .is_some_and(|name| name.eq_ignore_ascii_case("x64"))
    {
        dir = dir.parent()?;
    }
    if dir
        .file_name()
        .is_some_and(|name| name.eq_ignore_ascii_case("bin"))
    {
        dir = dir.parent()?;
    }
    let data = dir.join("data");
    data.is_dir().then_some(data)
}

pub(crate) fn export_game_context(
    host: &Arc<dyn Host>,
    executable_path: &str,
    mod_dir: Option<&str>,
) -> Result<GameExport, String> {
    let exe = PathBuf::from(executable_path);
    if !exe.is_file() {
        return Err(format!("游戏可执行文件不存在: {executable_path}"));
    }
    let export = game_export_dir(host)?;
    let config = export.join("config.ini");
    // `read-data` 指向游戏的 data 目录本身（与 Factorio 默认的
    // `__PATH__executable__/../../data` 一致）；否则游戏会去默认路径
    // （Linux 下常见 `/usr/share/factorio`）找数据包而失败。找不到就省略。
    let mut config_text = format!("[path]\nwrite-data={}\n", export.to_string_lossy());
    if let Some(data) = factorio_data_dir(&exe) {
        config_text.push_str(&format!("read-data={}\n", data.to_string_lossy()));
    }
    config_text.push_str("[general]\nlocale=zh-CN\n");
    std::fs::write(&config, config_text).map_err(|error| error.to_string())?;

    // mod 目录：**用户不给就表示不加载 mod**（我们给游戏写了自己的 `config.ini`，游戏不会
    // 去它的用户数据目录找 mod，只会读原版 + DLC 内容）——所以这里**不推导、不猜**
    // `<游戏>/mods`。给了就显式传给游戏，保证「dump 里加载的 mod」与「我们解析图标、记
    // 元数据用的目录」是同一个。
    let mod_dir: Option<PathBuf> = mod_dir.map(PathBuf::from);
    if let Some(dir) = &mod_dir {
        eprintln!("本次导出使用 mod 目录：{}", dir.display());
    }
    let extra: Vec<String> = match &mod_dir {
        Some(dir) => vec![
            "--mod-directory".to_string(),
            dir.to_string_lossy().to_string(),
        ],
        None => Vec::new(),
    };

    run_game(&exe, &config, &["--dump-data"], &extra)?;
    run_game(&exe, &config, &["--dump-prototype-locale"], &extra)?;
    // **不再调用 `--dump-icon-sprites`**：Steam 版那一步会弹「是否启动游戏」的确认，
    // 自动流程会被打断。图标改为在注册阶段用 dump 里的 IconData 自己渲染
    // （见 `render_icons_into` / `metatorio-icons`）。
    // 图标是 best-effort：渲染失败照常注册上下文，只是没有图标。

    let script_output = export.join("script-output");
    let dump_path = script_output.join("data-raw-dump.json");
    if !dump_path.exists() {
        return Err(format!(
            "未找到导出数据: {}（请确认游戏已正确执行导出）",
            dump_path.display()
        ));
    }
    let raw = std::fs::read(&dump_path).map_err(|error| error.to_string())?;
    let name = mod_dir
        .as_ref()
        .and_then(|dir| dir.file_name())
        .and_then(|name| name.to_str())
        .map(str::to_string)
        .unwrap_or_else(|| "vanilla".to_string());
    // 元数据只记「游戏版本 + 导出时启用的 mod（名字 + 版本）」：**路径不记**
    // ——它只在导出这一刻有用（图标当场就渲染好了），存下来换机器/换目录只会误导。
    let game_version = game_version_of(&exe);
    let mods = enabled_mods(mod_dir.as_deref());
    // 图标来源：从可执行文件路径推出游戏根目录（`<游戏>/bin/x64/factorio.exe` →
    // `<游戏>`，里面找 `data/base`），mod 目录用上面定下来的那个。
    // 推不出游戏根目录就老实说「这个上下文没有图标」。
    let icon = match metatorio_icons::sources::game_root_from_exe(&exe) {
        Some(game_root) => IconSource::Render {
            game_root,
            mod_dir: mod_dir.clone(),
        },
        None => {
            eprintln!("无法从 {} 推断游戏根目录，本次不渲染图标", exe.display());
            IconSource::None
        }
    };
    // 翻译：`--dump-prototype-locale` 在 script-output 下写出多个
    // `{category}-locale.json`（item/recipe/entity/…），逐类合并。
    let locale_raw = {
        let map = collect_locale_map(&script_output);
        if map.is_empty() {
            None
        } else {
            serde_json::to_vec(&map).ok()
        }
    };
    Ok(GameExport {
        name,
        game_version,
        mods,
        raw,
        locale_raw,
        icon,
    })
}

/// 跑一次 `factorio --version` 拿版本号（`Version: 2.1.17 (build …)` 的第一行）。
///
/// 拿不到就返回 `None`——**不猜**（不写进上下文，UI 显示「版本未知」）。
pub(crate) fn game_version_of(exe: &Path) -> Option<String> {
    let output = std::process::Command::new(exe)
        .arg("--version")
        .output()
        .ok()?;
    let text = String::from_utf8_lossy(&output.stdout);
    let line = text.lines().next()?.trim();
    let version = line
        .strip_prefix("Version:")
        .map(str::trim)
        .and_then(|rest| rest.split_whitespace().next())?;
    (!version.is_empty()).then(|| version.to_string())
}

/// 导出时**启用**的 mod（名字 + 版本，不含 `base`）。
///
/// 启用名单读 `<mod 目录>/mod-list.json`；版本取**游戏实际会加载的那份文件**的版本
/// （`loaded_mods` 已经按 Factorio 的约定挑过：目录名必须是 id 且 `info.json` 直接在里面、
/// zip 文件名必须带版本号、同名多版本取 mod-list 锁定的那个、否则取最新）。
/// `mod_dir = None` 表示**这次导出不加载 mod**（原版 + DLC）→ 空表，**不去猜** `<游戏>/mods`。
/// `mod-list.json` 读不到 → 也空表（不知道哪些启用，不猜）。
pub(crate) fn enabled_mods(mod_dir: Option<&Path>) -> Vec<ModEntry> {
    let Some(dir) = mod_dir else {
        return Vec::new();
    };
    let enabled: std::collections::HashSet<String> = metatorio_icons::read_mod_list(dir)
        .into_iter()
        .filter(|entry| entry.enabled)
        .map(|entry| entry.name)
        .collect();
    if enabled.is_empty() {
        return Vec::new();
    }
    let Ok(mods) = metatorio_icons::loaded_mods(dir) else {
        return Vec::new();
    };
    mods.into_iter()
        .filter(|file| file.name != "base" && enabled.contains(&file.name))
        .map(|file| ModEntry {
            version: file.version.unwrap_or_default(),
            name: file.name,
        })
        .collect()
}

/// 导出 → 注册 → 锁外载入 → 激活。
pub(crate) async fn load_game_context_and_activate(
    host: &Arc<dyn Host>,
    state: &AppState,
    executable_path: &str,
    mod_dir: Option<&str>,
) -> Result<ContextInfo, String> {
    let export_host = host.clone();
    let executable = executable_path.to_string();
    let mods = mod_dir.map(str::to_string);
    let export = tokio::task::spawn_blocking(move || {
        export_game_context(&export_host, &executable, mods.as_deref())
    })
    .await
    .map_err(|error| error.to_string())??;
    let GameExport {
        name,
        game_version,
        mods,
        raw,
        locale_raw,
        icon,
    } = export;
    register_context_and_activate(
        state,
        name,
        game_version,
        mods,
        &raw,
        locale_raw.as_deref(),
        icon,
    )
    .await
}

// ── Commands ──────────────────────────────────────────────────────

/// 激活指定上下文（按需从缓存加载其数据仓库）并广播变更。
///
/// GUI 命令与消息层（`ApplicationAction::SetActiveContext`）共用：上下文的
/// 注册表/缓存只有 app 层能碰，把它做成单一实现，避免「GUI 能切、agent 不能」
/// 或两条路径行为漂移。
pub(crate) async fn activate_context(
    host: &Arc<dyn Host>,
    id: Option<String>,
) -> Result<ContextList, String> {
    let state = host.state();
    if let Some(id) = &id {
        // 读盘解析在锁外完成，只在最后短暂上锁装入。
        ensure_context_loaded_offlock(state, id).await?;
    }
    let list = with_runtime(state, |runtime| {
        runtime.set_active_context(id.clone());
        Ok(context_list_with(runtime, state))
    })?;
    emit_contexts_changed(host, state, None);
    Ok(list)
}

/// 重命名已注册的上下文（只改显示名；写 manifest 在阻塞线程上）。
pub(crate) async fn rename_registered_context(
    host: &Arc<dyn Host>,
    id: String,
    name: String,
) -> Result<ContextList, String> {
    let host = host.clone();
    tokio::task::spawn_blocking(move || {
        let state = host.state();
        let name = name.trim().to_string();
        if name.is_empty() {
            return Err("名称不能为空".to_string());
        }
        {
            let mut registry = state
                .contexts
                .lock()
                .map_err(|_| "contexts 锁损坏".to_string())?;
            registry
                .rename(&id, name)
                .ok_or_else(|| format!("上下文 {id} 不存在"))?;
        }
        emit_contexts_changed(&host, state, None);
        Ok(context_list(state))
    })
    .await
    .map_err(|error| error.to_string())?
}

/// 删除已注册的上下文：被任何项目引用时拒绝（提示先解除关联），否则清磁盘
/// 缓存并在有 store 时一并卸载。
pub(crate) async fn delete_registered_context(
    host: &Arc<dyn Host>,
    id: String,
) -> Result<ContextList, String> {
    let host = host.clone();
    tokio::task::spawn_blocking(move || {
        let state = host.state();
        {
            let runtime = state
                .runtime
                .lock()
                .map_err(|_| "runtime 锁已损坏（poisoned）".to_string())?;
            if context_referenced(&runtime.state.document, &id) {
                return Err("有项目正在引用该上下文，请先解除关联".to_string());
            }
        }
        {
            let mut registry = state
                .contexts
                .lock()
                .map_err(|_| "contexts 锁损坏".to_string())?;
            registry.remove(&id);
        }
        let mut runtime = state
            .runtime
            .lock()
            .map_err(|_| "runtime 锁已损坏（poisoned）".to_string())?;
        runtime.remove_context(&id);
        emit_contexts_changed(&host, state, Some(&runtime));
        Ok(context_list_with(&runtime, state))
    })
    .await
    .map_err(|error| error.to_string())?
}

/// 匹配用的归一化：小写 + 去掉分隔符（连字符/下划线/空白，含全角与 Unicode 破折号）。
///
/// 名字里的分隔符几乎不可预测——同一个原型会被写成 `processing-unit`、
/// `processing_unit`、`processing unit`，中文 mod 名里也常夹空格。因此**只对
/// 比较用的字符串**去掉这些字符；返回给调用方的 `name` / `localized_name`
/// 仍是原型原名（要拿它去 dispatch）。
pub(crate) fn normalize_for_match(value: &str) -> String {
    crate::rich_text::plain_text(value)
        .chars()
        .map(|ch| {
            if ('\u{ff01}'..='\u{ff5e}').contains(&ch) {
                char::from_u32(ch as u32 - 0xfee0).unwrap()
            } else {
                ch
            }
        })
        .flat_map(char::to_lowercase)
        .filter(|ch| !is_separator(*ch))
        .collect()
}

pub(crate) fn is_separator(ch: char) -> bool {
    ch.is_whitespace()
        || matches!(
            ch,
            '-' | '_' | '\u{2010}'
                ..='\u{2015}' // 各种 Unicode 连字符/破折号
                | '\u{2212}'               // 减号
                | '\u{ff0d}'               // 全角连字符
                | '\u{ff3f}' // 全角下划线
                | '\u{00ad}' | '\u{200b}'..='\u{200d}' | '\u{2060}' | '\u{feff}'
        )
}

fn catalog_label_map(entries: &[IndexEntry]) -> HashMap<(&str, &str), &str> {
    entries
        .iter()
        .map(|entry| {
            (
                (entry.kind.as_str(), entry.name.as_str()),
                entry.localized_name.as_str(),
            )
        })
        .collect()
}

fn normalized_catalog_label(value: &str, labels: &HashMap<(&str, &str), &str>) -> String {
    normalize_for_match(&crate::rich_text::plain_text_with(value, |kind, name| {
        let kind = if kind == "space-location" {
            "planet"
        } else {
            kind
        };
        labels
            .get(&(kind, name))
            .filter(|label| !label.is_empty())
            .map(|label| crate::rich_text::plain_text(label))
    }))
}

/// typo 桶的 kind 优先级：口述一个名字时最可能指的是**物品/插件**，其次是流体，
/// 再是配方，最后才是机器/科技/星球这类概念。
///
/// 只用于给错拼候选排序：同一个名字跨多个原型组时，让 `typo_suggestion` 落在最
/// 可能的那个组上（否则可能给出 `kind: technology` 这种突兀的默认），调用方仍可
/// 用 `kind` 参数或从 `typo` 列表里自选。
pub(crate) fn typo_kind_rank(kind: &str) -> u8 {
    match kind {
        "item" | "module" => 0,
        "fluid" => 1,
        "recipe" => 2,
        _ => 3,
    }
}

/// 打字错误的编辑距离（OSA：相邻字符换位算 1 步——这是最常见的手误，
/// 纯 Levenshtein 会把它算成 2，从而漏掉 `chemcial` 这类错拼）。
pub(crate) fn typo_distance(left: &[char], right: &[char]) -> usize {
    if left.is_empty() {
        return right.len();
    }
    if right.is_empty() {
        return left.len();
    }
    let mut prev2 = vec![0usize; right.len() + 1];
    let mut prev: Vec<usize> = (0..=right.len()).collect();
    let mut current = vec![0usize; right.len() + 1];
    for i in 1..=left.len() {
        current[0] = i;
        for j in 1..=right.len() {
            let cost = usize::from(left[i - 1] != right[j - 1]);
            let mut best = (prev[j] + 1)
                .min(current[j - 1] + 1)
                .min(prev[j - 1] + cost);
            if i > 1 && j > 1 && left[i - 1] == right[j - 2] && left[i - 2] == right[j - 1] {
                best = best.min(prev2[j - 2] + 1);
            }
            current[j] = best;
        }
        std::mem::swap(&mut prev2, &mut prev);
        std::mem::swap(&mut prev, &mut current);
    }
    prev[right.len()]
}

/// 一次名字查询的结果：精确命中 + 截断到 `limit` 的模糊命中 + 打字错误候选。
///
/// `partial_matched` 是模糊命中的**总数**（截断前），因此
/// `partial_matched > partial.len()` 即表示结果被截断。
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Clone, Default, Serialize)]
pub struct ResolvedQuery {
    pub exact: Vec<ResolvedName>,
    pub partial: Vec<ResolvedName>,
    pub partial_matched: usize,
    /// 打字错误候选（**仅在精确与模糊都为空时才计算**）：按编辑距离升序，
    /// 每条带 `distance`。
    pub typo: Vec<ResolvedName>,
    /// typo 命中的总数（截断前）。
    pub typo_matched: usize,
    /// 最佳（最小）编辑距离；没有 typo 命中时为 `None`。
    pub typo_best_distance: Option<usize>,
    /// 最佳距离上有多少**不同名字**。`1` = 名字唯一——即使同名跨 item/recipe
    /// 等多个原型组也不算歧义（与 `exact` 桶的约定一致：名字是确定的，kind 由
    /// 调用方按上下文选）；`> 1` = 有几个同样接近的名字，必须人工确认。
    pub typo_best_name_count: usize,
    /// 「高置信度结果」：**仅当最佳距离上只有一个不同名字时**给出该候选，否则 `None`。
    ///
    /// 这是刻意的：错拼命中一旦被当成确定答案，就会把错误原型名写进计划
    /// （校验能过、计划是错的），所以平局时宁可交回 `None` 让调用方问人。
    pub typo_suggestion: Option<ResolvedName>,
}

/// 解析一个「名字查询」：既接受原型 id（`iron-gear-wheel`），也接受玩家口述的
/// 本地化名（`铁齿轮`）。
///
/// - **精确命中**：归一化（小写 + 去掉 `-`/`_`/空白）后与原型名或本地化名完全
///   相同——`processing unit` / `processing_unit` / `PROCESSING-UNIT` 都等于
///   `processing-unit`。同一个名字在不同原型组里可能是多条（`speed-module`
///   同时是 item/recipe/technology），因此返回全部、不去重；
/// - **模糊命中**：按「本地化名前缀 → 原型名前缀 → 本地化名子串 → 原型名子串」
///   排序后取前 `limit` 条，用 `matched_by` 标注命中方式——口述名往往只记得
///   一半（「铁板」可能同时是 `铁板`/`铁棒`/`铁板条`）；
/// - **打字错误**：精确与模糊都为空时，才按编辑距离找近似候选（阈值随查询长度
///   收紧），并给出 `typo_best_distance` / `typo_margin` 作为置信证据。
///
/// 抽成纯函数是为了可单测：MCP 工具只负责取索引与序列化。求解结果里的 id 换成
/// 中文名（向群里汇报）与「口述名 → id」共用这一套匹配口径。
///
/// 打字错误的置信规则：只有「最佳编辑距离上只有一个候选」时才给
/// [`ResolvedQuery::typo_suggestion`]；平局时它是 `None`（宁可让人确认，也不能
/// 猜一个原型名——错误的名字能通过校验，却会让计划悄悄跑偏）。
pub(crate) fn resolve_index_entry(
    entries: &[IndexEntry],
    query: &str,
    limit: usize,
) -> ResolvedQuery {
    let needle = normalize_for_match(query);
    if needle.is_empty() {
        return ResolvedQuery::default();
    }
    let labels = catalog_label_map(entries);
    let needle_chars: Vec<char> = needle.chars().collect();
    let resolved =
        |entry: &IndexEntry, matched_by: &'static str, distance: Option<usize>| ResolvedName {
            kind: entry.kind.clone(),
            name: entry.name.clone(),
            localized_name: entry.localized_name.clone(),
            group: entry.group.clone(),
            matched_by,
            distance,
        };

    let mut exact = Vec::new();
    // (排序键, 本地化名长度, 名字)——后两者只为让结果稳定、可读。
    let mut partial: Vec<(u8, usize, ResolvedName)> = Vec::new();
    for entry in entries {
        let name = normalize_for_match(&entry.name);
        let localized = normalized_catalog_label(&entry.localized_name, &labels);
        if name == needle {
            exact.push(resolved(entry, "name-exact", None));
            continue;
        }
        if !localized.is_empty() && localized == needle {
            exact.push(resolved(entry, "localized-exact", None));
            continue;
        }
        let (rank, matched_by) = if !localized.is_empty() && localized.starts_with(&needle) {
            (0, "localized-prefix")
        } else if name.starts_with(&needle) {
            (1, "name-prefix")
        } else if !localized.is_empty() && localized.contains(&needle) {
            (2, "localized-contains")
        } else if name.contains(&needle) {
            (3, "name-contains")
        } else if normalize_for_match(&entry.localized_name).contains(&needle) {
            (2, "localized-contains") // Embedded prototype IDs remain searchable aliases.
        } else {
            continue;
        };
        partial.push((
            rank,
            localized.chars().count(),
            resolved(entry, matched_by, None),
        ));
    }
    partial.sort_by(|left, right| {
        left.0
            .cmp(&right.0)
            .then(left.1.cmp(&right.1))
            .then(left.2.name.cmp(&right.2.name))
    });
    let partial_matched = partial.len();
    let partial: Vec<ResolvedName> = partial
        .into_iter()
        .take(limit)
        .map(|(_, _, resolved)| resolved)
        .collect();

    // 打字错误只在「什么都没有」时才算：正常查询不会被近似结果干扰，扫描成本也
    // 只在真正可能用到时付出（外加长度预筛，避免对两万条原型逐个算距离）。
    // 排序键 = (编辑距离, kind 优先级, 本地化名长度) + 命中。
    let mut typo: Vec<((usize, u8, usize), ResolvedName)> = Vec::new();
    if exact.is_empty() && partial_matched == 0 {
        // 长度门槛按**字符**算，并且对非 ASCII（中日韩）放宽一格：`铁板` 只有两个
        // 字，却是一个完整的词，打错一个字（`铁版`）就该给候选。原来「3 个字符起」
        // 是拉丁中心口径——中文名永远拿不到错拼候选。
        let non_ascii = needle_chars.iter().any(|character| !character.is_ascii());
        let max_distance = match needle_chars.len() {
            0..=1 => 0, // 太短：任何两个名字都「差不多」，没有意义
            2 if non_ascii => 1,
            2 => 0, // ASCII 两个字母同样太短（`zz` 不该匹配一堆东西）
            3..=4 => 1,
            _ => 2,
        };
        if max_distance > 0 {
            for entry in entries {
                let name = normalize_for_match(&entry.name);
                let localized = normalized_catalog_label(&entry.localized_name, &labels);
                let mut best: Option<usize> = None;
                for candidate in [&name, &localized] {
                    // **按字符**比较长度，不能拿 `str::len()`（UTF-8 字节数）去比
                    // 字符数：`铁齿轮` 是 9 字节 / 3 字符，旧写法算出差距 6 > 阈值，
                    // 于是所有中文名在这里就被预筛掉了——错拼匹配对中文完全失效。
                    let chars = candidate.chars().count();
                    if candidate.is_empty() || chars.abs_diff(needle_chars.len()) > max_distance {
                        continue;
                    }
                    let chars: Vec<char> = candidate.chars().collect();
                    let distance = typo_distance(&needle_chars, &chars);
                    best = Some(best.map_or(distance, |current: usize| current.min(distance)));
                }
                if let Some(distance) = best
                    && distance <= max_distance
                {
                    typo.push((
                        (
                            distance,
                            typo_kind_rank(&entry.kind),
                            localized.chars().count(),
                        ),
                        resolved(entry, "typo", Some(distance)),
                    ));
                }
            }
            // 排序键 = (编辑距离, kind 优先级, 本地化名长度)，同键按名字稳定收尾。
            typo.sort_by(|left, right| left.0.cmp(&right.0).then(left.1.name.cmp(&right.1.name)));
        }
    }
    let typo_matched = typo.len();
    let typo_best_distance = typo.first().map(|((distance, _, _), _)| *distance);
    // 并列判定按**名字**去重：同一个名字出现在多个原型组（item/recipe/…）不算歧义
    // ——名字是确定的，调用方只需再按上下文选一个 kind（与 `exact` 桶一致）。
    let typo_best_name_count = typo_best_distance.map_or(0, |best| {
        let mut names: Vec<&str> = typo
            .iter()
            .filter(|((distance, _, _), _)| *distance == best)
            .map(|(_, resolved)| resolved.name.as_str())
            .collect();
        names.sort_unstable();
        names.dedup();
        names.len()
    });
    // 名字唯一才给高置信度建议；多个同样接近的名字（processing-unit-2 与 -3）返回 None。
    let typo_suggestion = if typo_best_name_count == 1 {
        typo.first().map(|(_, resolved)| resolved.clone())
    } else {
        None
    };
    let typo: Vec<ResolvedName> = typo
        .into_iter()
        .take(limit)
        .map(|(_, resolved)| resolved)
        .collect();

    ResolvedQuery {
        exact,
        partial,
        partial_matched,
        typo,
        typo_matched,
        typo_best_distance,
        typo_best_name_count,
        typo_suggestion,
    }
}

/// 过滤目录索引条目：`kind` 精确匹配（大小写不敏感），`name_contains` 与
/// `name`/`localized_name` 做子串比较——**同样走 [`normalize_for_match`]**，
/// 因此 `processing unit` 也能筛出 `processing-unit`。归一化在这里做，调用方
/// 直接传原始输入。供 MCP 的 `list_prototypes` 工具与测试共用。
pub(crate) fn filter_index_entries(
    entries: Vec<IndexEntry>,
    kind: Option<&str>,
    needle: Option<&str>,
) -> Vec<IndexEntry> {
    if needle.is_some_and(|value| !value.trim().is_empty() && normalize_for_match(value).is_empty())
    {
        return Vec::new();
    }
    let kind = kind
        .map(|kind| kind.trim().to_lowercase())
        .filter(|kind| !kind.is_empty());
    let needle = needle
        .map(normalize_for_match)
        .filter(|needle| !needle.is_empty());
    if needle.is_none() {
        return entries
            .into_iter()
            .filter(|entry| kind.as_deref().is_none_or(|kind| entry.kind == kind))
            .collect();
    }
    let labels = catalog_label_map(&entries);
    entries
        .iter()
        .filter(|entry| kind.as_deref().is_none_or(|kind| entry.kind == kind))
        .filter(|entry| match &needle {
            Some(needle) => {
                normalize_for_match(&entry.name).contains(needle)
                    || normalize_for_match(&entry.localized_name).contains(needle)
                    || normalized_catalog_label(&entry.localized_name, &labels).contains(needle)
            }
            None => true,
        })
        .cloned()
        .collect()
}

/// 解析「查询用的上下文 id」：显式给出优先，否则用当前激活上下文。
///
/// MCP 的只读工具（list_prototypes / suggest）因此不必让 agent 先 list_contexts
/// 再回填 id——省略参数就查它正在操作的那个上下文。
pub(crate) fn resolve_context_id(
    state: &AppState,
    requested: Option<&str>,
) -> Result<String, String> {
    if let Some(id) = requested.map(str::trim).filter(|id| !id.is_empty()) {
        return Ok(id.to_string());
    }
    with_runtime(state, |runtime| {
        runtime.active_context().map(str::to_string).ok_or_else(|| {
            "没有激活的游戏上下文：先在返回值里指定 context_id，或用 dispatch 的 set-active-context 选中一个"
                .to_string()
        })
    })
}

/// 全量目录索引（含 order fallback 排序）：GUI 的 `catalog_index` 命令与 MCP 的
/// `list_prototypes` 工具共用，避免两条路径的条目形状漂移。
pub(crate) async fn catalog_index_for(
    state: &AppState,
    context_id: &str,
) -> Result<CatalogIndex, String> {
    if context_id.is_empty() {
        return Ok(CatalogIndex {
            context_id: String::new(),
            qualities: Vec::new(),
            names: Default::default(),
            entries: Vec::new(),
        });
    }
    let store = context_store_arc(state, context_id).await?;
    let locale = locale_map_of(state, context_id);
    // 索引构建遍历全部原型：放到阻塞线程池，且不持 runtime 锁。
    let context_id = context_id.to_string();
    tokio::task::spawn_blocking(move || CatalogIndex {
        context_id: context_id.clone(),
        qualities: store.quality_order().to_vec(),
        names: auxiliary_names(&locale),
        entries: catalog_index_from_store(&store, &locale),
    })
    .await
    .map_err(|error| error.to_string())
}

/// 非目录条目的显示名称。严格保留 section，不能套用 entity/item 跨组回退。
pub(crate) fn auxiliary_names(
    locale: &HashMap<String, String>,
) -> std::collections::BTreeMap<String, String> {
    locale
        .iter()
        .filter(|(key, value)| {
            !value.is_empty()
                && key.split_once('/').is_some_and(|(section, _)| {
                    matches!(
                        section,
                        "item-group"
                            | "item-subgroup"
                            | "fuel-category"
                            | "module-category"
                            | "recipe-category"
                            | "resource-category"
                            | "surface-property"
                            | "airborne-pollutant"
                            | "space-location"
                            | "virtual-signal"
                    )
                })
        })
        .map(|(key, value)| (key.clone(), value.clone()))
        .collect()
}

/// 一条流（物品/流体）的候选机制建议：GUI 的 `suggest` 命令与 MCP 的 `suggest`
/// 工具共用。
pub(crate) async fn suggest_for(
    state: &AppState,
    context_id: &str,
    flow: DualVar,
) -> Result<Vec<Suggestion>, String> {
    if context_id.is_empty() {
        return Ok(Vec::new());
    }
    let store = context_store_arc(state, context_id).await?;
    tokio::task::spawn_blocking(move || suggest_for_flow(&store, flow))
        .await
        .map_err(|error| error.to_string())
}

/// 建议候选：给定一条流，列出能产出/消耗它的机制（配方/矿点/燃料/发电机）。
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Clone, Serialize)]
pub struct Suggestion {
    /// "recipe" | "resource" | "item-fuel" | "generator"
    pub kind: String,
    pub name: String,
    /// "producer" = 产出该流；"consumer" = 消耗该流（作为原料）。
    pub role: String,
}

/// [`mechanic_flow`] 命令与 MCP `get_planning_state {mechanic}` 的**共用实现**：
/// 两条路径必须给出同一份数（GUI 机制卡上显示的、和 agent 读到的不能是两套算法）。
pub(crate) async fn mechanic_flow_for(
    state: &AppState,
    project: ProjectId,
    factory: FactoryId,
    mechanic: MechanicId,
) -> Result<Vec<(DualVar, f64)>, String> {
    let snapshot = factory_snapshot(state, project, factory).await?;
    tokio::task::spawn_blocking(move || mechanic_flow_from_snapshot(&snapshot, mechanic))
        .await
        .map_err(|error| error.to_string())?
}

/// 展开一个机制的流（纯计算，不碰 runtime 锁；求解路径与它共用同一套上下文/环境设置）。
pub(crate) fn mechanic_flow_from_snapshot(
    snapshot: &metatorio_runtime::SolveSnapshot,
    mechanic: MechanicId,
) -> Result<Vec<(DualVar, f64)>, String> {
    let accessibility = snapshot.resolve_accessibility();
    let store = &snapshot.store;
    let factory_doc = &snapshot.factory_doc;
    let entry = factory_doc
        .mechanics
        .iter()
        .find(|entry| entry.id == mechanic)
        .ok_or("机制不存在")?;
    let mut game = metatorio_runtime::solve::make_game_state_with_accessibility(
        store,
        &snapshot.project_doc,
        &accessibility,
    );
    // 与求解路径一致：应用当前工厂的星球/地表环境（太阳能系数、昼夜周期）。
    metatorio_runtime::solve::apply_environment_to_game_state(
        store,
        &mut game,
        factory_doc.settings.planet.as_deref(),
        factory_doc.settings.surface.as_deref(),
    );
    let context = metatorio_core::Context::new(store, &game);
    let expansion =
        metatorio_core::expand::expand(std::iter::once((mechanic, &entry.mechanic)), &context);
    // 合并所有展开变量的流（同 config 的流体插值端求和）。
    let mut flow: metatorio_core::prim_var::Flow = Default::default();
    for variable in expansion.variables {
        for (key, value) in variable.flow {
            *flow.entry(key).or_insert(0.0) += value;
        }
    }
    Ok(flow.into_iter().filter(|(_, v)| v.abs() > 1e-12).collect())
}

/// 生成候选机制（与 suggest 命令共用；AutoPlan 也用它）。
///
/// 对物品/流体同时收集：
/// - producer：产出该流的配方 / 产出矿点
/// - consumer：把该流作为原料的配方
///
/// 其余能量类流沿用旧逻辑（只列生产者）。
pub(crate) fn suggest_for_flow(store: &PrototypeStore, flow: DualVar) -> Vec<Suggestion> {
    let mut out = Vec::new();
    let mut push = |kind: &str, name: &str, role: &str| {
        out.push(Suggestion {
            kind: kind.to_string(),
            name: name.to_string(),
            role: role.to_string(),
        });
    };
    match flow {
        DualVar::VirtualScience(name) => push("virtual-science", &name, "producer"),
        DualVar::Item(item) => {
            let target = item.id.as_str();
            for record in store.group(PrototypeGroup::Recipe) {
                let Some(recipe) = record.component::<RecipeComponent>() else {
                    continue;
                };
                if recipe
                    .results
                    .iter()
                    .any(|product| matches!(product, Product::Item(p) if p.name == target))
                {
                    push("recipe", &record.name, "producer");
                }
                if recipe
                    .ingredients
                    .iter()
                    .any(|ingredient| matches!(ingredient, Ingredient::Item(p) if p.name == target))
                {
                    push("recipe", &record.name, "consumer");
                }
            }
            for record in store.group(PrototypeGroup::Entity) {
                if record.type_ != "resource" {
                    continue;
                }
                let Some(minable) = record
                    .component::<EntityComponent>()
                    .and_then(|entity| entity.minable())
                else {
                    continue;
                };
                let yields_item = minable.result.as_deref() == Some(target)
                    || minable
                        .results
                        .iter()
                        .any(|product| matches!(product, Product::Item(p) if p.name == target));
                if yields_item {
                    push("resource", &record.name, "producer");
                }
            }
        }
        DualVar::Fluid { name, .. } => {
            for record in store.group(PrototypeGroup::Entity) {
                if let Some(r) = record.component::<FusionReactorComponent>() {
                    if r.output_fluid_box.filter.as_deref() == Some(name.as_str()) {
                        push("fusion-reactor", &record.name, "producer");
                    }
                    if r.input_fluid_box.filter.as_deref() == Some(name.as_str()) {
                        push("fusion-reactor", &record.name, "consumer");
                    }
                }
                if let Some(g) = record.component::<FusionGeneratorComponent>() {
                    if g.output_fluid_box.filter.as_deref() == Some(name.as_str()) {
                        push("fusion-generator", &record.name, "producer");
                    }
                    if g.input_fluid_box.filter.as_deref() == Some(name.as_str()) {
                        push("fusion-generator", &record.name, "consumer");
                    }
                }
            }
            for record in store.group(PrototypeGroup::Recipe) {
                let Some(recipe) = record.component::<RecipeComponent>() else {
                    continue;
                };
                if recipe
                    .results
                    .iter()
                    .any(|product| matches!(product, Product::Fluid(p) if p.name == *name))
                {
                    push("recipe", &record.name, "producer");
                }
                if recipe
                    .ingredients
                    .iter()
                    .any(|ingredient| matches!(ingredient, Ingredient::Fluid(p) if p.name == *name))
                {
                    push("recipe", &record.name, "consumer");
                }
            }
        }
        DualVar::Electricity => {
            for record in store.group(PrototypeGroup::Entity) {
                if record.has("FusionGeneratorComponent") {
                    push("fusion-generator", &record.name, "producer");
                }
                if record.has("GeneratorComponent") || record.has("BurnerGeneratorComponent") {
                    push("generator", &record.name, "producer");
                }
            }
        }
        DualVar::ItemFuel { category, .. } | DualVar::ItemFuelSupply { category, .. } => {
            for record in store.group(PrototypeGroup::Item) {
                let Some(item) = record.component::<ItemComponent>() else {
                    continue;
                };
                if item.fuel_value().amount > 0.0
                    && category
                        .iter()
                        .any(|candidate| item.fuel_categories.contains(candidate))
                {
                    push("item-fuel", &record.name, "producer");
                }
            }
        }
        _ => {}
    }
    out
}

/// 科技的最低等级：名字以 `-<number>` 结尾时取该数字（Factorio 规则），
/// 否则为 0（非升级档科技）。
pub(crate) fn technology_base_level(name: &str) -> u32 {
    name.rsplit_once('-')
        .and_then(|(_, suffix)| suffix.parse::<u32>().ok())
        .unwrap_or(0)
}

/// 科技等级上限 → 前端 `Option<u32>`。
/// - `None`：无限科技（无上限）。
/// - `Some(n)`：有效上限 n。
///
/// max_level 未显式声明时默认等于该科技的最低等级（自身），即单次研究。
pub(crate) fn technology_max_level_value(tech: &TechnologyComponent, name: &str) -> Option<u32> {
    match tech.max_level {
        Some(TechnologyMaxLevel::Infinite) => None,
        Some(TechnologyMaxLevel::U32(level)) => Some(level),
        None => Some(technology_base_level(name)),
    }
}

/// 能量源类型字符串（electric/burner/fluid/heat/void）；前端据此决定是否显示燃料。
pub(crate) fn energy_source_kind(source: &metatorio_data::types::EnergySource) -> &'static str {
    match source {
        metatorio_data::types::EnergySource::Electric(_) => "electric",
        metatorio_data::types::EnergySource::Burner(_) => "burner",
        metatorio_data::types::EnergySource::Fluid(_) => "fluid",
        metatorio_data::types::EnergySource::Heat(_) => "heat",
        metatorio_data::types::EnergySource::Void => "void",
    }
}

/// Burner 能量源的燃料类别；非 burner 能量源返回空。供前端燃料选择筛选
/// burner 能量源的燃料类别（配合 getDetail 返回）。
pub(crate) fn burner_fuel_categories_of(
    source: &metatorio_data::types::EnergySource,
) -> Vec<String> {
    match source {
        metatorio_data::types::EnergySource::Burner(burner) => burner.fuel_categories.clone(),
        _ => Vec::new(),
    }
}

/// 流体能量源是否"烧燃料"（burns_fluid）：为 true 时该机器的出力只取决于流体的
/// 热值、与温度无关，前端据此**隐藏"燃料温度"输入框**（那个温度只在
/// burns_fluid = false、即利用流体热时才有意义）。非流体能量源返回 None。
pub(crate) fn fluid_burns_fluid_of(source: &metatorio_data::types::EnergySource) -> Option<bool> {
    match source {
        metatorio_data::types::EnergySource::Fluid(fluid) => {
            Some(fluid.burns_fluid.unwrap_or(false))
        }
        _ => None,
    }
}

pub(crate) fn catalog_index_from_store(
    store: &PrototypeStore,
    locale: &HashMap<String, String>,
) -> Vec<IndexEntry> {
    let mut out: Vec<IndexEntry> = Vec::new();
    // 有 order_info 的组：大组 → 小组 → 条目（recipe/entity fallback 已在
    // order_info 中生效）
    let ordered = [
        ("item", PrototypeGroup::Item, "item"),
        ("fluid", PrototypeGroup::Fluid, "fluid"),
        ("recipe", PrototypeGroup::Recipe, "recipe"),
        ("technology", PrototypeGroup::Technology, "technology"),
        ("planet", PrototypeGroup::Planet, "planet"),
        ("surface", PrototypeGroup::Surface, "surface"),
    ];
    for (kind, group, icon_type) in ordered {
        let Some(order) = store.order_info().get(&group) else {
            continue;
        };
        for (big, subgroups) in order {
            for (sub, names) in subgroups {
                for name in names {
                    let categories = if kind == "recipe" {
                        store
                            .get(PrototypeGroup::Recipe, name)
                            .and_then(|record| record.component::<RecipeComponent>())
                            .map(effective_recipe_categories)
                            .unwrap_or_default()
                    } else if kind == "item" {
                        item_tags(store, name)
                    } else if kind == "fluid" {
                        fluid_tags(store, name)
                    } else {
                        Vec::new()
                    };
                    let (fuel_categories, fuel_value_j) = if kind == "item" {
                        item_fuel_info(store, name)
                    } else if kind == "fluid" {
                        fluid_fuel_info(store, name)
                    } else {
                        (Vec::new(), None)
                    };
                    let technology_max_level = if kind == "technology" {
                        store
                            .get(PrototypeGroup::Technology, name)
                            .and_then(|record| record.component::<TechnologyComponent>())
                            .and_then(|tech| technology_max_level_value(tech, name))
                    } else {
                        None
                    };
                    let technology_base_level = if kind == "technology" {
                        technology_base_level(name)
                    } else {
                        0
                    };
                    out.push(IndexEntry {
                        kind: kind.to_string(),
                        name: name.clone(),
                        localized_name: localized_name(locale, kind, name),
                        group: big.clone(),
                        subgroup: sub.clone(),
                        icon_type: icon_type.to_string(),
                        categories,
                        fuel_categories,
                        fuel_value_j,
                        technology_max_level,
                        technology_base_level,
                        ..Default::default()
                    });
                }
            }
        }
    }

    // 实体类：Entity 的 order_info（含 fallback）里按组件过滤
    let entity_kinds = [
        ("machine", &["CraftingMachineComponent"][..], true),
        ("mining-machine", &["MiningDrillComponent"][..], true),
        ("offshore-pump", &["OffshorePumpComponent"][..], false),
        (
            "generator",
            &["GeneratorComponent", "BurnerGeneratorComponent"][..],
            true,
        ),
        ("boiler", &["BoilerComponent"][..], true),
        ("reactor", &["ReactorComponent"][..], true),
        ("fusion-reactor", &["FusionReactorComponent"][..], false),
        ("fusion-generator", &["FusionGeneratorComponent"][..], false),
        ("solar-panel", &["SolarPanelComponent"][..], false),
        ("accumulator", &["AccumulatorComponent"][..], false),
        ("beacon", &["BeaconComponent"][..], true),
        ("entity", &["EntityComponent"][..], false),
    ];
    for (kind, components, want_slots) in entity_kinds {
        let Some(order) = store.order_info().get(&PrototypeGroup::Entity) else {
            continue;
        };
        for (big, subgroups) in order {
            for (sub, names) in subgroups {
                for name in names {
                    let Some(record) = store.get(PrototypeGroup::Entity, name) else {
                        continue;
                    };
                    if !components.iter().any(|component| record.has(component)) {
                        continue;
                    }
                    let slots = if want_slots {
                        record
                            .component::<CraftingMachineComponent>()
                            .and_then(|machine| machine.module_slots)
                    } else {
                        None
                    };
                    let categories = match kind {
                        "machine" => record
                            .component::<CraftingMachineComponent>()
                            .map(|machine| machine.crafting_categories.clone())
                            .unwrap_or_default(),
                        "mining-machine" => record
                            .component::<MiningDrillComponent>()
                            .map(|drill| drill.resource_categories.clone())
                            .unwrap_or_default(),
                        _ => Vec::new(),
                    };
                    out.push(IndexEntry {
                        supports_fluid_input: record
                            .component::<CraftingMachineComponent>()
                            .is_some_and(CraftingMachineComponent::supports_fluid_input),
                        kind: kind.to_string(),
                        name: name.clone(),
                        localized_name: localized_name(locale, kind, name),
                        group: big.clone(),
                        subgroup: sub.clone(),
                        icon_type: "entity".to_string(),
                        module_slots: slots,
                        categories,
                        ..Default::default()
                    });
                }
            }
        }
    }

    // tile：地格机制（TileExtract / TileDispose）的选择器用。
    // 能力随索引一起下发；前端按用途过滤，不为每块地格发送详情请求。
    for record in store.group(PrototypeGroup::Tile) {
        out.push(IndexEntry {
            tile: metatorio_core::planet::tile_capabilities(store, &record.name),
            kind: "tile".to_string(),
            name: record.name.clone(),
            localized_name: localized_name(locale, "tile", &record.name),
            icon_type: "tile".to_string(),
            ..Default::default()
        });
    }

    // module：Item order_info 过滤 ModuleComponent
    if let Some(order) = store.order_info().get(&PrototypeGroup::Item) {
        for (big, subgroups) in order {
            for (sub, names) in subgroups {
                for name in names {
                    let Some(record) = store.get(PrototypeGroup::Item, name) else {
                        continue;
                    };
                    let Some(module) = record.component::<ModuleComponent>() else {
                        continue;
                    };
                    out.push(IndexEntry {
                        kind: "module".to_string(),
                        name: name.clone(),
                        localized_name: localized_name(locale, "module", name),
                        group: big.clone(),
                        subgroup: sub.clone(),
                        icon_type: "item".to_string(),
                        categories: if module.category.is_empty() {
                            Vec::new()
                        } else {
                            vec![module.category.clone()]
                        },
                        ..Default::default()
                    });
                }
            }
        }
    }

    // resource：Entity order_info 过滤 type_ == "resource"
    if let Some(order) = store.order_info().get(&PrototypeGroup::Entity) {
        for (big, subgroups) in order {
            for (sub, names) in subgroups {
                for name in names {
                    let Some(record) = store.get(PrototypeGroup::Entity, name) else {
                        continue;
                    };
                    if record.type_ != "resource" {
                        continue;
                    }
                    let categories = record
                        .component::<ResourceEntityComponent>()
                        .map(|resource| vec![effective_resource_category(resource)])
                        .unwrap_or_default();
                    out.push(IndexEntry {
                        kind: "resource".to_string(),
                        name: name.clone(),
                        localized_name: localized_name(locale, "resource", name),
                        group: big.clone(),
                        subgroup: sub.clone(),
                        icon_type: "entity".to_string(),
                        categories,
                        ..Default::default()
                    });
                }
            }
        }
    }

    // quality
    for name in store.quality_order() {
        out.push(IndexEntry {
            kind: "quality".to_string(),
            name: name.clone(),
            localized_name: localized_name(locale, "quality", name),
            group: "quality".to_string(),
            icon_type: "quality".to_string(),
            ..Default::default()
        });
    }

    out
}

pub(crate) fn ingredient_flow(ingredient: &metatorio_data::types::Ingredient) -> FlowAmount {
    use metatorio_data::types::Ingredient;
    match ingredient {
        Ingredient::Item(item) => FlowAmount {
            kind: "item".to_string(),
            name: item.name.clone(),
            amount: f64::from(item.amount),
            quality_min: item.quality_min.clone(),
            quality_max: item.quality_max.clone(),
            quality_change: (item.quality_change != 0).then_some(i32::from(item.quality_change)),
            ..Default::default()
        },
        Ingredient::Fluid(fluid) => FlowAmount {
            kind: "fluid".to_string(),
            name: fluid.name.clone(),
            amount: fluid.amount,
            temperature: fluid.temperature,
            min_temperature: fluid.minimum_temperature,
            max_temperature: fluid.maximum_temperature,
            ..Default::default()
        },
    }
}

pub(crate) fn product_flow(product: &metatorio_data::types::Product) -> FlowAmount {
    use metatorio_data::types::{Product, Production};
    match product {
        Product::Item(item) => {
            let Production { base, productivity } = item.normalized_output();
            FlowAmount {
                kind: "item".to_string(),
                name: item.name.clone(),
                amount: base,
                probability: effective_probability(
                    item.probability_info.independent_probability,
                    item.probability_info.shared_probability.min,
                    item.probability_info.shared_probability.max,
                ),
                amount_min: item.amount_min.map(f64::from),
                amount_max: item.amount_max.map(f64::from),
                productivity,
                quality_min: item.quality_min.clone(),
                quality_max: item.quality_max.clone(),
                quality_change: (item.quality_change != 0)
                    .then_some(i32::from(item.quality_change)),
                ..Default::default()
            }
        }
        Product::Fluid(fluid) => {
            let Production { base, productivity } = fluid.normalized_output();
            FlowAmount {
                kind: "fluid".to_string(),
                name: fluid.name.clone(),
                amount: base,
                probability: effective_probability(
                    fluid.probability_info.independent_probability,
                    fluid.probability_info.shared_probability.min,
                    fluid.probability_info.shared_probability.max,
                ),
                amount_min: fluid.amount_min,
                amount_max: fluid.amount_max,
                productivity,
                temperature: fluid.temperature,
                ..Default::default()
            }
        }
    }
}

/// 在阻塞线程池里以 `&mut Runtime` 执行一段逻辑（用于把重计算移出主线程）。
pub(crate) async fn run_blocking<T: Send + 'static>(
    host: &Arc<dyn Host>,
    f: impl FnOnce(&mut Runtime) -> Result<T, String> + Send + 'static,
) -> Result<T, String> {
    let host = host.clone();
    tokio::task::spawn_blocking(move || {
        let state = host.state();
        let mut runtime = state
            .runtime
            .lock()
            .map_err(|_| "runtime 锁已损坏（poisoned）".to_string())?;
        f(&mut runtime)
    })
    .await
    .map_err(|error| error.to_string())?
}

// ── Persistence ───────────────────────────────────────────────────

// ── Side effects ──────────────────────────────────────────────────

/// 机器变化后按槽位上限钳制插件数量（超出直接截断，经 reducer 落盘）。
pub(crate) fn clamp_modules(
    state: &AppState,
    runtime: &mut Runtime,
    project: ProjectId,
    factory: FactoryId,
    mechanic: MechanicId,
) -> Result<(), String> {
    clamp_modules_scoped(state, runtime, project, factory, mechanic, None)
}
pub(crate) fn clamp_modules_scoped(
    state: &AppState,
    runtime: &mut Runtime,
    project: ProjectId,
    factory: FactoryId,
    mechanic: MechanicId,
    universe: Option<metatorio_runtime::UniverseId>,
) -> Result<(), String> {
    let context_id = runtime
        .state
        .project(project)
        .map_err(|error| error.to_string())?
        .context_id
        .clone()
        .or_else(|| runtime.active_context().map(str::to_string));
    let Some(context_id) = context_id else {
        return Ok(());
    };
    ensure_context_loaded(state, runtime, &context_id)?;
    let store = runtime
        .context_arc_by_id(&context_id)
        .ok_or_else(|| "上下文未载入".to_string())?;

    let mechanism = if let Some(universe) = universe {
        let e = runtime
            .state
            .universe(project, universe)
            .map_err(|e| e.to_string())?
            .mechanics
            .iter()
            .find(|e| e.id == mechanic)
            .ok_or("机制不存在")?;
        let metatorio_core::LocatedMechanic::Local(local) = &e.mechanic else {
            return Ok(());
        };
        local.mechanic.clone()
    } else {
        runtime
            .state
            .factory(project, factory)
            .map_err(|e| e.to_string())?
            .mechanics
            .iter()
            .find(|e| e.id == mechanic)
            .ok_or("机制不存在")?
            .mechanic
            .clone()
    };

    // 只有配方/采矿机制带插件槽（`module_config`）；其余机制没有可钳制的插件。
    // 这里一次判定同时给出「哪种机制」，避免第二个 match 依赖此处的提前 return
    // 才能安全地把 `_` 当成 Mining。
    let (module_count, max, is_recipe) = match &mechanism {
        Mechanic::Recipe(recipe) => (
            recipe.module_config.modules.len(),
            effective_module_slots(&store, &recipe.machine.id, &recipe.machine.quality),
            true,
        ),
        Mechanic::Mining(mining) => (
            mining.module_config.modules.len(),
            effective_module_slots(&store, &mining.machine.id, &mining.machine.quality),
            false,
        ),
        _ => return Ok(()),
    };
    if module_count <= max {
        return Ok(());
    }
    let action = if is_recipe {
        MechanicAction::Recipe(RecipeMechanicAction::Module(ModuleAction::ClampModules {
            max,
        }))
    } else {
        MechanicAction::Mining(MiningMechanicAction::Module(ModuleAction::ClampModules {
            max,
        }))
    };
    runtime
        .dispatch_scoped_mechanic(
            universe,
            AppMessage::Factory {
                project,
                factory,
                action: FactoryAction::Mechanic { mechanic, action },
            },
        )
        .map_err(|error| error.to_string())?;
    Ok(())
}

pub(crate) fn emit<T: Serialize>(host: &Arc<dyn Host>, event: &str, payload: T) {
    let payload = serde_json::to_value(payload).unwrap_or(serde_json::Value::Null);
    host.emit(event, payload);
}

/// 在实体组里挑选一台机器：优先项目规划偏好的机器偏好，其次按给定
/// 排序分数（如 crafting_speed）取最优；都不满足返回 None。
pub(crate) fn pick_entity<
    F: Fn(&metatorio_data::store::PrototypeRecord) -> bool,
    S: Fn(&metatorio_data::store::PrototypeRecord) -> f64,
>(
    store: &PrototypeStore,
    prefs: &[IdWithQuality],
    matches: F,
    score: S,
) -> Option<String> {
    let mut candidates: Vec<(&PrototypeRecord, f64)> = store
        .group(PrototypeGroup::Entity)
        .filter(|record| matches(record))
        .map(|record| (record, score(record)))
        .collect();
    for pref in prefs {
        if let Some((record, _)) = candidates.iter().find(|(record, _)| record.name == pref.id) {
            return Some(record.name.clone());
        }
    }
    if candidates.is_empty() {
        return None;
    }
    candidates.sort_by(|a, b| {
        b.1.partial_cmp(&a.1)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then_with(|| a.0.name.cmp(&b.0.name))
    });
    Some(candidates[0].0.name.clone())
}

pub(crate) fn categories_overlap(required: &[String], available: &[String]) -> bool {
    required.is_empty()
        || available
            .iter()
            .any(|available| required.contains(available))
}

pub(crate) fn quality_level_of(qualities: &[String], name: &str) -> usize {
    qualities
        .iter()
        .position(|candidate| candidate == name)
        .unwrap_or(0)
}

/// 品质为空（新机制/首次自动推断尚未设过品质）时归一化为 "normal"，
/// 避免 UI 显示空品质（空串既不是 normal 也显示不出角标）。
pub(crate) fn quality_or_normal(quality: &str) -> &str {
    if quality.is_empty() {
        "normal"
    } else {
        quality
    }
}

pub(crate) fn flow_quality_level(qualities: &[String], flow: &DualVar) -> usize {
    let name = match flow {
        DualVar::Item(id) | DualVar::Entity(id) => &id.quality,
        _ => return 0,
    };
    quality_level_of(qualities, name)
}

/// 一条机制「显式引用」的最高品质等级。
///
/// 用于 [`ensure_quality_limit`]：文档里出现的品质都要反映到项目品质上限，
/// 否则上限会低于文档实际使用值——自动规划按 `quality_limit + 1` 枚举品质
/// （`auto_plan.rs`），偏低的上限会让它**枚举不出**用户已选的更高品质设备，
/// 从而在重排机制时把显式选择静默降级。
///
/// 因此这里必须覆盖全部带品质的字段，而不只是"参与当前计算"的字段：
/// - 各机制的主设备（配方/机器、矿机、燃料、种子、发电机、锅炉、反应堆、
///   **太阳能板 + 蓄电器**）；
/// - 插件清单（recipe/mining）；
/// - **插件塔及其塔内插件**（插件塔品质影响覆盖效率与耗电，见
///   `metatorio_core::mechanic`）。
///
/// 注意 `Mechanic` 是 `#[non_exhaustive]`，新增带品质的机制时这个 `_` 会静默
/// 漏掉——上面枚举的就是它唯一会吞掉的分支（Solar 曾在此被漏掉）。
pub(crate) fn mechanic_quality_level(qualities: &[String], mechanic: &Mechanic) -> usize {
    let mut ids: Vec<&IdWithQuality> = match mechanic {
        Mechanic::Recipe(mechanic) => vec![&mechanic.recipe, &mechanic.machine],
        Mechanic::Mining(mechanic) => vec![&mechanic.machine],
        Mechanic::Spoil(mechanic) => vec![&mechanic.item],
        Mechanic::Plant(mechanic) => vec![&mechanic.seed],
        Mechanic::ItemFuel(mechanic) => vec![&mechanic.item],
        Mechanic::VirtualScience(mechanic) => vec![&mechanic.item],
        Mechanic::ItemLaunch(mechanic) => vec![&mechanic.item],
        Mechanic::Generator(mechanic) => vec![&mechanic.generator],
        Mechanic::Boiler(mechanic) => vec![&mechanic.boiler],
        Mechanic::Reactor(mechanic) | Mechanic::FusionReactor(mechanic) => vec![&mechanic.reactor],
        Mechanic::FusionGenerator(mechanic) => vec![&mechanic.generator],
        Mechanic::Solar(mechanic) => vec![&mechanic.solar_panel, &mechanic.accumulator],
        _ => Vec::new(),
    };
    if let Some(config) = module_config_of(mechanic) {
        ids.extend(config.modules.iter());
        for beacon in &config.beacons {
            ids.push(&beacon.beacon);
            ids.extend(beacon.modules.iter().map(|(module, _)| module));
        }
    }
    ids.iter()
        .map(|id| quality_level_of(qualities, &id.quality))
        .max()
        .unwrap_or(0)
}

/// 带插件配置的机制（只有配方与采矿有）。
pub(crate) fn module_config_of(mechanic: &Mechanic) -> Option<&metatorio_core::ModuleConfig> {
    match mechanic {
        Mechanic::Recipe(mechanic) => Some(&mechanic.module_config),
        Mechanic::Mining(mechanic) => Some(&mechanic.module_config),
        _ => None,
    }
}

/// 项目品质上限自动提升：文档中出现高于当前上限的品质时（目标/外部输入/
/// 机制），把 `ProjectSettings.quality_limit` 提升到该品质。这样"显式要求
/// uncommon 目标"不会被默认的 normal 上限静默判死。
pub(crate) fn ensure_quality_limit(
    state: &AppState,
    runtime: &mut Runtime,
    project: ProjectId,
) -> Result<(), String> {
    let context_id = runtime
        .state
        .project(project)
        .map_err(|error| error.to_string())?
        .context_id
        .clone()
        .or_else(|| runtime.active_context().map(str::to_string));
    let Some(context_id) = context_id else {
        return Ok(());
    };
    ensure_context_loaded(state, runtime, &context_id)?;
    let qualities = runtime
        .context_store_by_id(&context_id)
        .map(|store| store.quality_order().to_vec())
        .unwrap_or_default();
    if qualities.len() <= 1 {
        return Ok(());
    }

    let (all_accessible, current_limit) = {
        let project_doc = runtime
            .state
            .project(project)
            .map_err(|error| error.to_string())?;
        (
            project_doc.settings.all_accessible,
            project_doc.settings.quality_limit.clone(),
        )
    };
    if all_accessible {
        return Ok(());
    }
    let current_level = current_limit
        .as_deref()
        .map(|quality| quality_level_of(&qualities, quality))
        .unwrap_or(0);

    let mut max_level = current_level;
    {
        let project_doc = runtime
            .state
            .project(project)
            .map_err(|error| error.to_string())?;
        for factory in &project_doc.factories {
            for target in &factory.targets {
                max_level = max_level.max(flow_quality_level(&qualities, &target.flow));
            }
            for expression in &factory.target_expressions {
                for term in &expression.terms {
                    max_level = max_level.max(flow_quality_level(&qualities, &term.flow));
                }
            }
            for input in &factory.external_inputs {
                max_level = max_level.max(flow_quality_level(&qualities, &input.flow));
            }
            for entry in &factory.mechanics {
                max_level = max_level.max(mechanic_quality_level(&qualities, &entry.mechanic));
            }
        }
        for universe in &project_doc.universes {
            for input in &universe.external_inputs {
                max_level = max_level.max(flow_quality_level(&qualities, &input.flow.flow));
            }
            for target in &universe.targets {
                max_level = max_level.max(flow_quality_level(&qualities, &target.flow.flow));
            }
            for expression in &universe.target_expressions {
                for term in &expression.terms {
                    max_level = max_level.max(flow_quality_level(&qualities, &term.flow.flow));
                }
            }
            for entry in &universe.mechanics {
                match &entry.mechanic {
                    metatorio_core::LocatedMechanic::Local(local) => {
                        max_level =
                            max_level.max(mechanic_quality_level(&qualities, &local.mechanic));
                    }
                    metatorio_core::LocatedMechanic::RocketExport(transfer)
                    | metatorio_core::LocatedMechanic::OrbitalDrop(transfer) => {
                        max_level =
                            max_level.max(quality_level_of(&qualities, &transfer.item.quality));
                    }
                }
            }
        }
    }
    if max_level > current_level {
        let quality = qualities[max_level].clone();
        runtime
            .dispatch(AppMessage::Project {
                project,
                action: ProjectAction::SetQualityLimit {
                    quality: Some(quality),
                },
            })
            .map_err(|error| error.to_string())?;
    }
    Ok(())
}

/// 配方/资源变化后的机器兼容性校验与回退：
/// - 当前机器兼容（类别匹配）→ 不动；
/// - 不兼容或未设置 → 挑选默认机器（项目规划偏好优先，其次最高 crafting_speed），
///   通过 reducer 重新 SetMachine（保持原品质）。
pub(crate) fn ensure_machine_compat(
    state: &AppState,
    runtime: &mut Runtime,
    project: ProjectId,
    factory: FactoryId,
    mechanic: MechanicId,
) -> Result<(), String> {
    ensure_machine_compat_scoped(state, runtime, project, factory, mechanic, None)
}
pub(crate) fn ensure_machine_compat_scoped(
    state: &AppState,
    runtime: &mut Runtime,
    project: ProjectId,
    factory: FactoryId,
    mechanic: MechanicId,
    universe: Option<metatorio_runtime::UniverseId>,
) -> Result<(), String> {
    let context_id = runtime
        .state
        .project(project)
        .map_err(|error| error.to_string())?
        .context_id
        .clone()
        .or_else(|| runtime.active_context().map(str::to_string));
    let Some(context_id) = context_id else {
        return Ok(()); // 没有上下文时无从校验
    };
    ensure_context_loaded(state, runtime, &context_id)?;
    let store = runtime
        .context_arc_by_id(&context_id)
        .ok_or_else(|| "上下文未载入".to_string())?;
    let prefs = runtime
        .state
        .project(project)
        .map_err(|error| error.to_string())?
        .planning
        .machine_preferences
        .clone();

    let mechanism = if let Some(universe) = universe {
        let e = runtime
            .state
            .universe(project, universe)
            .map_err(|e| e.to_string())?
            .mechanics
            .iter()
            .find(|e| e.id == mechanic)
            .ok_or("机制不存在")?;
        let metatorio_core::LocatedMechanic::Local(local) = &e.mechanic else {
            return Ok(());
        };
        local.mechanic.clone()
    } else {
        runtime
            .state
            .factory(project, factory)
            .map_err(|e| e.to_string())?
            .mechanics
            .iter()
            .find(|e| e.id == mechanic)
            .ok_or("机制不存在")?
            .mechanic
            .clone()
    };

    match &mechanism {
        Mechanic::Recipe(recipe) => {
            let recipe_component = store
                .get(PrototypeGroup::Recipe, &recipe.recipe.id)
                .and_then(|record| record.component::<RecipeComponent>());
            let recipe_categories = store
                .get(PrototypeGroup::Recipe, &recipe.recipe.id)
                .and_then(|record| record.component::<RecipeComponent>())
                .map(effective_recipe_categories)
                .unwrap_or_default();
            let machine_ok = !recipe.machine.id.is_empty()
                && store
                    .get(PrototypeGroup::Entity, &recipe.machine.id)
                    .and_then(|record| record.component::<CraftingMachineComponent>())
                    .is_some_and(|machine| {
                        categories_overlap(&recipe_categories, &machine.crafting_categories)
                            && recipe_component
                                .is_none_or(|recipe| machine.supports_recipe_fluid_input(recipe))
                    });
            if machine_ok {
                return Ok(());
            }
            let pick = pick_entity(
                &store,
                &prefs,
                |record| {
                    record
                        .component::<CraftingMachineComponent>()
                        .is_some_and(|machine| {
                            categories_overlap(&recipe_categories, &machine.crafting_categories)
                                && recipe_component.is_none_or(|recipe| {
                                    machine.supports_recipe_fluid_input(recipe)
                                })
                        })
                },
                |record| {
                    record
                        .component::<CraftingMachineComponent>()
                        .map(|machine| machine.crafting_speed)
                        .unwrap_or(0.0)
                },
            );
            if let Some(machine) = pick {
                let machine =
                    IdWithQuality::new(machine, quality_or_normal(&recipe.machine.quality));
                runtime
                    .dispatch_scoped_mechanic(
                        universe,
                        AppMessage::Factory {
                            project,
                            factory,
                            action: FactoryAction::Mechanic {
                                mechanic,
                                action: MechanicAction::Recipe(RecipeMechanicAction::SetMachine {
                                    machine,
                                }),
                            },
                        },
                    )
                    .map_err(|error| error.to_string())?;
            }
        }
        Mechanic::Mining(mining) => {
            let resource_category = store
                .get(PrototypeGroup::Entity, &mining.resource)
                .and_then(|record| record.component::<ResourceEntityComponent>())
                .map(effective_resource_category)
                .unwrap_or_default();
            let machine_ok = !mining.machine.id.is_empty()
                && store
                    .get(PrototypeGroup::Entity, &mining.machine.id)
                    .and_then(|record| record.component::<MiningDrillComponent>())
                    .is_some_and(|drill| drill.resource_categories.contains(&resource_category));
            if machine_ok {
                return Ok(());
            }
            let pick = pick_entity(
                &store,
                &prefs,
                |record| {
                    record
                        .component::<MiningDrillComponent>()
                        .is_some_and(|drill| drill.resource_categories.contains(&resource_category))
                },
                |_| 0.0,
            );
            if let Some(machine) = pick {
                let machine =
                    IdWithQuality::new(machine, quality_or_normal(&mining.machine.quality));
                runtime
                    .dispatch_scoped_mechanic(
                        universe,
                        AppMessage::Factory {
                            project,
                            factory,
                            action: FactoryAction::Mechanic {
                                mechanic,
                                action: MechanicAction::Mining(MiningMechanicAction::SetMachine {
                                    machine,
                                }),
                            },
                        },
                    )
                    .map_err(|error| error.to_string())?;
            }
        }
        _ => {}
    }
    clamp_modules_scoped(state, runtime, project, factory, mechanic, universe)
}

/// 短暂持有 runtime 锁执行一段逻辑（**不得跨 `await`**）。
pub(crate) fn with_runtime<T>(
    state: &AppState,
    f: impl FnOnce(&mut Runtime) -> Result<T, String>,
) -> Result<T, String> {
    let mut runtime = state
        .runtime
        .lock()
        .map_err(|_| "runtime 锁已损坏（poisoned）".to_string())?;
    f(&mut runtime)
}

/// 取上下文 store 的 `Arc`（必要时先锁外载入）。之后的重计算可锁外进行。
pub(crate) async fn context_store_arc(
    state: &AppState,
    context_id: &str,
) -> Result<Arc<PrototypeStore>, String> {
    if context_id.is_empty() {
        return Err("上下文为空".to_string());
    }
    ensure_context_loaded_offlock(state, context_id).await?;
    with_runtime(state, |runtime| {
        runtime
            .context_arc_by_id(context_id)
            .ok_or_else(|| "上下文未载入".to_string())
    })
}

/// 取工厂级求解快照（必要时先锁外载入上下文）。之后的重计算可锁外进行。
pub(crate) async fn factory_snapshot(
    state: &AppState,
    project: ProjectId,
    factory: FactoryId,
) -> Result<metatorio_runtime::SolveSnapshot, String> {
    ensure_context_for_project_offlock(state, project).await?;
    with_runtime(state, |runtime| {
        runtime
            .solve_snapshot_inputs(project, factory)
            .map_err(|error| error.to_string())
    })
}

#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Clone, Serialize)]
pub struct ProjectFileOpen {
    pub path: String,
    pub projects: Vec<ProjectId>,
    pub reused: bool,
}

/// GUI 与消息共用的工程文件打开入口：绝不覆盖无关未保存项目的保存路径，
/// 重复打开同一文件时也不丢弃内存中的未保存编辑。

#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Clone, Serialize)]
pub struct BlueprintBeltOption {
    pub belt_name: String,
    pub underground_name: String,
    pub splitter_name: String,
    pub base_items_per_sec: f64,
    pub max_underground_gap: i32,
}

#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Clone, Serialize)]
pub struct BlueprintUndergroundOption {
    pub name: String,
    pub base_items_per_sec: f64,
    pub max_underground_gap: i32,
}

#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Clone, Serialize)]
pub struct BlueprintSplitterOption {
    pub name: String,
    pub base_items_per_sec: f64,
}

#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Clone, Serialize)]
pub struct BlueprintPoleOption {
    pub name: String,
    pub footprint_w: i32,
    pub footprint_h: i32,
    pub wire_reach: f64,
    pub supply_radius: f64,
    pub wire_bundle_cap: i32,
}

#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Clone, Serialize)]
pub struct BlueprintInserterOption {
    pub name: String,
    pub reach: i32,
    pub bulk: bool,
    pub max_belt_stack_size: u32,
    pub hand_capacity: u32,
    pub estimated_items_per_sec: f64,
}

#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Clone, Serialize)]
pub struct BlueprintLogisticsCatalog {
    pub belts: Vec<BlueprintBeltOption>,
    pub undergrounds: Vec<BlueprintUndergroundOption>,
    pub splitters: Vec<BlueprintSplitterOption>,
    pub poles: Vec<BlueprintPoleOption>,
    pub inserters: Vec<BlueprintInserterOption>,
    pub max_achievable_belt_stack_size: u32,
    pub tech_max_belt_stack_size: u32,
    pub default_belt_name: Option<String>,
    pub default_pole_name: String,
    pub default_inserter_name: String,
    pub default_long_inserter_name: String,
    pub default_output_inserter_name: Option<String>,
    pub default_double_row_threshold: u32,
    pub default_max_bundle_lanes: i32,
}

#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Clone, Default, Deserialize, Serialize)]
pub struct BlueprintGenerateOptions {
    pub cluster_layout: Option<bool>,
    pub belt_name: Option<String>,
    pub underground_name: Option<String>,
    pub splitter_name: Option<String>,
    pub stack_size: Option<u32>,
    pub pole_name: Option<String>,
    pub inserter_name: Option<String>,
    pub long_inserter_name: Option<String>,
    pub output_inserter_name: Option<String>,
    pub double_row_threshold: Option<u32>,
    pub max_bundle_lanes: Option<i32>,
    pub keep_bus_straight: Option<bool>,
    pub single_bus: Option<bool>,
    /// Smooth a compatible terminal belt when random recycling feeds the factory.
    pub pace_recovery: Option<bool>,
    pub include_port_labels: Option<bool>,
    pub include_sandbox_io: Option<bool>,
}

#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Clone, Serialize)]
pub struct BlueprintResourceRef {
    pub kind: String,
    pub name: String,
    pub quality: Option<String>,
}

#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Clone, Serialize)]
pub struct BlueprintPortFlow {
    pub resource: BlueprintResourceRef,
    pub temperature: Option<[i32; 2]>,
    pub rate: f64,
}

#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Clone, Serialize)]
pub struct BlueprintConnection {
    pub x: i32,
    pub y: i32,
    pub output: bool,
    pub flow: BlueprintPortFlow,
}

#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Clone, Serialize)]
pub struct BlueprintProductionLine {
    pub bounds: BlueprintBounds,
    pub machines: usize,
    pub connections: Vec<BlueprintConnection>,
}

#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Clone, Serialize)]
pub struct BlueprintBounds {
    pub min_x: i32,
    pub min_y: i32,
    pub max_x: i32,
    pub max_y: i32,
    pub width: i32,
    pub height: i32,
    pub area: i32,
}

impl BlueprintBounds {
    fn from_tuple((min_x, min_y, max_x, max_y): (i32, i32, i32, i32)) -> Self {
        let width = (max_x - min_x + 1).max(0);
        let height = (max_y - min_y + 1).max(0);
        Self {
            min_x,
            min_y,
            max_x,
            max_y,
            width,
            height,
            area: width * height,
        }
    }
}

#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Clone, Serialize)]
pub struct BlueprintCompactionSummary {
    pub folded: bool,
    pub straight_width: i32,
    pub baseline_bounds: BlueprintBounds,
}

#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Clone, Serialize)]
pub struct BlueprintColdStartSeed {
    pub recipe: String,
    pub recipe_quality: String,
    pub machine: String,
    pub machine_quality: String,
    pub resource: BlueprintResourceRef,
    pub fuel: bool,
    pub per_machine: u32,
    pub machines: usize,
}

#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Clone, Serialize)]
pub struct BlueprintColdStartLoop {
    pub recipes: Vec<String>,
    pub loop_items: Vec<BlueprintResourceRef>,
    pub loop_fluids: Vec<BlueprintResourceRef>,
    pub suggested_seed: BlueprintResourceRef,
    pub seeds: Vec<BlueprintColdStartSeed>,
}

#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Clone, Serialize)]
pub struct BlueprintConvertedTerrain {
    pub kind: String,
    pub description: String,
    pub amount: f64,
    pub converted_outputs: Vec<BlueprintPortFlow>,
    pub converted_inputs: Vec<BlueprintPortFlow>,
}

#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Clone, Serialize)]
pub struct BlueprintPortSummary {
    pub external_items: Vec<BlueprintPortFlow>,
    pub external_fluids: Vec<BlueprintPortFlow>,
    pub target_outputs: Vec<BlueprintPortFlow>,
    pub overflow_items: Vec<BlueprintPortFlow>,
    pub overflow_fluids: Vec<BlueprintPortFlow>,
    pub terrain_demand_items: Vec<BlueprintPortFlow>,
    pub terrain_demand_fluids: Vec<BlueprintPortFlow>,
}

#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Clone, Serialize)]
pub struct BlueprintVerificationDetail {
    pub passed: bool,
    pub power_grid_components: usize,
    pub max_pipe_extent: i32,
    pub pipeline_limit: i32,
    pub pipeline_extent_exceeded: Option<String>,
    pub roundtrip_ok: bool,
    pub tile_collisions: Vec<String>,
    pub unpowered_entities: Vec<String>,
    pub invalid_wires: Vec<String>,
    pub invalid_inserters: Vec<String>,
    pub unpaired_undergrounds: Vec<String>,
    pub item_transport_errors: Vec<String>,
    pub fluid_transport_errors: Vec<String>,
    pub uncovered_beacons: Vec<String>,
    pub beacon_count_mismatches: Vec<String>,
}

#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Clone, Serialize)]
pub struct BlueprintEffectiveOptions {
    pub belt_name: String,
    pub underground_name: String,
    pub splitter_name: String,
    pub belt_items_per_sec: f64,
    pub stack_size: u32,
    pub pole_name: String,
    pub inserter_name: String,
    pub long_inserter_name: String,
    pub output_inserter_name: Option<String>,
    pub double_row_threshold: u32,
    pub max_bundle_lanes: i32,
    pub keep_bus_straight: bool,
    pub single_bus: bool,
    /// True only when the production blueprint contains the pacing circuit.
    pub pace_recovery: bool,
    pub include_port_labels: bool,
    pub include_sandbox_io: bool,
}

#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Clone, Serialize)]
pub struct BlueprintExportResult {
    pub dense: bool,
    /// Occupied tiles of installed production machines, excluding logistics.
    pub machine_area: usize,
    pub balanced_bands: bool,
    pub production_lines: Vec<BlueprintProductionLine>,
    pub additional_machines: usize,
    pub layout_comparison: Option<BlueprintLayoutComparison>,
    pub blueprint_string: String,
    pub label: String,
    pub total_entities: usize,
    pub total_machines: usize,
    pub total_beacons: usize,
    pub total_poles: usize,
    pub total_wires: usize,
    pub bus_item_rows: usize,
    pub bus_fluid_rows: usize,
    pub bounding_box: BlueprintBounds,
    pub compaction: Option<BlueprintCompactionSummary>,
    pub cold_start_loops: Vec<BlueprintColdStartLoop>,
    pub converted_terrain_mechanics: Vec<BlueprintConvertedTerrain>,
    pub ports: BlueprintPortSummary,
    pub verification: BlueprintVerificationDetail,
    pub effective_options: BlueprintEffectiveOptions,
    pub verification_passed: bool,
    pub verification_summary: String,
    pub warnings: Vec<String>,
}

#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Clone, Serialize)]
pub struct BlueprintLayoutComparison {
    pub decision: String,
    pub baseline_reverse_tracks: Option<usize>,
    pub candidate_reverse_tracks: Option<usize>,
    pub baseline_split_transfers: Option<usize>,
    pub candidate_split_transfers: Option<usize>,
    pub baseline_area: Option<i64>,
    pub candidate_area: Option<i64>,
    pub baseline_pipe_extent: Option<i32>,
    pub candidate_pipe_extent: Option<i32>,
    pub candidate_verified: bool,
    pub used_candidate: bool,
}

#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Clone, Serialize)]
pub struct FactoryClusterMember {
    pub mechanic: metatorio_runtime::id::MechanicId,
    pub name: String,
    pub machines: f64,
    pub share: f64,
}

#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Clone, Serialize)]
pub struct FactoryClusterZone {
    pub name: String,
    pub members: Vec<FactoryClusterMember>,
}

#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Clone, Serialize)]
pub struct FactoryClusterReport {
    pub zones: Vec<FactoryClusterZone>,
    pub unassigned: Vec<FactoryClusterMember>,
    pub inter_zone_links: usize,
    pub inter_zone_transport: f64,
    pub split_mechanics: usize,
    pub extra_rounded_machines: f64,
    pub cyclic_groups: usize,
}

pub async fn analyze_factory_clusters(
    host: &Arc<dyn Host>,
    project: ProjectId,
    factory: FactoryId,
) -> Result<FactoryClusterReport, String> {
    use metatorio_runtime::cluster::{SplitCostConfig, extract_factory_graph, fafp_ns_partition};

    let snapshot = factory_snapshot(host.state(), project, factory).await?;
    tokio::task::spawn_blocking(move || {
        let solved = metatorio_runtime::solve::solve_snapshot(&snapshot)
            .map_err(|e| format!("工厂求解失败: {e}"))?;
        let graph = extract_factory_graph(
            &snapshot.project_doc,
            &snapshot.factory_doc,
            &solved.status,
            &snapshot.store,
            45.0, // Standard express belt equivalent for comparing factory analyses.
        )?;
        let partition = fafp_ns_partition(&graph, &SplitCostConfig::default(), true);
        let mut zones: Vec<_> = partition
            .zone_names
            .iter()
            .map(|name| FactoryClusterZone {
                name: name.clone(),
                members: Vec::new(),
            })
            .collect();
        let mut unassigned = Vec::new();
        for node in &graph.nodes {
            let Some(mechanic) = node.mechanic_id else {
                continue;
            };
            for (zone, share) in partition.placements[node.id].zone_shares(&partition.attribution[node.id]) {
                let member = FactoryClusterMember {
                    mechanic,
                    name: node.name.clone(),
                    machines: node.machines * share,
                    share,
                };
                if let Some(zone) = zone {
                    zones[zone].members.push(member);
                } else {
                    unassigned.push(member);
                }
            }
        }
        zones.retain(|zone| !zone.members.is_empty());
        Ok(FactoryClusterReport {
            zones,
            unassigned,
            inter_zone_links: partition.inter_zone_distinct_links,
            inter_zone_transport: partition.inter_zone_belt_flow,
            split_mechanics: partition.split_node_count,
            extra_rounded_machines: partition.extra_rounded_machines,
            cyclic_groups: partition.cyclic_scc_count,
        })
    })
    .await
    .map_err(|e| format!("聚类分析线程异常: {e}"))?
}

fn parse_blueprint_resource(raw: &str, force_fluid: bool) -> BlueprintResourceRef {
    if force_fluid {
        let clean = raw.strip_prefix("fluid:").unwrap_or(raw);
        return BlueprintResourceRef {
            kind: "fluid".to_string(),
            name: clean.to_string(),
            quality: None,
        };
    }
    if let Some(fluid_name) = raw.strip_prefix("fluid:") {
        return BlueprintResourceRef {
            kind: "fluid".to_string(),
            name: fluid_name.to_string(),
            quality: None,
        };
    }
    let clean = raw.strip_prefix("item:").unwrap_or(raw);
    if let Some((name, quality)) = clean.split_once('@') {
        BlueprintResourceRef {
            kind: "item".to_string(),
            name: name.to_string(),
            quality: (!quality.is_empty() && quality != metatorio_core::NORMAL_QUALITY)
                .then(|| quality.to_string()),
        }
    } else {
        BlueprintResourceRef {
            kind: "item".to_string(),
            name: clean.to_string(),
            quality: None,
        }
    }
}

fn load_blueprint_logistics_context(
    snapshot: &metatorio_runtime::SolveSnapshot,
    dump_path: &std::path::Path,
) -> Result<
    (
        metatorio_blueprint::FluidPortRegistry,
        metatorio_core::accessibility::Accessibility,
        metatorio_blueprint::LogisticsCatalog,
    ),
    String,
> {
    let raw = std::fs::read(dump_path).map_err(|e| format!("读取上下文数据失败: {e}"))?;
    let dump: serde_json::Value =
        serde_json::from_slice(&raw).map_err(|e| format!("解析上下文数据失败: {e}"))?;
    let mut fluid_ports = metatorio_blueprint::FluidPortRegistry::from_raw_dump(&dump);
    let access = snapshot.resolve_accessibility();
    fluid_ports.retain_available_inserters(&snapshot.store, &access);
    let catalog = metatorio_blueprint::LogisticsCatalog::from_store(
        &snapshot.store,
        &fluid_ports,
        Some(&access),
    );
    Ok((fluid_ports, access, catalog))
}

async fn resolve_blueprint_snapshot_and_dump(
    state: &AppState,
    project: ProjectId,
    factory: FactoryId,
) -> Result<(metatorio_runtime::SolveSnapshot, PathBuf), String> {
    let snapshot = factory_snapshot(state, project, factory).await?;
    let ctx_id = with_runtime(state, |runtime| {
        Ok(snapshot
            .project_doc
            .context_id
            .clone()
            .or_else(|| runtime.active_context().map(str::to_string))
            .unwrap_or_default())
    })?;
    let dump_path = context_dump_path(state, &ctx_id)?;
    Ok((snapshot, dump_path))
}

/// 查询当前工程与科技树下可用于蓝图生成的传送带、电线杆、机械臂与堆叠上限目录。
pub async fn get_blueprint_logistics_catalog(
    host: &Arc<dyn Host>,
    project: ProjectId,
    factory: FactoryId,
) -> Result<BlueprintLogisticsCatalog, String> {
    let state = host.state();
    let (snapshot, dump_path) = resolve_blueprint_snapshot_and_dump(state, project, factory).await?;

    tokio::task::spawn_blocking(move || {
        let (_fluid_ports, _access, catalog) =
            load_blueprint_logistics_context(&snapshot, &dump_path)?;
        let max_stack = catalog.max_achievable_belt_stack_size();
        let (default_opts, _) = metatorio_blueprint::LayoutOptions::from_catalog(
            &catalog,
            None,
            1,
            None,
        );
        let default_output_inserter_name = if max_stack > 1 {
            catalog
                .pick_inserter(1, 10.0, max_stack, None)
                .map(|ins| ins.name.clone())
        } else {
            None
        };
        let default_max_bundle_lanes = default_opts.effective_belt_spec().bundle_size();

        Ok(BlueprintLogisticsCatalog {
            belts: catalog
                .belts
                .iter()
                .map(|b| BlueprintBeltOption {
                    belt_name: b.belt_name.clone(),
                    underground_name: b.underground_name.clone(),
                    splitter_name: b.splitter_name.clone(),
                    base_items_per_sec: b.transport_items_per_sec,
                    max_underground_gap: b.max_underground_gap,
                })
                .collect(),
            undergrounds: catalog
                .undergrounds
                .iter()
                .map(|p| BlueprintUndergroundOption {
                    name: p.name.clone(),
                    base_items_per_sec: p.base_items_per_sec,
                    max_underground_gap: p.max_underground_gap,
                })
                .collect(),
            splitters: catalog
                .splitters
                .iter()
                .map(|p| BlueprintSplitterOption {
                    name: p.name.clone(),
                    base_items_per_sec: p.base_items_per_sec,
                })
                .collect(),
            poles: catalog
                .poles
                .iter()
                .map(|p| BlueprintPoleOption {
                    name: p.name.clone(),
                    footprint_w: p.footprint.0,
                    footprint_h: p.footprint.1,
                    wire_reach: p.wire_reach,
                    supply_radius: p.supply_radius,
                    wire_bundle_cap: (p.wire_reach.floor() as i32 - 3).max(2),
                })
                .collect(),
            inserters: catalog
                .inserters
                .iter()
                .map(|i| BlueprintInserterOption {
                    name: i.name.clone(),
                    reach: i.reach,
                    bulk: i.bulk,
                    max_belt_stack_size: i.max_belt_stack_size,
                    hand_capacity: i.hand_capacity,
                    estimated_items_per_sec: i.estimated_items_per_sec,
                })
                .collect(),
            max_achievable_belt_stack_size: max_stack,
            tech_max_belt_stack_size: catalog.tech_bonuses.max_belt_stack_size(),
            default_belt_name: catalog.best_belt().map(|b| b.belt_name.clone()),
            default_pole_name: default_opts.pole_name,
            default_inserter_name: default_opts.inserter_name,
            default_long_inserter_name: default_opts.long_inserter_name,
            default_output_inserter_name,
            default_double_row_threshold: default_opts.double_row_threshold.max(2) as u32,
            default_max_bundle_lanes,
        })
    })
    .await
    .map_err(|e| format!("读取蓝图物流目录线程异常: {e}"))?
}

/// 为指定普通工厂生成 Factorio 2.1 蓝图字符串与结构化报告。
pub async fn generate_factory_blueprint(
    host: &Arc<dyn Host>,
    project: ProjectId,
    factory: FactoryId,
    opts: BlueprintGenerateOptions,
) -> Result<BlueprintExportResult, String> {
    let state = host.state();
    let (snapshot, dump_path) = resolve_blueprint_snapshot_and_dump(state, project, factory).await?;

    tokio::task::spawn_blocking(move || {
        let (fluid_ports, access, catalog) =
            load_blueprint_logistics_context(&snapshot, &dump_path)?;

        let solve_res = metatorio_runtime::solve::solve_snapshot(&snapshot)
            .map_err(|e| format!("工厂求解失败，无法生成蓝图: {e}"))?;
        if !matches!(solve_res.status, metatorio_runtime::SolveStatus::Solved { .. }) {
            return Err("当前工厂未处于已求解状态，请先完成求解或自动规划。".to_string());
        }

        let belt_proto_name: Option<&str> = match opts.belt_name.as_deref() {
            None | Some("") | Some("auto") => None,
            Some("yellow") => Some("transport-belt"),
            Some("red") => Some("fast-transport-belt"),
            Some("blue") => Some("express-transport-belt"),
            Some("turbo") => Some("turbo-transport-belt"),
            Some(custom) => Some(custom),
        };
        let pole_proto_name: Option<&str> = match opts.pole_name.as_deref() {
            None | Some("") | Some("auto") => None,
            Some(custom) => Some(custom),
        };
        let requested_stack = opts.stack_size.unwrap_or(1).max(1);
        let (mut options, mut catalog_warnings) = metatorio_blueprint::LayoutOptions::from_catalog(
            &catalog,
            belt_proto_name,
            requested_stack,
            pole_proto_name,
        );
        catalog.apply_belt_parts(
            &mut options,
            opts.underground_name.as_deref().filter(|s| !s.is_empty() && *s != "auto"),
            opts.splitter_name.as_deref().filter(|s| !s.is_empty() && *s != "auto"),
        )?;

        if let Some(req_belt) = belt_proto_name
            && catalog.belt_by_name(req_belt).is_none()
        {
            catalog_warnings.push(format!(
                "请求的传送带「{req_belt}」当前未解锁或不存在，已自动回退为「{}」",
                options.effective_belt_spec().belt_name
            ));
        }
        if let Some(req_pole) = pole_proto_name
            && catalog.pole_by_name(req_pole).is_none()
        {
            catalog_warnings.push(format!(
                "请求的电线杆「{req_pole}」当前未解锁或不存在，已自动回退为「{}」",
                options.pole_name
            ));
        }

        if let Some(name) = opts
            .inserter_name
            .as_deref()
            .filter(|s| !s.is_empty() && *s != "auto")
        {
            if catalog.inserters.iter().any(|i| i.name == name && i.reach == 1) {
                options.inserter_name = name.to_string();
            } else {
                catalog_warnings.push(format!(
                    "请求的短机械臂「{name}」不可用（需 1 格供电直臂），已保持默认「{}」",
                    options.inserter_name
                ));
            }
        }
        if let Some(name) = opts
            .long_inserter_name
            .as_deref()
            .filter(|s| !s.is_empty() && *s != "auto")
        {
            if catalog.inserters.iter().any(|i| i.name == name && i.reach == 2) {
                options.long_inserter_name = name.to_string();
            } else {
                catalog_warnings.push(format!(
                    "请求的长机械臂「{name}」不可用（需 2 格供电直臂），已保持默认「{}」",
                    options.long_inserter_name
                ));
            }
        }
        if let Some(name) = opts
            .output_inserter_name
            .as_deref()
            .filter(|s| !s.is_empty() && *s != "auto")
        {
            if name == "none" {
                catalog_warnings.extend(options.set_output_inserter(None));
            } else if let Some(ins) = catalog.inserters.iter().find(|i| i.name == name && i.reach == 1) {
                catalog_warnings.extend(options.set_output_inserter(Some(ins)));
            } else {
                catalog_warnings.push(format!(
                    "请求的输出机械臂「{name}」不可用（需 1 格供电直臂），已保持自动选择"
                ));
            }
        }

        if let Some(threshold) = opts.double_row_threshold {
            options.double_row_threshold = (threshold as usize).max(2);
        }
        if let Some(lanes) = opts.max_bundle_lanes {
            let clamped = lanes.max(2);
            if let Some(spec) = &mut options.belt_spec {
                spec.max_bundle_lanes = Some(clamped);
                if let Some(pole) = catalog.pole_by_name(&options.pole_name) {
                    let rec = pole.max_bundle_lanes(spec.max_underground_gap);
                    if clamped > rec {
                        catalog_warnings.push(format!(
                            "单束最大车道数 {clamped} 超过当前电线杆/地下带推荐上限 {rec}，可能导致跨束布线或供电受限"
                        ));
                    }
                }
            }
        }
        options.keep_bus_straight = opts.keep_bus_straight.unwrap_or(false);
        options.single_bus = options.keep_bus_straight || opts.single_bus.unwrap_or(false);
        options.pace_recovery=opts.pace_recovery.unwrap_or(options.pace_recovery);
        options.include_port_labels = opts.include_port_labels.unwrap_or(false);
        options.include_sandbox_io = opts.include_sandbox_io.unwrap_or(false);

        let mut game = metatorio_runtime::solve::make_game_state_with_accessibility(
            &snapshot.store,
            &snapshot.project_doc,
            &access,
        );
        metatorio_runtime::solve::apply_environment_to_game_state(
            &snapshot.store, &mut game, snapshot.factory_doc.settings.planet.as_deref(),
            snapshot.factory_doc.settings.surface.as_deref(),
        );
        let (generated, layout_comparison) = if opts.cluster_layout.unwrap_or_default() {
            metatorio_blueprint::build_clustered_factory_blueprint(
                &snapshot.factory_doc,
                &solve_res.status,
                &snapshot.store,
                &fluid_ports,
                &game,
                &options,
            )
            .map(|(blueprint, comparison)| {
                let comparison = BlueprintLayoutComparison {
                    decision: format!("{:?}", comparison.decision),
                    baseline_reverse_tracks: comparison.baseline_pressure.map(|v| v.reverse_tracks),
                    candidate_reverse_tracks: comparison.candidate_pressure.map(|v| v.reverse_tracks),
                    baseline_split_transfers: comparison.baseline_pressure.map(|v| v.split_transfers),
                    candidate_split_transfers: comparison.candidate_pressure.map(|v| v.split_transfers),
                    baseline_area: comparison.baseline_area,
                    candidate_area: comparison.candidate_area,
                    baseline_pipe_extent: comparison.baseline_pipe_extent,
                    candidate_pipe_extent: comparison.candidate_pipe_extent,
                    candidate_verified: comparison.candidate_verified,
                    used_candidate: comparison.used_candidate,
                };
                (blueprint, Some(comparison))
            })
        } else {
            metatorio_blueprint::build_factory_blueprint(
                &snapshot.factory_doc,
                &solve_res.status,
                &snapshot.store,
                &fluid_ports,
                &game,
                &options,
            )
            .map(|blueprint| (blueprint, None))
        }
        .map_err(|e| format!("蓝图生成失败: {e}"))?;

        let v = &generated.verification;
        let verification_summary = format!(
            "碰撞={} / 断电={} / 电网连通分量={} / 接线异常={} / 机械臂异常={} / 地下带异常={} / 物品运输异常={} / 流体运输异常={} / 信标覆盖异常={}",
            v.tile_collisions.len(),
            v.unpowered_entities.len(),
            v.power_grid_components,
            v.invalid_wires.len(),
            v.invalid_inserters.len(),
            v.unpaired_undergrounds.len(),
            v.item_transport_errors.len(),
            v.fluid_transport_errors.len(),
            v.uncovered_beacons.len() + v.beacon_count_mismatches.len(),
        );
        let mut warnings = catalog_warnings;
        if !generated.layout_report.dense {
            let budget = metatorio_blueprint::boundary::measure(
                &generated.plan, &generated.layout_report, &options,
            );
            if !budget.complete {
                warnings.push(
                    "部分物品的接口可能缺失或运力不足。请在「接驳端口」核对各条带的供料和出货能力。".into(),
                );
            }
            if budget.extra_belts > 0 {
                warnings.push(format!(
                    "按物品、品质和进出方向分别计算，部分物料比理论下限多用 {} 个传送带接口。请按「接驳端口」逐条接入。",
                    budget.extra_belts
                ));
            }
        }
        let controls = |arms: bool| {
            generated.layout_report.metered_inputs.iter()
                .filter(|m| m.output_arm.is_some() == arms)
                .map(|m| format!("{} < {}", m.item, m.limit))
                .collect::<std::collections::BTreeSet<_>>()
                .into_iter().collect::<Vec<_>>().join("、")
        };
        let perishable = controls(false);
        if !perishable.is_empty() {
            warnings.push(format!(
                "蓝图用红线控制易腐物品的进料量（{perishable}）。请保留接线和读数传送带，停产前清空虫卵。"
            ));
        }
        if !generated.layout_report.circulating_inputs.is_empty() {
            warnings.push(format!(
                "有 {} 条混合输入带会把末端未取走的物品送回原车道。请保留回流段和地下带，避免在弯道侧向进料。",
                generated.layout_report.circulating_inputs.len()
            ));
        }
        let outlets=generated.layout_report.metered_inputs.iter().filter_map(|m|
            m.outlet.as_ref().map(|o|format!("{} < {}",m.item,o.limit)))
            .collect::<std::collections::BTreeSet<_>>().into_iter().collect::<Vec<_>>().join("、");
        if !outlets.is_empty(){
            warnings.push(format!(
                "循环产物的出料机械臂会根据分流器下游的库存启停（{outlets}）。请让这组红线和回流带的红线保持独立。"
            ));
        }
        let fluid_controls=generated.layout_report.fluid_controls.iter().map(|c|
            format!("{} {} {}",c.fluid,if c.reserve_input {">"} else {"<"},c.limit)
        ).collect::<std::collections::BTreeSet<_>>().into_iter().collect::<Vec<_>>().join("、");
        if !fluid_controls.is_empty(){
            warnings.push(format!(
                "部分流体配方按管网存量启停（{fluid_controls}），为其他配方保留原料。请保留机器与相邻管道之间的红线。"
            ));
        }
        let gaps = &generated.verification.arm_rate_gaps;
        if let Some(gap) = gaps.iter().min_by(|x, y| {
            (x.estimated_per_sec / x.required_per_sec)
                .total_cmp(&(y.estimated_per_sec / y.required_per_sec))
        }) {
            warnings.push(format!(
                "有 {} 处机械臂的估算运力低于需求。{} 分支的 {} 需要{} {:.2} 件/秒，{} 台机械臂合计估算 {:.2} 件/秒，建议实测出货。",
                gaps.len(), gap.recipe, gap.items.join("、"),
                if gap.output { "送出" } else { "送入" }, gap.required_per_sec,
                gap.arms, gap.estimated_per_sec
            ));
        }
        for feed in generated.plan.recovery_inputs(&fluid_ports) {
            warnings.push(format!(
                "{} 的求解用量为 {:.3} 件/秒，已安装的回收机满载时理论上可消耗 {:.3} 件/秒。回收产物有随机波动，按均值供料时可能短时缺料。",
                feed.item, feed.planned_per_sec, feed.installed_per_sec
            ));
        }
        if let Some(pacing)=&generated.layout_report.paced_output {
            warnings.push(format!(
                "为缓冲随机回收的产量波动，{} 出口按目标 {:.4} 件/秒放行（每 {} 刻开启 {} 刻）。请为两个算术运算器供电并保留红线。需要送出全部余量时，可关闭回收产线定速。",
                pacing.item,pacing.rate_per_sec,pacing.cycle_ticks,pacing.open_ticks
            ));
        }
        let intermediate = controls(true);
        if !intermediate.is_empty() {
            warnings.push(format!(
                "为给下游留出共用的原料，出料机械臂按带上库存启停（{intermediate}）。请保留红线和读数传送带。"
            ));
        }
        if generated.plan.bus_opt.lines.is_empty() && generated.layout_report.additional_machines > 0 {
            let purpose = if generated.layout_report.dense {
                "为满足紧排布局的分行供料与出货需求"
            } else if generated.plan.cold_start_loops.is_empty() {
                "为分开供应共用的中间品"
            } else {
                "为给易腐物品的循环生产留出余量"
            };
            warnings.push(format!(
                "{purpose}，蓝图增加了 {} 台机器。",
                generated.layout_report.additional_machines
            ));
        }
        if !generated.layout_report.unmetered_inputs.is_empty() {
            warnings.push(format!(
                "以下物品未能自动限流，请控制供给。若包含虫卵，请留意孵化风险。{}",
                generated.layout_report.unmetered_inputs.join("、")
            ));
        }
        if generated.layout_report.cleanup_chests > 0 {
            warnings.push(format!(
                "有 {} 个钢箱收集腐烂物。请定期清空或接出处理，装满后可能堵塞产线。",
                generated.layout_report.cleanup_chests
            ));
        }
        if !generated.layout_report.unsorted_exports.is_empty() {
            warnings.push(format!(
                "以下出口没有足够空间分离腐烂物，请在接入下游前加筛选分流器。{}",
                generated.layout_report.unsorted_exports.join("、")
            ));
        }
        if let Some(reason) = &generated.layout_report.routing_fallback {
            warnings.push(format!("原布局无法完成铺设，已重新布线：{reason}"));
        }
        if !v.passed {
            warnings.push("已保留当前布局，可复制蓝图到游戏中检查。".into());
            const MAX_TRANSPORT_DETAILS: usize = 8;
            let transport = v.invalid_wires.iter().chain(&v.item_transport_errors).chain(&v.fluid_transport_errors);
            let count = v.invalid_wires.len() + v.item_transport_errors.len() + v.fluid_transport_errors.len();
            warnings.extend(transport.take(MAX_TRANSPORT_DETAILS).cloned());
            if count > MAX_TRANSPORT_DETAILS {
                warnings.push(format!(
                    "另有 {} 条接线或运输诊断。",
                    count - MAX_TRANSPORT_DETAILS
                ));
            }
        }
        if !generated.plan.overflow_items.is_empty() || !generated.plan.overflow_fluids.is_empty() {
            warnings.push(format!(
                "含溢流出口：{} 种物品、{} 种流体",
                generated.plan.overflow_items.len(),
                generated.plan.overflow_fluids.len()
            ));
        }
        if generated.plan.overflow_items.iter().any(|(_, rate)| *rate == 0.0) {
            warnings.push("随机副产物优先供给产线。请接通按需溢流口，防止余料堵塞回收机。端口速率按求解均值显示，额外设备追补缺料时可能短时超出。".into());
        }
        if !generated.plan.converted_terrain_mechanics.is_empty() {
            warnings.push(format!(
                "已自动将 {} 项地形/采矿/种植机制转为总线接口",
                generated.plan.converted_terrain_mechanics.len()
            ));
        }

        let port_flow = |raw: &str, rate, force_fluid| {
            let resource = parse_blueprint_resource(raw, force_fluid);
            let temperature = if resource.kind == "fluid" {
                generated.plan.fluid_temperatures.get(&resource.name).copied()
            } else {
                None
            };
            BlueprintPortFlow { resource, temperature, rate }
        };
        let map_port_flows = |entries: &[(String, f64)], force_fluid: bool| -> Vec<BlueprintPortFlow> {
            entries.iter().map(|(raw, rate)| port_flow(raw, *rate, force_fluid)).collect()
        };
        let layout = &generated.layout_report;
        let make_line = |index, rect, machines| {
            let bounds = BlueprintBounds::from_tuple(rect);
            let connections = layout
                .production_ports(&generated.plan, index)
                .unwrap_or_default()
                .into_iter()
                .map(|port| BlueprintConnection {
                    x: port.x,
                    y: port.y,
                    output: port.output,
                    flow: port_flow(port.resource, port.rate, port.fluid),
                })
                .collect();
            BlueprintProductionLine { bounds, machines, connections }
        };
        let production_lines = if generated.plan.bus_opt.lines.is_empty() {
            vec![make_line(0, layout.bounding_box, layout.total_machines)]
        } else {
            generated.plan.bus_opt.lines.iter().zip(&layout.line_bounds).enumerate()
                .map(|(index, (line, &rect))| {
                    let machines = generated.plan.branches[line.branches.clone()]
                        .iter().map(|b| b.machine_count).sum();
                    make_line(index, rect, machines)
                })
                .collect()
        };
        let effective_spec = options.effective_belt_spec();
        let effective_options = BlueprintEffectiveOptions {
            belt_name: effective_spec.belt_name.clone(),
            underground_name: effective_spec.underground_name.clone(),
            splitter_name: effective_spec.splitter_name.clone(),
            belt_items_per_sec: effective_spec.items_per_sec,
            stack_size: options.belt_stack_size,
            pole_name: options.pole_name.clone(),
            inserter_name: options.inserter_name.clone(),
            long_inserter_name: options.long_inserter_name.clone(),
            output_inserter_name: options.output_inserter_name.clone(),
            double_row_threshold: options.double_row_threshold.max(2) as u32,
            max_bundle_lanes: effective_spec.bundle_size(),
            keep_bus_straight: options.keep_bus_straight,
            single_bus: options.single_bus,
            pace_recovery:generated.layout_report.paced_output.is_some(),
            include_port_labels: options.include_port_labels,
            include_sandbox_io: options.include_sandbox_io,
        };

        Ok(BlueprintExportResult {
            dense: layout.dense,
            machine_area: generated.plan.branches.iter().map(|branch| {
                let (w, h) = branch.footprint;
                branch.machine_count * w as usize * h as usize
            }).sum(),
            balanced_bands: generated.balanced_bands,
            production_lines,
            additional_machines: generated.layout_report.additional_machines,
            layout_comparison,
            blueprint_string: generated.blueprint_string,
            label: generated.layout_report.label,
            total_entities: generated.layout_report.total_entities,
            total_machines: generated.layout_report.total_machines,
            total_beacons: generated.layout_report.total_beacons,
            total_poles: generated.layout_report.total_poles,
            total_wires: generated.layout_report.total_wires,
            bus_item_rows: generated.plan.bus_opt.packed_item_rows,
            bus_fluid_rows: generated.plan.bus_opt.packed_fluid_rows,
            bounding_box: BlueprintBounds::from_tuple(generated.layout_report.bounding_box),
            compaction: generated.layout_report.compaction.map(|c| BlueprintCompactionSummary {
                folded: c.folded,
                straight_width: c.straight_width,
                baseline_bounds: BlueprintBounds::from_tuple(c.baseline_bounds),
            }),
            cold_start_loops: generated
                .plan
                .cold_start_loops
                .iter()
                .map(|l| BlueprintColdStartLoop {
                    recipes: l.recipes.clone(),
                    loop_items: l
                        .loop_items
                        .iter()
                        .map(|r| parse_blueprint_resource(r, false))
                        .collect(),
                    loop_fluids: l
                        .loop_fluids
                        .iter()
                        .map(|r| parse_blueprint_resource(r, true))
                        .collect(),
                    suggested_seed: parse_blueprint_resource(&l.suggested_seed, false),
                    seeds: l.seeds.iter().map(|seed| BlueprintColdStartSeed {
                        recipe: seed.recipe.clone(),
                        recipe_quality: seed.recipe_quality.clone(),
                        machine: seed.machine.clone(),
                        machine_quality: seed.machine_quality.clone(),
                        resource: parse_blueprint_resource(&seed.item, false),
                        fuel: seed.fuel,
                        per_machine: seed.per_machine,
                        machines: seed.machines,
                    }).collect(),
                })
                .collect(),
            converted_terrain_mechanics: generated
                .plan
                .converted_terrain_mechanics
                .iter()
                .map(|m| BlueprintConvertedTerrain {
                    kind: m.kind.clone(),
                    description: m.description.clone(),
                    amount: m.amount,
                    converted_outputs: map_port_flows(&m.converted_outputs, false),
                    converted_inputs: map_port_flows(&m.converted_inputs, false),
                })
                .collect(),
            ports: BlueprintPortSummary {
                external_items: map_port_flows(&generated.plan.external_items, false),
                external_fluids: map_port_flows(&generated.plan.external_fluids, true),
                target_outputs: map_port_flows(&generated.plan.target_outputs, false),
                overflow_items: map_port_flows(&generated.plan.overflow_items, false),
                overflow_fluids: map_port_flows(&generated.plan.overflow_fluids, true),
                terrain_demand_items: map_port_flows(&generated.plan.terrain_demand_items, false),
                terrain_demand_fluids: map_port_flows(&generated.plan.terrain_demand_fluids, true),
            },
            verification: BlueprintVerificationDetail {
                passed: v.passed,
                power_grid_components: v.power_grid_components,
                max_pipe_extent: v.max_pipe_extent,
                pipeline_limit: fluid_ports.pipeline_extent(),
                pipeline_extent_exceeded: v.pipeline_extent_exceeded.clone(),
                roundtrip_ok: v.roundtrip_ok,
                tile_collisions: v.tile_collisions.clone(),
                unpowered_entities: v.unpowered_entities.clone(),
                invalid_wires: v.invalid_wires.clone(),
                invalid_inserters: v.invalid_inserters.clone(),
                unpaired_undergrounds: v.unpaired_undergrounds.clone(),
                item_transport_errors: v.item_transport_errors.clone(),
                fluid_transport_errors: v.fluid_transport_errors.clone(),
                uncovered_beacons: v.uncovered_beacons.clone(),
                beacon_count_mismatches: v.beacon_count_mismatches.clone(),
            },
            effective_options,
            verification_passed: v.passed,
            verification_summary,
            warnings,
        })
    })
    .await
    .map_err(|e| format!("蓝图生成线程异常: {e}"))?
}

pub async fn open_project_file(
    host: &Arc<dyn Host>,
    path: String,
) -> Result<ProjectFileOpen, String> {
    let requested = path.clone();
    let canonical = tokio::task::spawn_blocking(move || dunce::canonicalize(&requested))
        .await
        .map_err(|error| error.to_string())?
        .map_err(|error| format!("无法打开工程「{path}」：{error}"))?;
    let path = canonical.to_string_lossy().into_owned();
    let state = host.state();
    let _guard = state.project_loads.lock(path.clone()).await;
    let known = state
        .project_files
        .lock()
        .map_err(|error| error.to_string())?
        .get(&path)
        .cloned()
        .unwrap_or_default();
    let existing = with_runtime(state, |runtime| {
        Ok(known
            .into_iter()
            .filter(|id| {
                runtime
                    .state
                    .document
                    .projects
                    .iter()
                    .any(|project| project.id == *id)
            })
            .collect::<Vec<_>>())
    })?;
    if !existing.is_empty() {
        return Ok(ProjectFileOpen {
            path,
            projects: existing,
            reused: true,
        });
    }
    let value =
        tokio::task::spawn_blocking(move || metatorio_runtime::parse_document_file(&canonical))
            .await
            .map_err(|error| error.to_string())?
            .map_err(|error| format!("读取工程「{path}」失败：{error}"))?;
    if metatorio_runtime::migrate::is_old_project_format(&value) {
        let active = with_runtime(state, |runtime| Ok(runtime.active_context().map(str::to_string)))?
            .ok_or_else(|| format!("旧版工程「{path}」需要游戏数据才能迁移品质和配方。请先加载对应游戏数据，再重新打开。"))?;
        ensure_context_loaded_offlock(state, &active).await?;
    } else {
        value
            .get("projects")
            .and_then(serde_json::Value::as_array)
            .filter(|projects| !projects.is_empty())
            .ok_or_else(|| format!("「{path}」不是有效工程：未包含任何项目。"))?;
        if let Some(version) = value
            .get("schema_version")
            .and_then(serde_json::Value::as_u64)
        {
            if version > metatorio_runtime::document::DOCUMENT_SCHEMA_VERSION as u64 {
                return Err(format!(
                    "工程「{path}」的格式版本 {version} 高于当前软件支持的版本，请更新软件。"
                ));
            }
        }
    }
    let projects = with_runtime(state, |runtime| {
        let before = runtime
            .state
            .document
            .projects
            .iter()
            .map(|project| project.id)
            .collect::<Vec<_>>();
        runtime
            .import_document_value(value)
            .map_err(|error| format!("导入工程「{path}」失败：{error}"))?;
        Ok(runtime
            .state
            .document
            .projects
            .iter()
            .filter(|project| !before.contains(&project.id))
            .map(|project| project.id)
            .collect::<Vec<_>>())
    })?;
    // 保存粒度为单个项目：合集文件打开后应分别另存为，避免单项目保存静默覆盖整个源合集。
    if projects.len() == 1 {
        state
            .project_paths
            .lock()
            .map_err(|error| error.to_string())?
            .insert(projects[0], path.clone());
    }
    state
        .project_files
        .lock()
        .map_err(|error| error.to_string())?
        .insert(path.clone(), projects.clone());
    emit(host, "document-changed", ());
    Ok(ProjectFileOpen {
        path,
        projects,
        reused: false,
    })
}

/// 保存项目到文件：锁内取文档快照 → 锁外原子写盘 → 锁内清 dirty。
///
/// 序列化 + 文件 IO 都不持 runtime 锁（大工程 JSON 序列化可能有几十毫秒，
/// 不该阻塞 MCP / GUI 的其它交互）。
pub(crate) async fn persist_project(
    state: &AppState,
    project: ProjectId,
    path: String,
) -> Result<(), String> {
    let document = with_runtime(state, |runtime| {
        runtime
            .document_for_save(project)
            .map_err(|error| error.to_string())
    })?;
    let write_path = PathBuf::from(&path);
    let saved_path = tokio::task::spawn_blocking(move || {
        metatorio_runtime::write_document_file(&document, &write_path)
            .map_err(|error| error.to_string())?;
        dunce::canonicalize(&write_path)
            .map(|path| path.to_string_lossy().into_owned())
            .map_err(|error| error.to_string())
    })
    .await
    .map_err(|error| error.to_string())??;
    with_runtime(state, |runtime| {
        runtime.mark_saved(project);
        Ok(())
    })?;
    if let Ok(mut paths) = state.project_paths.lock() {
        paths.insert(project, saved_path.clone());
    }
    if let Ok(mut files) = state.project_files.lock() {
        files.retain(|_, projects| {
            projects.retain(|id| *id != project);
            !projects.is_empty()
        });
        files.insert(saved_path, vec![project]);
    }
    Ok(())
}

/// 在锁外解析项目输入并计算可达性；仅当计算成功且版本与失效代次仍最新时回填缓存。
fn with_snapshot_accessibility<R, E>(
    host: &dyn Host,
    snapshot: &metatorio_runtime::ProjectSnapshot,
    compute: impl FnOnce(&metatorio_core::Accessibility) -> Result<R, E>,
) -> Result<R, E> {
    let accessibility = snapshot.resolve_accessibility();
    let result = compute(&accessibility)?;
    cache_snapshot_accessibility(host, snapshot, accessibility);
    Ok(result)
}

fn cache_snapshot_accessibility(
    host: &dyn Host,
    snapshot: &metatorio_runtime::ProjectSnapshot,
    accessibility: metatorio_core::Accessibility,
) {
    if let Ok(runtime) = host.state().runtime.lock() {
        runtime.cache_accessibility_if_current(
            snapshot.project,
            snapshot.revision,
            snapshot.accessibility_epoch,
            accessibility,
        );
    }
}

/// 项目级只读查询在阻塞任务汇合后同样按代次回填可达性缓存。
async fn read_project_accessibility<R: Send + 'static>(
    host: &Arc<dyn Host>,
    project: ProjectId,
    compute: impl FnOnce(&metatorio_runtime::ProjectSnapshot, &metatorio_core::Accessibility) -> R
    + Send
    + 'static,
) -> Result<R, String> {
    ensure_context_for_project_offlock(host.state(), project).await?;
    let snapshot = with_runtime(host.state(), |runtime| {
        runtime
            .project_snapshot(project)
            .map_err(|error| error.to_string())
    })?;
    let (snapshot, accessibility, result) = tokio::task::spawn_blocking(move || {
        let accessibility = snapshot.resolve_accessibility();
        let result = compute(&snapshot, &accessibility);
        (snapshot, accessibility, result)
    })
    .await
    .map_err(|error| error.to_string())?;
    cache_snapshot_accessibility(host.as_ref(), &snapshot, accessibility);
    Ok(result)
}

/// 锁外求解一个工厂：取快照（短锁）→ 后台线程求解 → 回填可达性缓存（短锁）。
///
/// 求解本身不持有 runtime 锁，因此 MCP 调用与 GUI 交互不会被长求解挡住；
/// 不同工厂的求解还能真正并行（见 [`solve_jobs`]）。
pub(crate) async fn solve_factory_offlock(
    host: &Arc<dyn Host>,
    state: &AppState,
    project: ProjectId,
    factory: FactoryId,
) -> Result<metatorio_runtime::SolveResult, String> {
    let snapshot_host = host.clone();
    let compute_host = host.clone();
    state
        .solve_jobs
        .run(
            (project, factory),
            move || {
                let state = snapshot_host.state();
                let runtime = state
                    .runtime
                    .lock()
                    .map_err(|_| "runtime 锁已损坏（poisoned）".to_string())?;
                runtime
                    .solve_snapshot_inputs(project, factory)
                    .map_err(|error| error.to_string())
            },
            move |snapshot| {
                with_snapshot_accessibility(compute_host.as_ref(), snapshot, |accessibility| {
                    metatorio_runtime::solve_snapshot_with(snapshot, accessibility)
                        .map_err(|error| error.to_string())
                })
            },
        )
        .await
}

pub async fn auto_plan_universe_offlock(
    host: &Arc<dyn Host>,
    state: &AppState,
    project: ProjectId,
    universe: metatorio_runtime::UniverseId,
) -> Result<metatorio_runtime::universe::UniverseSolveResult, metatorio_runtime::Diagnostic> {
    ensure_context_for_project_offlock(state, project).await?;
    let progress = crate::auto_plan_progress::PlanningProgress::start_universe(
        host.clone(),
        project,
        universe,
    );
    let observe = progress.observer();
    let take = host.clone();
    let cache = host.clone();
    let (snapshot, mechanics, report) = state
        .universe_plan_jobs
        .run(
            (project, FactoryId(universe.0)),
            move || {
                with_runtime(take.state(), |r| {
                    r.universe_snapshot_inputs(project, universe)
                        .map_err(|e| e.to_string())
                })
                .map_err(metatorio_runtime::Diagnostic::from)
            },
            move |snapshot| {
                with_snapshot_accessibility(cache.as_ref(), snapshot, |accessibility| {
                    let (mechanics, report) =
                        metatorio_runtime::solve::plan_universe_with_progress(
                            snapshot,
                            accessibility,
                            &observe,
                        )
                        .map_err(metatorio_runtime::Diagnostic::from)?;
                    Ok((snapshot.clone(), mechanics, report))
                })
            },
        )
        .await?;
    let written = with_runtime(state, |runtime| {
        if !runtime.universe_document_matches(&snapshot) {
            return Err("该宇宙工厂或项目设置在规划期间被修改，已放弃回写，请重试".into());
        }
        runtime
            .state
            .apply_universe_auto_plan(project, universe, mechanics)
            .map_err(|e| e.to_string())
    })?;
    for command in &written.commands {
        if !matches!(command, RuntimeCommand::RecomputeUniverse { .. }) {
            let outcome = Box::pin(execute_command(host, state, command)).await;
            if !outcome.errors.is_empty() {
                return Err(outcome
                    .diagnostics
                    .into_iter()
                    .next()
                    .unwrap_or_else(|| outcome.errors.join("\n").into()));
            }
        }
    }
    let mut result = solve_universe_offlock(host, state, project, universe).await?;
    metatorio_runtime::solve::attach_universe_plan_report(&mut result, report);
    emit(host, "universe-solve-result", result.clone());
    let revision = with_runtime(state, |r| Ok(r.state.revision))?;
    emit(host, "document-changed", revision);
    Ok(result)
}

pub async fn universe_preview_offlock(
    host: &Arc<dyn Host>,
    project: ProjectId,
    universe: metatorio_runtime::UniverseId,
) -> Result<metatorio_runtime::universe::UniversePreview, String> {
    ensure_context_for_project_offlock(host.state(), project).await?;
    let host = host.clone();
    tokio::task::spawn_blocking(move || {
        let runtime = host.state().runtime.lock().map_err(|e| e.to_string())?;
        let snapshot = runtime
            .project_snapshot(project)
            .map_err(|e| e.to_string())?;
        let document = runtime
            .state
            .universe(project, universe)
            .map_err(|e| e.to_string())?
            .clone();
        drop(runtime);
        Ok(metatorio_runtime::universe::preview_universe(
            &snapshot.store,
            &snapshot.project_doc,
            &document,
            &snapshot.resolve_accessibility(),
        ))
    })
    .await
    .map_err(|e| e.to_string())?
}

/// 锁外求解一个宇宙工厂：锁内只取快照，重型 LP 在阻塞线程池执行。
pub async fn solve_universe_offlock(
    host: &Arc<dyn Host>,
    state: &AppState,
    project: ProjectId,
    universe: metatorio_runtime::UniverseId,
) -> Result<metatorio_runtime::universe::UniverseSolveResult, String> {
    ensure_context_for_project_offlock(state, project).await?;
    let take = host.clone();
    let cache = host.clone();
    state
        .universe_jobs
        .run(
            (project, FactoryId(universe.0)),
            move || {
                with_runtime(take.state(), |r| {
                    r.universe_snapshot_inputs(project, universe)
                        .map_err(|e| e.to_string())
                })
            },
            move |snapshot| {
                with_snapshot_accessibility(cache.as_ref(), snapshot, |accessibility| {
                    snapshot.solve_with(accessibility)
                })
            },
        )
        .await
}

/// 一条（或一组嵌套）命令的执行结果。
///
/// 失败时 GUI 侧已经 `emit` 了错误事件；`errors` 是给**发起方**（MCP 工具、
/// 未来的其它适配层）的显式回执——否则调用方只能看到 `solve: null`，无法区分
/// 「无解」「参数无效」「什么都没做」。
#[derive(Default)]
pub(crate) struct CommandOutcome {
    /// 求解类命令的结构化产出。
    effect: Option<metatorio_runtime::CommandEffect>,
    /// 失败信息（按发生顺序累积；GUI 事件不受影响）。
    errors: Vec<String>,
    diagnostics: Vec<metatorio_runtime::Diagnostic>,
}

impl CommandOutcome {
    fn done(effect: Option<metatorio_runtime::CommandEffect>) -> Self {
        Self {
            effect,
            errors: Vec::new(),
            diagnostics: Vec::new(),
        }
    }

    fn failed(error: impl Into<metatorio_runtime::Diagnostic>) -> Self {
        let diagnostic = error.into();
        Self {
            effect: None,
            errors: vec![diagnostic.message.clone()],
            diagnostics: vec![diagnostic],
        }
    }

    /// 合并嵌套命令的结果：保留第一个求解产出，错误全部累积。
    fn absorb(&mut self, other: CommandOutcome) {
        if self.effect.is_none() {
            self.effect = other.effect;
        }
        self.errors.extend(other.errors);
        self.diagnostics.extend(other.diagnostics);
    }
}

/// 逐条执行命令并汇总结果：第一个求解产出、命令的 JSON 序列化、全部错误。
///
/// 抽出来是为了让「命令执行 → 工具回执」的汇总逻辑可单测（不需要 Tauri
/// AppHandle：执行器由调用方以闭包注入）。
pub(crate) async fn run_commands<F, Fut>(
    commands: &[RuntimeCommand],
    mut execute: F,
) -> (
    Option<metatorio_runtime::SolveResult>,
    Option<metatorio_runtime::universe::UniverseSolveResult>,
    Vec<serde_json::Value>,
    Vec<String>,
    Vec<metatorio_runtime::Diagnostic>,
)
where
    F: FnMut(&RuntimeCommand) -> Fut,
    Fut: std::future::Future<Output = CommandOutcome>,
{
    let mut solve = None;
    let mut universe_solve = None;
    let mut serialized = Vec::new();
    let mut errors = Vec::new();
    let mut diagnostics = Vec::new();
    for command in commands {
        let outcome = execute(command).await;
        match outcome.effect {
            Some(metatorio_runtime::CommandEffect::Solve(result)) => {
                if solve.is_none() {
                    solve = Some(result);
                }
            }
            Some(metatorio_runtime::CommandEffect::UniverseSolve(result)) => {
                if universe_solve.is_none() {
                    universe_solve = Some(result);
                }
            }
            _ => {}
        }
        errors.extend(outcome.errors);
        diagnostics.extend(outcome.diagnostics);
        if let Ok(value) = serde_json::to_value(command) {
            serialized.push(value);
        }
    }
    (solve, universe_solve, serialized, errors, diagnostics)
}

fn emit_factory_solve_error(
    host: &Arc<dyn Host>,
    project: ProjectId,
    factory: FactoryId,
    revision: u64,
    error: impl Into<metatorio_runtime::Diagnostic>,
) {
    emit(
        host,
        "solve-error",
        crate::events::FactorySolveError {
            project,
            factory,
            revision,
            diagnostic: error.into(),
        },
    );
}

/// 在共享运行时上执行单条 [`RuntimeCommand`] 的副作用，并广播常规事件使 GUI 保持同步。
///
/// 每条分支只在自己的**短临界区**内持锁；求解（Recompute / AutoPlan）与
/// 文件/上下文 IO 都在锁外进行，因此本函数是 `async` 的。
///
/// 返回 [`CommandOutcome`]：求解类命令带上 `CommandEffect` 供 MCP 等非 GUI
/// 消费方直接取用；任何失败都会记录在 `errors` 里（同时仍 emit 事件）。
pub(crate) async fn execute_command(
    host: &Arc<dyn Host>,
    state: &AppState,
    command: &RuntimeCommand,
) -> CommandOutcome {
    let command_revision = with_runtime(state, |runtime| Ok(runtime.state.revision)).unwrap_or(0);
    match command {
        RuntimeCommand::RecomputeUniverse { project, universe } => {
            match solve_universe_offlock(host, state, *project, *universe).await {
                Ok(result) => {
                    emit(host, "universe-solve-result", result.clone());
                    CommandOutcome::done(Some(metatorio_runtime::CommandEffect::UniverseSolve(
                        result,
                    )))
                }
                Err(error) => {
                    emit(
                        host,
                        "universe-solve-error",
                        crate::events::UniverseSolveError {
                            project: *project,
                            universe: *universe,
                            revision: command_revision,
                            message: error.clone(),
                        },
                    );
                    CommandOutcome::failed(error)
                }
            }
        }
        RuntimeCommand::AutoPlanUniverse { project, universe } => {
            match Box::pin(auto_plan_universe_offlock(host, state, *project, *universe)).await {
                Ok(r) => {
                    CommandOutcome::done(Some(metatorio_runtime::CommandEffect::UniverseSolve(r)))
                }
                Err(e) => CommandOutcome::failed(e),
            }
        }
        RuntimeCommand::CleanupUniverse {
            project,
            universe,
            action,
        } => {
            if let Err(e) = ensure_context_for_project_offlock(state, *project).await {
                return CommandOutcome::failed(e);
            }
            let snapshot = match with_runtime(state, |r| {
                r.universe_snapshot_inputs(*project, *universe)
                    .map_err(|e| e.to_string())
            }) {
                Ok(s) => s,
                Err(e) => return CommandOutcome::failed(e),
            };
            let result = match solve_universe_offlock(host, state, *project, *universe).await {
                Ok(r) => r,
                Err(e) => return CommandOutcome::failed(e),
            };
            let metatorio_runtime::universe::UniverseSolveStatus::Solved { mechanics, .. } =
                result.status
            else {
                return CommandOutcome::failed("当前求解未成功，拒绝清理机制");
            };
            let used = mechanics
                .into_iter()
                .map(|m| (m.mechanic, m.amount))
                .collect();
            let written = with_runtime(state, |r| {
                if !r.universe_document_matches(&snapshot) {
                    return Err("清理期间文档已变化，已放弃清理".into());
                }
                r.state
                    .apply_universe_cleanup(*project, *universe, *action, &used)
                    .map_err(|e| e.to_string())
            });
            match written {
                Err(e) => CommandOutcome::failed(e),
                Ok(w) => {
                    let mut out = CommandOutcome::default();
                    for c in &w.commands {
                        out.absorb(Box::pin(execute_command(host, state, c)).await);
                    }
                    out
                }
            }
        }
        RuntimeCommand::RepairUniverseMechanic {
            project,
            universe,
            mechanic,
            compat,
            clamp,
        } => {
            if let Err(e) = ensure_context_for_project_offlock(state, *project).await {
                return CommandOutcome::failed(e);
            }
            match with_runtime(state, |r| {
                if *compat {
                    ensure_machine_compat_scoped(
                        state,
                        r,
                        *project,
                        FactoryId(universe.0),
                        *mechanic,
                        Some(*universe),
                    )?;
                }
                if *clamp {
                    clamp_modules_scoped(
                        state,
                        r,
                        *project,
                        FactoryId(universe.0),
                        *mechanic,
                        Some(*universe),
                    )?;
                }
                Ok(())
            }) {
                Ok(()) => CommandOutcome::default(),
                Err(e) => CommandOutcome::failed(e),
            }
        }
        RuntimeCommand::Recompute { project, factory } => {
            let (project, factory) = (*project, *factory);
            // 先确保项目的上下文 store 在内存里（读盘在锁外完成）。
            if let Err(error) = ensure_context_for_project_offlock(state, project).await {
                emit_factory_solve_error(host, project, factory, command_revision, error.clone());
                return CommandOutcome::failed(error);
            }
            // 锁外求解。
            match solve_factory_offlock(host, state, project, factory).await {
                Ok(result) => {
                    emit(host, "solve-result", result.clone());
                    CommandOutcome::done(Some(metatorio_runtime::CommandEffect::Solve(result)))
                }
                Err(error) => {
                    emit_factory_solve_error(
                        host,
                        project,
                        factory,
                        command_revision,
                        error.clone(),
                    );
                    CommandOutcome::failed(error)
                }
            }
        }
        RuntimeCommand::EnsureMachineCompat {
            project,
            factory,
            mechanic,
        } => {
            // 内部一致性修复（best-effort）：失败只记日志，不作为本次操作的
            // 失败回执，否则每次普通编辑都可能被无关的修复失败污染。
            let (project, factory, mechanic) = (*project, *factory, *mechanic);
            if let Err(error) = with_runtime(state, |runtime| {
                ensure_machine_compat(state, runtime, project, factory, mechanic)
            }) {
                eprintln!("机器兼容性兜底失败：{error}");
            }
            CommandOutcome::default()
        }
        RuntimeCommand::EnsureQualityLimit { project } => {
            let project = *project;
            if let Err(error) = with_runtime(state, |runtime| {
                ensure_quality_limit(state, runtime, project)
            }) {
                eprintln!("quality limit auto-raise failed: {error}");
            }
            CommandOutcome::default()
        }
        RuntimeCommand::ClampModules {
            project,
            factory,
            mechanic,
        } => {
            let (project, factory, mechanic) = (*project, *factory, *mechanic);
            if let Err(error) = with_runtime(state, |runtime| {
                clamp_modules(state, runtime, project, factory, mechanic)
            }) {
                eprintln!("module clamp failed: {error}");
            }
            CommandOutcome::default()
        }
        RuntimeCommand::Persist { project, path } => {
            let project = *project;
            let path = path
                .clone()
                .or_else(|| state.project_paths.lock().ok()?.get(&project).cloned());
            let Some(path) = path else {
                // 无路径且未记住路径的持久化工单为空操作：这是**自动
                // 落盘**的路径（元数据变更），未保存过的新项目不该报错。
                return CommandOutcome::default();
            };
            // 锁外序列化 + 写盘。
            match persist_project(state, project, path).await {
                Ok(()) => CommandOutcome::default(),
                Err(error) => {
                    eprintln!("persist failed: {error}");
                    CommandOutcome::failed(format!("保存项目 {} 失败: {error}", project.0))
                }
            }
        }
        RuntimeCommand::SaveProject { project } => {
            // 显式保存（ApplicationAction::SaveProject）：没有记忆路径时必须报错，
            // 否则 agent 会把静默 no-op 当成保存成功。
            let project = *project;
            let path = state
                .project_paths
                .lock()
                .ok()
                .and_then(|paths| paths.get(&project).cloned());
            let Some(path) = path else {
                let error = format!(
                    "项目 {} 尚无保存路径：请先用 save-project-as 指定路径",
                    project.0
                );
                return CommandOutcome::failed(error);
            };
            match persist_project(state, project, path).await {
                Ok(()) => CommandOutcome::default(),
                Err(error) => {
                    CommandOutcome::failed(format!("保存项目 {} 失败: {error}", project.0))
                }
            }
        }
        RuntimeCommand::LoadGameContext {
            executable_path,
            mod_path,
        } => {
            match load_game_context_and_activate(host, state, executable_path, mod_path.as_deref())
                .await
            {
                Ok(_) => {
                    emit_contexts_changed(host, state, None);
                    CommandOutcome::default()
                }
                Err(error) => {
                    emit(host, "context-error", error.clone());
                    CommandOutcome::failed(error)
                }
            }
        }
        RuntimeCommand::LoadCachedContext => {
            // 恢复最近创建的上下文。
            let newest = state.contexts.lock().ok().and_then(|registry| {
                registry
                    .meta
                    .values()
                    .max_by_key(|meta| meta.created_at)
                    .map(|meta| meta.id.clone())
            });
            match newest {
                Some(id) => {
                    // 读盘解析在锁外完成。
                    match ensure_context_loaded_offlock(state, &id).await {
                        Ok(()) => {
                            let _ = with_runtime(state, |runtime| {
                                runtime.set_active_context(Some(id.clone()));
                                Ok(())
                            });
                            emit_contexts_changed(host, state, None);
                            CommandOutcome::default()
                        }
                        Err(error) => {
                            emit(host, "context-error", error.clone());
                            CommandOutcome::failed(error)
                        }
                    }
                }
                None => {
                    let error = "没有缓存的游戏数据".to_string();
                    emit(host, "context-error", error.clone());
                    CommandOutcome::failed(error)
                }
            }
        }
        RuntimeCommand::SetActiveContext { context } => {
            match activate_context(host, context.clone()).await {
                Ok(_) => CommandOutcome::default(),
                Err(error) => {
                    emit(host, "context-error", error.clone());
                    CommandOutcome::failed(error)
                }
            }
        }
        RuntimeCommand::RenameContext { id, name } => {
            match rename_registered_context(host, id.clone(), name.clone()).await {
                Ok(_) => CommandOutcome::default(),
                Err(error) => {
                    emit(host, "context-error", error.clone());
                    CommandOutcome::failed(error)
                }
            }
        }
        RuntimeCommand::DeleteContext { id } => {
            match delete_registered_context(host, id.clone()).await {
                Ok(_) => CommandOutcome::default(),
                Err(error) => {
                    emit(host, "context-error", error.clone());
                    CommandOutcome::failed(error)
                }
            }
        }
        RuntimeCommand::Cleanup {
            project,
            factory,
            action,
        } => {
            let (project, factory, action) = (*project, *factory, *action);
            if let Err(error) = ensure_context_for_project_offlock(state, project).await {
                emit_factory_solve_error(host, project, factory, command_revision, error.clone());
                return CommandOutcome::failed(error);
            }
            // 1) 锁外求解（清理规则基于求解结果）。
            let solved = match solve_factory_offlock(host, state, project, factory).await {
                Ok(result) => result,
                Err(error) => {
                    emit_factory_solve_error(
                        host,
                        project,
                        factory,
                        command_revision,
                        error.clone(),
                    );
                    return CommandOutcome::failed(error);
                }
            };
            // 2) 锁内按用量回写（走 reducer 收尾：revision/dirty/Persist/Recompute）。
            //    求解没成功时拒绝清理：没有"用没用"的信息，空表会把机制删光。
            let Some(used) = metatorio_runtime::solve::mechanic_usage(&solved) else {
                let error = "当前求解未成功（NotSolved），拒绝清理机制".to_string();
                emit_factory_solve_error(host, project, factory, command_revision, error.clone());
                return CommandOutcome::failed(error);
            };
            let commands = match with_runtime(state, |runtime| {
                runtime
                    .state
                    .apply_cleanup(project, factory, action, &used)
                    .map(|outcome| outcome.commands)
                    .map_err(|error| error.to_string())
            }) {
                Ok(commands) => commands,
                Err(error) => {
                    emit_factory_solve_error(
                        host,
                        project,
                        factory,
                        command_revision,
                        error.clone(),
                    );
                    return CommandOutcome::failed(error);
                }
            };
            // 3) 执行回写产生的命令（落盘 + 重解）。
            let mut outcome = CommandOutcome::default();
            for command in &commands {
                outcome.absorb(Box::pin(execute_command(host, state, command)).await);
            }
            outcome
        }
        RuntimeCommand::AutoPlan { project, factory } => {
            // 自动规划：枚举候选 → LP → 回写被选中的机制 → 重解。
            let (project, factory) = (*project, *factory);
            let progress =
                crate::auto_plan_progress::PlanningProgress::start(host.clone(), project, factory);
            let observe_progress = progress.observer();
            if let Err(error) = ensure_context_for_project_offlock(state, project).await {
                emit_factory_solve_error(host, project, factory, command_revision, error.clone());
                return CommandOutcome::failed(error);
            }
            // 1) 锁外枚举 + 求解（真实 dump 上可能数十秒，绝不持锁）。
            let snapshot_host = host.clone();
            let compute_host = host.clone();
            let planned = state
                .autoplan_jobs
                .run(
                    (project, factory),
                    move || {
                        let state = snapshot_host.state();
                        let runtime = state
                            .runtime
                            .lock()
                            .map_err(|_| "runtime 锁已损坏（poisoned）".to_string())?;
                        runtime
                            .solve_snapshot_inputs(project, factory)
                            .map_err(metatorio_runtime::Diagnostic::from)
                    },
                    move |snapshot| {
                        with_snapshot_accessibility(
                            compute_host.as_ref(),
                            snapshot,
                            |accessibility| {
                                let (mechanics, auto_report) =
                                    metatorio_runtime::solve::plan_auto_plan_with_progress(
                                        snapshot,
                                        accessibility,
                                        &observe_progress,
                                    )
                                    .map_err(metatorio_runtime::Diagnostic::from)?;
                                Ok((snapshot.clone(), mechanics, auto_report))
                            },
                        )
                    },
                )
                .await;
            let (snapshot, mechanics, auto_report) = match planned {
                Ok(planned) => planned,
                Err(error) => {
                    emit_factory_solve_error(
                        host,
                        project,
                        factory,
                        command_revision,
                        error.clone(),
                    );
                    return CommandOutcome::failed(error);
                }
            };
            // 2) 锁内回写：目标工厂/项目设置必须与快照一致，否则会覆盖用户在
            //    规划期间的编辑（其它工厂的改动不影响——见 document_matches）。
            //
            //    `apply_auto_plan` 除了替换机制，还会把工厂标记为**严格供给**：
            //    规划本身就是按严格供给算的，文档不跟着落到同一模式的话，之后
            //    任何一次普通重解都会给出另一套结果（人和 agent 反复踩这个坑）。
            //    机制与标记都没变时它返回 `changed = false`，此时直接重解回传
            //    （大概率命中缓存），省掉 revision bump / 落盘。
            let written = with_runtime(state, |runtime| {
                if !runtime.document_matches(&snapshot) {
                    return Err(
                        "该工厂或项目设置在自动规划期间被修改，已放弃本次回写，请重试".to_string(),
                    );
                }
                runtime
                    .state
                    .apply_auto_plan(project, factory, mechanics)
                    .map_err(|error| error.to_string())
            });
            let written = match written {
                Ok(written) => written,
                Err(error) => {
                    emit_factory_solve_error(
                        host,
                        project,
                        factory,
                        command_revision,
                        error.clone(),
                    );
                    return CommandOutcome::failed(error);
                }
            };
            if !written.changed {
                return match solve_factory_offlock(host, state, project, factory).await {
                    Ok(mut result) => {
                        attach_auto_plan_report(&mut result, auto_report);
                        emit(host, "solve-result", result.clone());
                        CommandOutcome::done(Some(metatorio_runtime::CommandEffect::Solve(result)))
                    }
                    Err(error) => {
                        emit_factory_solve_error(
                            host,
                            project,
                            factory,
                            command_revision,
                            error.clone(),
                        );
                        CommandOutcome::failed(error)
                    }
                };
            }
            // 3) 执行回写产生的命令（落盘 + 重解），并让 GUI 重新拉取文档。
            let mut outcome = CommandOutcome::default();
            for command in &written.commands {
                outcome.absorb(Box::pin(execute_command(host, state, command)).await);
            }
            // 回写产生的重解结果里补上本次自动规划的候选过滤决策。
            if let Some(metatorio_runtime::CommandEffect::Solve(result)) = outcome.effect.as_mut() {
                attach_auto_plan_report(result, auto_report);
            }
            outcome
        }
        RuntimeCommand::LoadProject { path } => match open_project_file(host, path.clone()).await {
            Ok(_) => CommandOutcome::default(),
            Err(error) => CommandOutcome::failed(error),
        },
        RuntimeCommand::CloseProject { project } => {
            let project = *project;
            let outcome = with_runtime(state, |runtime| {
                runtime
                    .state
                    .close_project(project)
                    .map(|outcome| outcome.commands)
                    .map_err(|error| error.to_string())
            });
            if let Ok(mut paths) = state.project_paths.lock() {
                paths.remove(&project);
            }
            match outcome {
                Ok(commands) => {
                    let mut outcome = CommandOutcome::default();
                    for command in &commands {
                        outcome.absorb(Box::pin(execute_command(host, state, command)).await);
                    }
                    outcome
                }
                Err(error) => {
                    eprintln!("close project failed: {error}");
                    CommandOutcome::failed(format!("关闭项目 {} 失败: {error}", project.0))
                }
            }
        }
        // 以下命令目前只有消息侧定义、没有实现（GUI 分别走 `suggest` /
        // `implicit_sources` 等独立 Tauri 命令，更新走 tauri-plugin-updater 的
        // JS 插件）。保留显式分支而不是 `_ =>`，这样新增 RuntimeCommand 变体会在
        // 编译期暴露；调用方也应收到明确的「未实现」而不是静默成功。
        RuntimeCommand::RequestSuggestions { .. } => {
            CommandOutcome::failed("request-suggestions 未实现（GUI 走 suggest 命令）")
        }
        RuntimeCommand::ReplaceExternalInputs { .. } => {
            CommandOutcome::failed("replace-external-inputs 未实现（GUI 走 implicit_sources 命令）")
        }
        RuntimeCommand::CheckForUpdate => {
            CommandOutcome::failed("check-for-update 未实现（前端走 updater 插件）")
        }
        RuntimeCommand::InstallUpdate => {
            CommandOutcome::failed("install-update 未实现（前端走 updater 插件）")
        }
        RuntimeCommand::RestartAfterUpdate => {
            CommandOutcome::failed("restart-after-update 未实现（前端走 updater 插件）")
        }
    }
}

/// 确保项目上下文已载入：读盘解析在锁外完成。
pub(crate) async fn ensure_context_for_project_offlock(
    state: &AppState,
    project: ProjectId,
) -> Result<(), String> {
    let context_id = with_runtime(state, |runtime| {
        Ok(runtime
            .state
            .project(project)
            .map_err(|error| error.to_string())?
            .context_id
            .clone()
            .or_else(|| runtime.active_context().map(str::to_string)))
    })?;
    if let Some(id) = context_id {
        ensure_context_loaded_offlock(state, &id).await?;
    }
    Ok(())
}

// ── 命令实现（原先的 #[tauri::command]，现由 src-tauri 的薄包装调用）──

pub async fn load_bundled_dump(host: &Arc<dyn Host>) -> Result<ContextInfo, String> {
    let state = host.state();
    let info = register_context_and_activate(
        state,
        "内置示例".to_string(),
        // 内嵌 dump：不知道它出自哪个游戏版本、开了哪些 mod —— 留空，不猜。
        None,
        Vec::new(),
        DEMO_DUMP.as_bytes(),
        None,
        IconSource::None,
    )
    .await?;
    emit_contexts_changed(host, state, None);
    Ok(info)
}

pub async fn load_game_context(
    host: &Arc<dyn Host>,
    executable_path: String,
    mod_dir: Option<String>,
) -> Result<ContextInfo, String> {
    let state = host.state();
    let info =
        load_game_context_and_activate(host, state, &executable_path, mod_dir.as_deref()).await?;
    emit_contexts_changed(host, state, None);
    Ok(info)
}

pub async fn load_dump(host: &Arc<dyn Host>, path: String) -> Result<ContextInfo, String> {
    // 读盘 + 目录探测放在阻塞线程池（dump 可能几十 MB）。
    let (name, raw, locale_raw, icon) = tokio::task::spawn_blocking(move || {
        let raw = std::fs::read(&path).map_err(|error| error.to_string())?;
        let name = Path::new(&path)
            .file_stem()
            .and_then(|stem| stem.to_str())
            .unwrap_or("dump")
            .to_string();
        // 翻译：dump 旁的游戏导出目录里通常有多个 `{category}-locale.json`。
        let locale_raw = {
            let map = Path::new(&path)
                .parent()
                .map(collect_locale_map)
                .unwrap_or_default();
            if map.is_empty() {
                None
            } else {
                serde_json::to_vec(&map).ok()
            }
        };
        // 图标根：优先 dump 旁的 icons/（旧约定），否则 dump 所在目录本身
        // （导出时类型目录直接位于 script-output 根下）。
        let icon = match Path::new(&path).parent() {
            Some(parent) => {
                let sibling = parent.join("icons");
                if sibling.is_dir() {
                    IconSource::Copy(sibling)
                } else if parent.join("item").is_dir() {
                    IconSource::Copy(parent.to_path_buf())
                } else {
                    IconSource::None
                }
            }
            None => IconSource::None,
        };
        Ok::<_, String>((name, raw, locale_raw, icon))
    })
    .await
    .map_err(|error| error.to_string())??;
    let state = host.state();
    // 用户自备 dump：不知道游戏版本与 mod 名单（dump 里没有这些信息）——留空，不猜。
    let info = register_context_and_activate(
        state,
        name,
        None,
        Vec::new(),
        &raw,
        locale_raw.as_deref(),
        icon,
    )
    .await?;
    emit_contexts_changed(host, state, None);
    Ok(info)
}

pub fn list_contexts(state: &AppState) -> ContextList {
    context_list(state)
}

pub fn icon(state: &AppState, ty: String, name: String, context_id: String) -> Option<Vec<u8>> {
    if context_id.is_empty() {
        return None;
    }
    let cache_root = {
        let registry = state.contexts.lock().ok()?;
        registry.icon_root(&context_id)
    };
    if !cache_root.is_dir() {
        return None;
    }
    let candidates: Vec<String> = if ty == "quality" {
        // 品质图标只有 quality/ 目录；回退到 item/entity 会显示错误的物品图标。
        vec![format!("quality/{name}.png")]
    } else if ty == "planet" {
        // Factorio 的 --dump-icon-sprites 把星球图标导出到 space-location/
        // 目录（星球原型属于 space-location 类型），而不是 planet/。
        vec![
            format!("space-location/{name}.png"),
            format!("planet/{name}.png"),
            format!("item/{name}.png"),
            format!("entity/{name}.png"),
        ]
    } else {
        vec![
            format!("{ty}/{name}.png"),
            format!("item/{name}.png"),
            format!("entity/{name}.png"),
        ]
    };
    for candidate in candidates {
        let path = cache_root.join(candidate);
        if path.is_file()
            && let Ok(bytes) = std::fs::read(path)
        {
            return Some(bytes);
        }
    }
    None
}

pub async fn catalog_index(
    host: &Arc<dyn Host>,
    context_id: String,
) -> Result<CatalogIndex, String> {
    let state = host.state();
    catalog_index_for(state, &context_id).await
}

pub async fn implicit_sources(
    host: &Arc<dyn Host>,
    project: ProjectId,
    factory: FactoryId,
) -> Result<Vec<DualVar>, String> {
    let state = host.state();
    let snapshot = factory_snapshot(state, project, factory).await?;
    tokio::task::spawn_blocking(move || {
        let factory_doc = &snapshot.factory_doc;
        let Some(planet) = factory_doc.settings.planet.as_deref() else {
            return Vec::new();
        };
        let mut implicit = metatorio_runtime::planet::implicit_source_flows(
            &snapshot.store,
            planet,
            factory_doc.settings.surface.as_deref(),
        );
        for input in &factory_doc.external_inputs {
            implicit.shift_remove(&input.flow);
        }
        let mut keys: Vec<DualVar> = implicit.keys().cloned().collect();
        keys.sort_by_cached_key(|flow| format!("{flow:?}"));
        keys
    })
    .await
    .map_err(|error| error.to_string())
}

pub async fn suggest(
    host: &Arc<dyn Host>,
    context_id: String,
    flow: DualVar,
) -> Result<Vec<Suggestion>, String> {
    let state = host.state();
    suggest_for(state, &context_id, flow).await
}

pub async fn mechanic_flow(
    host: &Arc<dyn Host>,
    project: ProjectId,
    factory: FactoryId,
    mechanic: MechanicId,
) -> Result<Vec<(DualVar, f64)>, String> {
    let state = host.state();
    mechanic_flow_for(state, project, factory, mechanic).await
}

pub async fn solar_balance(
    host: &Arc<dyn Host>,
    project: ProjectId,
    factory: FactoryId,
    mechanic: MechanicId,
) -> Result<Option<metatorio_core::SolarBalance>, String> {
    let state = host.state();
    let snapshot = factory_snapshot(state, project, factory).await?;
    tokio::task::spawn_blocking(move || {
        let accessibility = snapshot.resolve_accessibility();
        let store = &snapshot.store;
        let factory_doc = &snapshot.factory_doc;
        let entry = factory_doc
            .mechanics
            .iter()
            .find(|entry| entry.id == mechanic)
            .ok_or("机制不存在")?;
        let Mechanic::Solar(mechanic) = &entry.mechanic else {
            return Ok(None);
        };
        let mut game = metatorio_runtime::solve::make_game_state_with_accessibility(
            store,
            &snapshot.project_doc,
            &accessibility,
        );
        metatorio_runtime::solve::apply_environment_to_game_state(
            store,
            &mut game,
            factory_doc.settings.planet.as_deref(),
            factory_doc.settings.surface.as_deref(),
        );
        let context = metatorio_core::Context::new(store, &game);
        Ok(metatorio_core::solar_balance(&context, mechanic))
    })
    .await
    .map_err(|error| error.to_string())?
}

pub async fn allowed_modules(
    host: &Arc<dyn Host>,
    context_id: String,
    machine_kind: String,
    machine: String,
    recipe: Option<String>,
) -> Result<Vec<String>, String> {
    if context_id.is_empty() {
        return Ok(Vec::new());
    }
    let state = host.state();
    let store = context_store_arc(state, &context_id).await?;
    tokio::task::spawn_blocking(move || {
        let Some(record) = store.get(PrototypeGroup::Entity, &machine) else {
            return Vec::new();
        };
        // 收集机器/采矿机/插件塔的插件类别与效果限制。
        let (categories, effects) = match machine_kind.as_str() {
            "mining-machine" => record
                .component::<MiningDrillComponent>()
                .map(|drill| {
                    (
                        drill.allowed_module_categories.clone(),
                        drill.allowed_effects,
                    )
                })
                .unwrap_or((None, None)),
            "beacon" => record
                .component::<BeaconComponent>()
                .map(|beacon| {
                    (
                        beacon.allowed_module_categories.clone(),
                        beacon.allowed_effects,
                    )
                })
                .unwrap_or((None, None)),
            _ => record
                .component::<CraftingMachineComponent>()
                .map(|machine| {
                    (
                        machine.allowed_module_categories.clone(),
                        machine.allowed_effects,
                    )
                })
                .unwrap_or((None, None)),
        };
        let recipe_component = recipe.as_deref().and_then(|name| {
            store
                .get(PrototypeGroup::Recipe, name)
                .and_then(|record| record.component::<RecipeComponent>())
        });
        let mut out = Vec::new();
        for item_record in store.group(PrototypeGroup::Item) {
            let Some(module) = item_record.component::<ModuleComponent>() else {
                continue;
            };
            if auto_plan::module_allowed(module, &categories, &effects, recipe_component) {
                out.push(item_record.name.clone());
            }
        }
        // 稳定排序（catalog 顺序由 order 决定，这里按名称保证可预测）。
        out.sort();
        out
    })
    .await
    .map_err(|error| error.to_string())
}

pub fn prototype_detail(
    state: &AppState,
    context_id: String,
    kind: String,
    name: String,
) -> Result<Option<PrototypeDetail>, String> {
    let mut runtime = state
        .runtime
        .lock()
        .map_err(|_| "runtime 锁已损坏（poisoned）".to_string())?;
    if context_id.is_empty() {
        return Ok(None);
    }
    ensure_context_loaded(state, &mut runtime, &context_id)?;
    let store = runtime
        .context_store_by_id(&context_id)
        .ok_or("上下文未载入")?;
    let record = match kind.as_str() {
        "item" | "module" => store.get(PrototypeGroup::Item, &name),
        "fluid" => store.get(PrototypeGroup::Fluid, &name),
        "recipe" => store.get(PrototypeGroup::Recipe, &name),
        "technology" => store.get(PrototypeGroup::Technology, &name),
        "planet" => store.get(PrototypeGroup::Planet, &name),
        "surface" => store.get(PrototypeGroup::Surface, &name),
        "quality" => store.get(PrototypeGroup::Quality, &name),
        "tile" => store.get(PrototypeGroup::Tile, &name),
        _ => store.get(PrototypeGroup::Entity, &name),
    };
    let Some(record) = record else {
        return Ok(None);
    };
    let locale = locale_map_of(state, &context_id);
    let mut detail = PrototypeDetail {
        name: record.name.clone(),
        localized_name: localized_name(&locale, &kind, &record.name),
        kind: kind.clone(),
        ..Default::default()
    };
    if let Some(base) = record.component::<PrototypeBaseComponent>() {
        detail.subgroup = base.subgroup.clone();
        detail.order = base.order.clone();
        detail.hidden = base.hidden;
    }
    if let Some(item) = record.component::<ItemComponent>() {
        detail.stack_size = Some(f64::from(item.stack_size));
        detail.fuel_value_j = item.fuel_value.map(|value| value.amount);
        detail.fuel_categories = item.fuel_categories.clone();
        detail.burnt_result = item.burnt_result.clone();
        detail.spoil_result = item.spoil_result.clone().unwrap_or_default();
        detail.spoil_ticks = item.spoil_ticks;
        detail.plant_result = item.plant_result.clone().unwrap_or_default();
        detail.launchable = !item.rocket_launch_products.is_empty();
        detail.rocket_launch_products = item
            .rocket_launch_products
            .iter()
            .map(|product| product.name.clone())
            .collect();
    }
    if let Some(recipe) = record.component::<RecipeComponent>() {
        detail.categories = effective_recipe_categories(recipe);
        detail.category = Some(detail.categories.join(", "));
        detail.energy_required = Some(recipe.energy_required);
        detail.maximum_productivity = Some(recipe.maximum_productivity);
        detail.surface_conditions = recipe
            .surface_conditions
            .iter()
            .map(|condition| {
                let mut display = condition.clone();
                if let Some(label) = locale.get(&format!("surface-property/{}", condition.property))
                {
                    display.property = crate::rich_text::plain_text(label);
                }
                surface_condition_text(&display)
            })
            .collect();
        detail.ingredients = recipe.ingredients.iter().map(ingredient_flow).collect();
        detail.results = recipe.results.iter().map(product_flow).collect();
        if recipe.energy_required > 0.0 {
            for flow in detail
                .ingredients
                .iter_mut()
                .chain(detail.results.iter_mut())
            {
                let rate = flow.amount / recipe.energy_required;
                flow.base_rate = rate.is_finite().then_some(rate);
            }
        }
    }
    if let Some(machine) = record.component::<CraftingMachineComponent>() {
        detail.crafting_speed = Some(machine.crafting_speed);
        detail.module_slots = machine.module_slots;
        detail.allowed_module_categories = machine
            .allowed_module_categories
            .clone()
            .unwrap_or_default();
        detail.energy_usage_j = Some(machine.energy_usage.amount);
        detail.categories = machine.crafting_categories.clone();
        detail.machine_energy_source = Some(energy_source_kind(&machine.energy_source).to_string());
        detail.burner_fuel_categories = burner_fuel_categories_of(&machine.energy_source);
        let receiver = machine.effect_receiver.as_ref();
        detail.uses_beacon_effects =
            Some(receiver.is_none_or(|receiver| receiver.uses_beacon_effects));
        detail.uses_module_effects =
            Some(receiver.is_none_or(|receiver| receiver.uses_module_effects));
    }
    if let Some(drill) = record.component::<MiningDrillComponent>() {
        detail.categories = drill.resource_categories.clone();
        detail.module_slots = drill.module_slots;
        detail.allowed_module_categories =
            drill.allowed_module_categories.clone().unwrap_or_default();
        detail.machine_energy_source = Some(energy_source_kind(&drill.energy_source).to_string());
        detail.burner_fuel_categories = burner_fuel_categories_of(&drill.energy_source);
        let receiver = drill.effect_receiver.as_ref();
        detail.uses_beacon_effects =
            Some(receiver.is_none_or(|receiver| receiver.uses_beacon_effects));
        detail.uses_module_effects =
            Some(receiver.is_none_or(|receiver| receiver.uses_module_effects));
    }
    if let Some(beacon) = record.component::<BeaconComponent>() {
        detail.beacon_module_slots = Some(beacon.module_slots);
        detail.allowed_module_categories =
            beacon.allowed_module_categories.clone().unwrap_or_default();
    }
    if let Some(r#gen) = record.component::<GeneratorComponent>() {
        detail.effectivity = Some(r#gen.effectivity);
        detail.max_power_output_j = r#gen.max_power_output.map(|value| value.amount);
        detail.maximum_temperature = Some(r#gen.maximum_temperature);
        detail.burns_fluid = Some(r#gen.burns_fluid);
        detail.fluid_usage_per_tick = Some(r#gen.fluid_usage_per_tick);
        detail.fluid_filter = r#gen.fluid_box.filter.clone();
    }
    if let Some(burner_gen) = record.component::<BurnerGeneratorComponent>() {
        detail.max_power_output_j = Some(burner_gen.max_power_output.amount);
        detail.fuel_categories = burner_gen.burner.fuel_categories.clone();
        detail.machine_energy_source = Some("burner".to_string());
        detail.burner_fuel_categories = burner_gen.burner.fuel_categories.clone();
    }
    if let Some(boiler) = record.component::<BoilerComponent>() {
        detail.energy_consumption_j = Some(boiler.energy_consumption.amount);
        detail.target_temperature = boiler.target_temperature;
        detail.boiler_mode = boiler.mode.map(|mode| {
            match mode {
                metatorio_data::types::BoilerMode::HeatFluidInside => "heat-fluid-inside",
                metatorio_data::types::BoilerMode::OutputToSeparatePipe => {
                    "output-to-separate-pipe"
                }
            }
            .to_string()
        });
        detail.fluid_filter = boiler.fluid_box.filter.clone();
        detail.machine_energy_source = Some(energy_source_kind(&boiler.energy_source).to_string());
        detail.burner_fuel_categories = burner_fuel_categories_of(&boiler.energy_source);
        detail.burns_fluid = fluid_burns_fluid_of(&boiler.energy_source);
    }
    if let Some(reactor) = record.component::<ReactorComponent>() {
        detail.heat_output_j = Some(reactor.consumption.amount);
        detail.neighbour_bonus = Some(reactor.neighbour_bonus);
        detail.heating_radius = Some(reactor.heating_radius);
        detail.machine_energy_source = Some(energy_source_kind(&reactor.energy_source).to_string());
        detail.burner_fuel_categories = burner_fuel_categories_of(&reactor.energy_source);
    }
    if let Some(reactor) = record.component::<FusionReactorComponent>() {
        detail.fluid_filter = reactor.input_fluid_box.filter.clone();
        detail.output_fluid_filter = reactor.output_fluid_box.filter.clone();
        detail.fluid_usage_per_tick = Some(reactor.max_fluid_usage);
        detail.target_temperature = reactor.target_temperature.or_else(|| {
            reactor
                .output_fluid_box
                .filter
                .as_deref()
                .and_then(|name| store.get(PrototypeGroup::Fluid, name))
                .and_then(|r| r.component::<FluidComponent>())
                .map(|f| f.default_temperature)
        });
        detail.fusion_fuel_power_j = reactor
            .output_fluid_box
            .filter
            .as_deref()
            .and_then(|name| store.get(PrototypeGroup::Fluid, name))
            .and_then(|r| r.component::<FluidComponent>())
            .map(|f| {
                reactor.max_fluid_usage
                    * f.heat_capacity().amount
                    * detail.target_temperature.unwrap_or(0.0)
                    / reactor.burner.effectivity
            });
        detail.energy_consumption_j = Some(reactor.power_input.amount);
        detail.neighbour_bonus = Some(reactor.neighbour_bonus);
        detail.machine_energy_source = Some("electric".to_owned());
        detail.burner_fuel_categories = reactor.burner.fuel_categories.clone();
    }
    if let Some(generator) = record.component::<FusionGeneratorComponent>() {
        detail.fluid_filter = generator.input_fluid_box.filter.clone();
        detail.output_fluid_filter = generator.output_fluid_box.filter.clone();
        detail.fluid_usage_per_tick = Some(generator.max_fluid_usage);
        detail.max_power_output_j = generator.energy_source.output_flow_limit.map(|p| p.amount);
        detail.effectivity = Some(generator.effectivity);
        detail.burns_fluid = Some(generator.burns_fluid);
    }
    if let Some(resource) = record.component::<ResourceEntityComponent>() {
        detail.categories = vec![effective_resource_category(resource)];
    }
    if record.has("ResourceEntityComponent")
        && let Some(entity) = record.component::<EntityComponent>()
        && let Some(minable) = entity.minable()
    {
        detail.energy_required = Some(minable.mining_time);
        detail.results = minable.results.iter().map(product_flow).collect();
        if let Some(result) = &minable.result {
            detail.results.push(FlowAmount {
                kind: "item".into(),
                name: result.clone(),
                amount: f64::from(minable.count.unwrap_or(1)),
                probability: 1.0,
                ..Default::default()
            });
        }
        if let Some(fluid) = &minable.required_fluid {
            detail.ingredients.push(FlowAmount {
                kind: "fluid".into(),
                name: fluid.clone(),
                amount: minable.fluid_amount / 10.0,
                probability: 1.0,
                ..Default::default()
            });
        }
        if minable.mining_time > 0.0 {
            for flow in detail
                .ingredients
                .iter_mut()
                .chain(detail.results.iter_mut())
            {
                let rate = flow.amount / minable.mining_time;
                flow.base_rate = rate.is_finite().then_some(rate);
            }
        }
    }

    if let Some(fluid) = record.component::<FluidComponent>() {
        detail.default_temperature = Some(fluid.default_temperature);
        // 流体的最高温度。前端新建流体流时用它做默认区间上界
        // （[default_temperature, max_temperature]），HoverCard 的"最高温度"也一并生效。
        // `max_temperature()` 在没声明时回落到默认温度 → 区间退化成单点，符合"没有更高
        // 温度可取"的实际语义。
        detail.maximum_temperature = Some(fluid.max_temperature());
    }
    if let Some(quality) = record.component::<QualityComponent>() {
        detail.quality_level = Some(quality.level);
        detail.quality_next = quality.next.clone();
        detail.quality_next_probability = Some(quality.next_probability);
        detail.quality_crafting_speed = quality.crafting_machine_speed_multiplier;
        detail.quality_module_speed = quality.module_speed_multiplier;
        detail.quality_module_productivity = quality.module_productivity_multiplier;
    }
    detail.calculation = crate::prototype_calculation::calculation_detail(store, record);
    Ok(Some(detail))
}

pub async fn dispatch(
    host: &Arc<dyn Host>,
    message: AppMessage,
) -> Result<DispatchResult, metatorio_runtime::Diagnostic> {
    let mut outcome = {
        let state = host.state();
        let mut runtime = state
            .runtime
            .lock()
            .map_err(|_| "runtime 锁已损坏（poisoned）".to_string())?;
        runtime
            .dispatch(message)
            .map_err(metatorio_runtime::Diagnostic::from)?
    };
    // 在持久化或求解阻塞本次 IPC 前先行广播文档变更事件；
    // 最终返回值仍会包含命令失败信息及兼容修复/回写后的状态。
    if outcome.changed {
        emit(host, "document-changed", outcome.revision);
    }
    // 与 MCP 的 `dispatch` 工具共用同一套汇总（`run_commands`）：求解产出、
    // 命令序列化、失败收集。求解/上下文类命令自己会 emit（`solve-error` /
    // `context-error`），其余（落盘、关闭项目…）只有回执——丢弃回执就等于
    // **失败在界面上完全不可见**（例如自动保存写盘失败，用户以为已保存）。
    let state = host.state();
    let state_ref = &state;
    let app_ref = host;
    let (_solve, universe_solve, _commands, errors, diagnostics) =
        run_commands(&outcome.commands, move |command| {
            // 闭包返回值不能借用参数，故克隆命令进 async 块。
            let command = command.clone();
            async move { execute_command(app_ref, state_ref, &command).await }
        })
        .await;
    if !errors.is_empty() {
        emit(host, "command-error", diagnostics);
    }
    outcome.universe_solve = universe_solve;
    with_runtime(state, |r| {
        outcome.revision = r.state.revision;
        outcome.history = r.state.history_status();
        Ok(())
    })
    .map_err(metatorio_runtime::Diagnostic::from)?;
    Ok(outcome)
}

pub async fn get_document(host: &Arc<dyn Host>) -> Result<AppDocument, String> {
    run_blocking(host, |runtime| Ok(runtime.state.document.clone())).await
}

pub async fn history_state(
    host: &Arc<dyn Host>,
) -> Result<metatorio_runtime::HistoryStatus, String> {
    run_blocking(host, |runtime| Ok(runtime.state.history_status())).await
}

pub async fn accessibility(
    host: &Arc<dyn Host>,
    project: ProjectId,
) -> Result<Vec<Accessible>, String> {
    read_project_accessibility(host, project, |_, accessibility| {
        accessibility.accessible().iter().cloned().collect()
    })
    .await
}

pub async fn milestones_ordered(
    host: &Arc<dyn Host>,
    project: ProjectId,
) -> Result<Vec<metatorio_runtime::Milestone>, String> {
    let state = host.state();
    ensure_context_for_project_offlock(state, project).await?;
    let snapshot = with_runtime(state, |runtime| {
        runtime.project_snapshot(project).map_err(|e| e.to_string())
    })?;
    tokio::task::spawn_blocking(move || metatorio_runtime::ordered_milestones(&snapshot))
        .await
        .map_err(|error| error.to_string())
}

pub async fn productivity(
    host: &Arc<dyn Host>,
    project: ProjectId,
) -> Result<metatorio_runtime::ProductivityView, String> {
    read_project_accessibility(host, project, metatorio_runtime::productivity_view).await
}

pub fn project_save_path(state: &AppState, project: ProjectId) -> Option<String> {
    state.project_paths.lock().ok()?.get(&project).cloned()
}

/// 启动时恢复上下文注册表并激活最近使用的上下文（Tauri setup 与 headless 共用）。
pub fn restore_contexts(host: &Arc<dyn Host>) {
    let state = host.state();
    let dir = host.app_data_dir().join("contexts");
    {
        let mut registry = state.contexts.lock().expect("contexts 锁");
        registry.dir = dir;
        registry.scan();
    }
    let newest: Option<String> = state.contexts.lock().ok().and_then(|registry| {
        registry
            .meta
            .values()
            .max_by_key(|meta| meta.created_at)
            .map(|meta| meta.id.clone())
    });
    if let Some(id) = newest {
        let mut runtime = state.runtime.lock().expect("runtime 锁");
        if let Err(error) = ensure_context_loaded(state, &mut runtime, &id) {
            eprintln!("载入缓存上下文失败：{error}");
        } else {
            runtime.set_active_context(Some(id));
        }
    }
}

// [moved to src-tauri: run()]

#[cfg(test)]
mod tests {
    use metatorio_runtime::SolveStatus;
    use metatorio_runtime::message::{
        ApplicationAction, FactoryTemplate, MechanicAction, MechanicListAction,
        RecipeMechanicAction,
    };

    use super::*;

    struct FileHost {
        state: AppState,
        dir: PathBuf,
    }
    impl Host for FileHost {
        fn state(&self) -> &AppState {
            &self.state
        }
        fn app_data_dir(&self) -> PathBuf {
            self.dir.clone()
        }
        fn emit(&self, _: &str, _: serde_json::Value) {}
    }
    fn file_host() -> Arc<FileHost> {
        let dir = std::env::temp_dir().join(format!(
            "metatorio-file-open-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        Arc::new(FileHost {
            state: AppState::default(),
            dir,
        })
    }
    #[test]
    fn snapshot_accessibility_is_published_only_after_current_success() {
        let host = FileHost {
            state: AppState::default(),
            dir: std::env::temp_dir(),
        };
        let store = || PrototypeStore::load(&serde_json::from_str(DEMO_DUMP).unwrap()).unwrap();
        let (project, snapshot) = {
            let mut runtime = host.state.runtime.lock().unwrap();
            runtime.install_context("snapshot-test".into(), store());
            runtime.set_active_context(Some("snapshot-test".into()));
            runtime
                .dispatch(AppMessage::Application(
                    metatorio_runtime::ApplicationAction::NewProject {
                        name: "test".into(),
                    },
                ))
                .unwrap();
            let project = runtime.state.document.projects[0].id;
            (project, runtime.project_snapshot(project).unwrap())
        };
        let current = || {
            with_runtime(&host.state, |runtime| {
                runtime
                    .project_snapshot(project)
                    .map_err(|error| error.to_string())
            })
            .unwrap()
        };
        let failure: Result<(), &str> =
            with_snapshot_accessibility(&host, &snapshot, |_| Err("failure"));
        assert_eq!(failure, Err("failure"));
        assert!(
            !current().has_cached_accessibility(),
            "failed computations must leave the cache cold"
        );

        with_snapshot_accessibility(&host, &snapshot, |_| {
            host.state
                .runtime
                .try_lock()
                .expect("compute must run outside runtime lock")
                .dispatch(AppMessage::Project {
                    project,
                    action: ProjectAction::SetName {
                        name: "edited".into(),
                    },
                })
                .unwrap();
            Ok::<_, &str>(())
        })
        .unwrap();
        assert!(
            !current().has_cached_accessibility(),
            "a newer document must reject old accessibility"
        );

        let snapshot = current();
        with_snapshot_accessibility(&host, &snapshot, |_| {
            let mut runtime = host.state.runtime.lock().unwrap();
            runtime.install_context("snapshot-test".into(), store());
            assert_eq!(runtime.state.revision, snapshot.revision);
            Ok::<_, &str>(())
        })
        .unwrap();
        assert!(
            !current().has_cached_accessibility(),
            "context replacement must reject old accessibility even at the same revision"
        );

        let snapshot = current();
        assert_eq!(
            with_snapshot_accessibility(&host, &snapshot, |_| Ok::<_, &str>(42)),
            Ok(42)
        );
        assert!(current().has_cached_accessibility());
    }

    fn fixture_project(id: u64) -> metatorio_runtime::document::ProjectDocument {
        metatorio_runtime::document::ProjectDocument {
            id: ProjectId(id),
            name: format!("p{id}"),
            ..Default::default()
        }
    }

    #[tokio::test]
    async fn dispatch_publishes_document_before_running_persistence() {
        struct ObservedHost {
            file: Arc<FileHost>,
            destination: PathBuf,
            observations: Mutex<Vec<(String, serde_json::Value, bool)>>,
        }
        impl Host for ObservedHost {
            fn state(&self) -> &AppState {
                &self.file.state
            }
            fn app_data_dir(&self) -> PathBuf {
                self.file.dir.clone()
            }
            fn emit(&self, event: &str, payload: serde_json::Value) {
                self.observations.lock().unwrap().push((
                    event.into(),
                    payload,
                    self.destination.exists(),
                ));
            }
        }
        let file = file_host();
        let project = {
            let mut runtime = file.state.runtime.lock().unwrap();
            runtime
                .state
                .dispatch(AppMessage::Application(ApplicationAction::NewProject {
                    name: "before".into(),
                }))
                .unwrap()
                .created
                .projects[0]
        };
        let destination = file.dir.join("saved.metatorio");
        file.state
            .project_paths
            .lock()
            .unwrap()
            .insert(project, destination.to_string_lossy().into());
        let observed = Arc::new(ObservedHost {
            file: file.clone(),
            destination: destination.clone(),
            observations: Mutex::new(Vec::new()),
        });
        let host: Arc<dyn Host> = observed.clone();
        let result = dispatch(
            &host,
            AppMessage::Project {
                project,
                action: ProjectAction::SetName {
                    name: "after".into(),
                },
            },
        )
        .await
        .unwrap();
        let observations = observed.observations.lock().unwrap();
        let event = observations
            .iter()
            .find(|(name, _, _)| name == "document-changed")
            .expect("edit must be published without waiting for side effects");
        assert!(!event.2, "notification must precede persistence");
        assert_eq!(event.1, serde_json::json!(result.revision));
        assert!(destination.exists());
        assert!(
            std::fs::read_to_string(&destination)
                .unwrap()
                .contains("after")
        );
        std::fs::remove_dir_all(&file.dir).unwrap();
    }

    #[tokio::test]
    async fn opening_project_does_not_attach_unrelated_unsaved_projects_and_reuses_edits() {
        let host = file_host();
        host.state
            .runtime
            .lock()
            .unwrap()
            .import_document_value(
                serde_json::to_value(AppDocument {
                    projects: vec![fixture_project(1)],
                    ..Default::default()
                })
                .unwrap(),
            )
            .unwrap();
        let file = host.dir.join("中文 空格.metatorio");
        let document = AppDocument {
            projects: vec![fixture_project(1)],
            ..Default::default()
        };
        // Exercise UTF-8 BOM compatibility through the real file reader.
        std::fs::write(
            &file,
            format!("\u{feff}{}", serde_json::to_string(&document).unwrap()),
        )
        .unwrap();
        let app: Arc<dyn Host> = host.clone();
        let result = open_project_file(&app, file.to_string_lossy().into())
            .await
            .unwrap();
        assert_eq!(result.projects.len(), 1);
        assert_ne!(result.projects[0], ProjectId(1));
        assert!(project_save_path(&host.state, ProjectId(1)).is_none());
        assert_eq!(
            project_save_path(&host.state, result.projects[0]).unwrap(),
            result.path
        );
        host.state
            .runtime
            .lock()
            .unwrap()
            .state
            .document
            .projects
            .last_mut()
            .unwrap()
            .name = "unsaved edit".into();
        let alias = host.dir.join(".").join("中文 空格.metatorio");
        let repeated = open_project_file(&app, alias.to_string_lossy().into())
            .await
            .unwrap();
        assert!(repeated.reused);
        assert_eq!(repeated.projects, result.projects);
        assert_eq!(
            host.state
                .runtime
                .lock()
                .unwrap()
                .state
                .document
                .projects
                .last()
                .unwrap()
                .name,
            "unsaved edit"
        );
        std::fs::remove_dir_all(&host.dir).unwrap();
    }

    #[tokio::test]
    async fn collection_imports_have_no_unsafe_single_project_save_destination() {
        let host = file_host();
        let file = host.dir.join("collection.json");
        std::fs::write(
            &file,
            serde_json::to_vec(&AppDocument {
                projects: vec![fixture_project(1), fixture_project(2)],
                ..Default::default()
            })
            .unwrap(),
        )
        .unwrap();
        let app: Arc<dyn Host> = host.clone();
        let result = open_project_file(&app, file.to_string_lossy().into())
            .await
            .unwrap();
        assert_eq!(result.projects.len(), 2);
        assert!(
            result
                .projects
                .iter()
                .all(|project| project_save_path(&host.state, *project).is_none())
        );
        assert!(open_project_file(&app, result.path).await.unwrap().reused);
        std::fs::remove_dir_all(&host.dir).unwrap();
    }

    #[tokio::test]
    async fn invalid_project_files_report_paths_and_leave_the_document_unchanged() {
        let host = file_host();
        let app: Arc<dyn Host> = host.clone();
        for content in [
            "not json",
            "{}",
            r#"{"projects":[]}"#,
            r#"{"schema_version":999,"projects":[{}]}"#,
        ] {
            let file = host.dir.join("invalid.metatorio");
            std::fs::write(&file, content).unwrap();
            let error = open_project_file(&app, file.to_string_lossy().into())
                .await
                .unwrap_err();
            assert!(error.contains("invalid.metatorio"), "{error}");
            assert!(
                host.state
                    .runtime
                    .lock()
                    .unwrap()
                    .state
                    .document
                    .projects
                    .is_empty()
            );
        }
        let error = open_project_file(
            &app,
            host.dir.join("missing.metatorio").to_string_lossy().into(),
        )
        .await
        .unwrap_err();
        assert!(error.contains("missing.metatorio"));
        let error = open_project_file(&app, host.dir.to_string_lossy().into())
            .await
            .unwrap_err();
        assert!(error.contains("读取工程"));
        std::fs::remove_dir_all(&host.dir).unwrap();
    }

    #[tokio::test]
    async fn manual_recipe_and_machine_edits_repair_fluid_input_in_both_factory_modes() {
        for universe_mode in [false, true] {
            let concrete = file_host();
            let app: Arc<dyn Host> = concrete.clone();
            let (project, factory, universe, mechanic) = {
                let mut runtime = concrete.state.runtime.lock().unwrap();
                let dump = serde_json::from_str(include_str!(
                    "../../metatorio-data/tests/fixtures/ammonia-fluid-smelting.json"
                ))
                .unwrap();
                let store = PrototypeStore::load(&dump).unwrap();
                let index = catalog_index_from_store(&store, &HashMap::new());
                for (name, expected) in [
                    ("stone-furnace", false),
                    ("steel-furnace", false),
                    ("assembling-machine-1", false),
                    ("assembling-machine-2", true),
                    ("blast-furnace", true),
                ] {
                    assert_eq!(
                        index
                            .iter()
                            .find(|entry| entry.kind == "machine" && entry.name == name)
                            .unwrap()
                            .supports_fluid_input,
                        expected,
                        "{name}"
                    );
                }
                runtime.install_context("test".into(), store);
                runtime.set_active_context(Some("test".into()));
                let project = runtime
                    .dispatch(AppMessage::Application(ApplicationAction::NewProject {
                        name: "fluid input".into(),
                    }))
                    .unwrap()
                    .created
                    .projects[0];
                let factory = runtime.state.document.projects[0].factories[0].id;
                runtime.state.document.projects[0].settings.all_accessible = true;
                let universe=runtime.dispatch(serde_json::from_value(serde_json::json!({"scope":"project","action":{"project":project,"action":{"add-universe":{"name":"test"}}}})).unwrap()).unwrap().created.universes[0];
                let add = if universe_mode {
                    serde_json::json!({"scope":"universe","action":{"project":project,"universe":universe,"action":{"add-local-mechanic":{"location":{"kind":"planet","name":"nauvis"},"kind":"recipe"}}}})
                } else {
                    serde_json::json!({"scope":"factory","action":{"project":project,"factory":factory,"action":{"mechanic-list":{"add":{"kind":"recipe"}}}}})
                };
                let mechanic = runtime
                    .dispatch(serde_json::from_value(add).unwrap())
                    .unwrap()
                    .created
                    .mechanics[0];
                (project, factory, universe, mechanic)
            };
            for edit in [
                serde_json::json!({"set-recipe":{"recipe":{"id":"reduce-iron-chloride","quality":"normal"}}}),
                serde_json::json!({"set-machine":{"machine":{"id":"stone-furnace","quality":"normal"}}}),
            ] {
                let action =
                    serde_json::json!({"mechanic":{"mechanic":mechanic,"action":{"recipe":edit}}});
                let message = if universe_mode {
                    serde_json::json!({"scope":"universe","action":{"project":project,"universe":universe,"action":action}})
                } else {
                    serde_json::json!({"scope":"factory","action":{"project":project,"factory":factory,"action":action}})
                };
                dispatch(&app, serde_json::from_value(message).unwrap())
                    .await
                    .unwrap();
                let runtime = concrete.state.runtime.lock().unwrap();
                let selected = if universe_mode {
                    let metatorio_core::LocatedMechanic::Local(local) =
                        &runtime.state.document.projects[0].universes[0].mechanics[0].mechanic
                    else {
                        panic!("local expected")
                    };
                    let Mechanic::Recipe(recipe) = &local.mechanic else {
                        panic!("recipe expected")
                    };
                    recipe
                } else {
                    let Mechanic::Recipe(recipe) =
                        &runtime.state.document.projects[0].factories[0].mechanics[0].mechanic
                    else {
                        panic!("recipe expected")
                    };
                    recipe
                };
                assert_eq!(selected.machine.id, "blast-furnace");
            }
            std::fs::remove_dir_all(&concrete.dir).unwrap();
        }
    }

    #[tokio::test]
    async fn concurrent_file_opens_are_deduplicated_and_save_as_updates_origin() {
        let host = file_host();
        let app: Arc<dyn Host> = host.clone();
        let file = host.dir.join("p.metatorio");
        std::fs::write(
            &file,
            serde_json::to_vec(&AppDocument {
                projects: vec![fixture_project(1)],
                ..Default::default()
            })
            .unwrap(),
        )
        .unwrap();
        let path = file.to_string_lossy().into_owned();
        let (a, b) = tokio::join!(
            open_project_file(&app, path.clone()),
            open_project_file(&app, path.clone())
        );
        let (a, b) = (a.unwrap(), b.unwrap());
        assert_eq!(a.projects, b.projects);
        assert_ne!(a.reused, b.reused);
        let new_file = host.dir.join("saved-as.metatorio");
        persist_project(
            &host.state,
            a.projects[0],
            new_file.to_string_lossy().into(),
        )
        .await
        .unwrap();
        assert!(
            open_project_file(&app, new_file.to_string_lossy().into())
                .await
                .unwrap()
                .reused
        );
        assert!(!open_project_file(&app, path).await.unwrap().reused);
        std::fs::remove_dir_all(&host.dir).unwrap();
    }

    /// 机制流（MCP `get_planning_state {mechanic}` 与 GUI 机制卡读的同一份）的语义：
    /// **系数 = 1 时每秒**的产/耗。用演示 dump（2 铁板 → 1 铁齿轮）断言两件事：
    /// 比率必须与配方一致；速率必须带上机器速度（`assembling-machine-1` 速度 0.5、
    /// 铁齿轮 0.5 s/个 → 1 个/秒）。速率写死数字会把「机器速度没生效」这种错也一起
    /// 写进期望值里，所以这里断言的是**语义**。
    #[test]
    fn mechanic_flow_reports_recipe_rates_at_coefficient_one() {
        let dump: serde_json::Value = serde_json::from_str(DEMO_DUMP).expect("内置示例 dump");
        let mut runtime = Runtime::new();
        runtime.install_context(
            "demo".to_string(),
            PrototypeStore::load(&dump).expect("加载内置示例 dump"),
        );
        runtime.set_active_context(Some("demo".to_string()));
        runtime
            .dispatch(AppMessage::Application(ApplicationAction::NewProject {
                name: "p".to_string(),
            }))
            .unwrap();
        let project = runtime.state.document.projects[0].id;
        runtime
            .dispatch(AppMessage::Project {
                project,
                action: ProjectAction::AddFactory {
                    name: "f".to_string(),
                    template: FactoryTemplate::Empty,
                },
            })
            .unwrap();
        let factory = runtime.state.project(project).unwrap().factories[0].id;
        runtime
            .dispatch(AppMessage::Factory {
                project,
                factory,
                action: FactoryAction::MechanicList(MechanicListAction::Add {
                    kind: metatorio_runtime::document::MechanicKind::Recipe,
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

        let snapshot = runtime
            .solve_snapshot_inputs(project, factory)
            .expect("求解快照");
        let flow = mechanic_flow_from_snapshot(&snapshot, mechanic).expect("机制流");
        let amount = |id: &str| {
            flow.iter()
                .find(|(flow, _)| *flow == DualVar::Item(IdWithQuality::new(id, "normal")))
                .map(|(_, amount)| *amount)
        };
        let iron = amount("iron-plate").expect("消耗铁板");
        let gear = amount("iron-gear-wheel").expect("产出铁齿轮");
        // 约定：正数产出、负数消耗（MCP 层负责拆成 inputs / outputs 的正数）。
        assert!(iron < 0.0 && gear > 0.0, "{flow:?}");
        assert!(
            (iron.abs() / gear - 2.0).abs() < 1e-9,
            "比率应与配方一致（2 铁板 : 1 铁齿轮）：{flow:?}"
        );
        assert!(
            (gear - 1.0).abs() < 1e-9,
            "速率应带上机器速度（速度 0.5 × 0.5 s/个）：{flow:?}"
        );
    }

    /// 上下文注册阶段的图标渲染：**不启动游戏**，直接用 dump 里的 `IconData` 与游戏
    /// 数据目录把图标画出来，写进缓存的 `icons/<type>/<name>.png`。
    ///
    /// 覆盖两件事：(1) 注册流程会为 `IconSource::Render` 建出图标目录并要求渲染；
    /// (2) 渲染函数确实能产出 64×64、非空的 PNG。需要本机有游戏数据，否则跳过。
    #[test]
    fn context_registration_renders_icons_without_running_the_game() {
        let game = PathBuf::from(r"D:\异星工厂\Factorio_2.1");
        if !game.join("data/base").is_dir() {
            eprintln!("[skip] 没有游戏数据目录 {}", game.display());
            return;
        }
        // 最小 dump：一个物品，图标指向真实存在的游戏文件。
        let dump = serde_json::json!({
            "item": {
                "iron-plate": {
                    "type": "item",
                    "name": "iron-plate",
                    "icon": "__base__/graphics/icons/iron-plate.png"
                }
            }
        });
        let raw = serde_json::to_vec(&dump).unwrap();
        let dir = std::env::temp_dir().join(format!("metatorio-icon-test-{}", context_id_of(&raw)));
        let _ = std::fs::remove_dir_all(&dir);

        // (1) 注册路径：registry 指向临时目录 → 图标目录被建出来、且要求渲染。
        let state = AppState::default();
        {
            let mut registry = state.contexts.lock().expect("contexts 锁");
            registry.dir = dir.clone();
        }
        let (id, needs_icons) = register_context_files(
            &state,
            "test".to_string(),
            Some("2.1.17".to_string()),
            vec![ModEntry {
                name: "quality".to_string(),
                version: "2.1.17".to_string(),
            }],
            &raw,
            None,
            &IconSource::Render {
                game_root: game.clone(),
                mod_dir: None,
            },
        )
        .expect("注册上下文");
        assert!(needs_icons, "新上下文必须要求渲染图标");
        let icon_root = {
            let registry = state.contexts.lock().expect("contexts 锁");
            registry.icon_root(&id)
        };
        assert!(icon_root.is_dir(), "注册时应建出图标目录");

        // (2) 渲染：产出 64×64、非空的 PNG；非原型素材是另一份计数。
        let (report, utility) = render_icons_into(&raw, &icon_root, &game, None).expect("渲染图标");
        assert_eq!(report.written, 1, "{report:?}");
        assert_eq!(report.failed(), 0, "{report:?}");
        let bytes = std::fs::read(icon_root.join("item/iron-plate.png")).expect("读渲染结果");
        let image = metatorio_icons::Rgba8::decode_png(&bytes).expect("解码渲染结果");
        assert_eq!((image.width, image.height), (64, 64));
        let opaque = image
            .pixels
            .as_chunks::<4>()
            .0
            .iter()
            .filter(|pixel| pixel[3] > 0)
            .count();
        assert!(opaque > 100, "渲染结果几乎是空的：{opaque} 个非透明像素");
        // 这份最小 dump 里没有 `utility-sprites`：如实报「没得画」，不是失败。
        assert_eq!(utility.written, 0, "{utility:?}");
        assert_eq!(utility.total, 0, "{utility:?}");
        // 渲染完会写下布局版本标记：布局口径变了才认得出旧缓存。
        assert_eq!(read_layout_marker(&icon_root), Some(ICON_LAYOUT_VERSION));

        // (3) 旧布局的缓存：往图标目录塞一个「按原型 type 命名」的假目录 + 旧版本标记，
        //     重新注册必须要求**重渲染**，并且把旧目录丢掉（否则前端永远取不到图标）。
        std::fs::create_dir_all(icon_root.join("module")).unwrap();
        std::fs::write(icon_root.join("module/speed-module.png"), b"stale").unwrap();
        std::fs::write(icon_root.join(".layout"), b"1\n").unwrap();
        let (_, needs_icons) = register_context_files(
            &state,
            "test".to_string(),
            Some("2.1.17".to_string()),
            Vec::new(),
            &raw,
            None,
            &IconSource::Render {
                game_root: game.clone(),
                mod_dir: None,
            },
        )
        .expect("重新注册");
        assert!(needs_icons, "布局版本不符必须重新渲染");
        assert!(!icon_root.join("module").exists(), "旧布局的目录要被丢掉");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn incomplete_icon_cache_retries_and_tile_catalog_reads_generated_pngs() {
        let root =
            std::env::temp_dir().join(format!("metatorio-icon-retry-{}", std::process::id()));
        let game = root.join("game");
        let base = game.join("data/base");
        std::fs::create_dir_all(&base).unwrap();
        let png = metatorio_icons::Rgba8::from_pixels(64, 64, vec![255; 64 * 64 * 4])
            .encode_png()
            .unwrap();
        std::fs::write(base.join("good.png"), &png).unwrap();
        let dump = serde_json::json!({
            "item": {"good": {"icon": "__base__/good.png"}, "recover": {"icon": "__base__/recover.png"}},
            "tile": {"water": {"variants": {"main": [{"picture": "__base__/good.png", "size": 1, "scale": 0.5}]}}}
        });
        let raw = serde_json::to_vec(&dump).unwrap();
        let state = AppState::default();
        state.contexts.lock().unwrap().dir = root.join("contexts");
        let source = IconSource::Render {
            game_root: game.clone(),
            mod_dir: None,
        };
        let register = || {
            register_context_files(
                &state,
                "retry".into(),
                None,
                Vec::new(),
                &raw,
                None,
                &source,
            )
            .unwrap()
        };
        let (id, needed) = register();
        assert!(needed);
        let icons = state.contexts.lock().unwrap().icon_root(&id);
        let (report, _) = render_icons_into(&raw, &icons, &game, None).unwrap();
        assert_eq!(report.missing_source, 1);
        assert!(icons.join(".incomplete").is_file());
        assert_eq!(read_layout_marker(&icons), Some(ICON_LAYOUT_VERSION));
        assert!(register().1, "部分缺图必须重试");
        assert!(icons.join("item/good.png").is_file(), "重试前保留可用图标");
        let store = PrototypeStore::load(&dump).unwrap();
        let catalog = catalog_index_from_store(&store, &HashMap::new());
        let tile = catalog
            .iter()
            .find(|entry| entry.kind == "tile" && entry.name == "water")
            .unwrap();
        assert_eq!(tile.icon_type, "tile");
        assert!(
            icon(
                &state,
                tile.icon_type.clone(),
                tile.name.clone(),
                id.clone()
            )
            .is_some()
        );
        // 缺文件变成损坏文件仍需重试；之后修复，不改变 dump/id 也能补齐。
        std::fs::write(base.join("recover.png"), b"bad png").unwrap();
        let (report, _) = render_icons_into(&raw, &icons, &game, None).unwrap();
        assert_eq!(report.decode_failed, 1);
        assert!(register().1);
        std::fs::write(base.join("recover.png"), &png).unwrap();
        let (report, _) = render_icons_into(&raw, &icons, &game, None).unwrap();
        assert_eq!(report.missing_source + report.decode_failed, 0);
        assert!(!icons.join(".incomplete").exists());
        assert!(!register().1, "补齐后应复用完整缓存");
        assert!(icon(&state, "item".into(), "recover".into(), id).is_some());
        std::fs::remove_dir_all(root).unwrap();
    }

    /// 导出时启用的 mod：只收 `mod-list.json` 里 enabled 的（去掉 `base`），
    /// 版本从 `info.json` 读；名字对不上就留空串（不猜版本）。
    #[test]
    fn enabled_mods_filters_mod_list_and_reads_versions() {
        let root = std::env::temp_dir().join(format!("metatorio-mods-{}", std::process::id()));
        let mods = root.join("mods");
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(mods.join("quality")).unwrap();
        std::fs::create_dir_all(mods.join("disabled-mod")).unwrap();
        std::fs::write(
            mods.join("mod-list.json"),
            r#"{"mods":[
                {"name":"base","enabled":true},
                {"name":"quality","enabled":true},
                {"name":"disabled-mod","enabled":false},
                {"name":"ghost-mod","enabled":true}
            ]}"#,
        )
        .unwrap();
        std::fs::write(
            mods.join("quality").join("info.json"),
            r#"{"name":"quality","version":"2.1.17"}"#,
        )
        .unwrap();
        std::fs::write(
            mods.join("disabled-mod").join("info.json"),
            r#"{"name":"disabled-mod","version":"1.0.0"}"#,
        )
        .unwrap();

        let mods = enabled_mods(Some(Path::new(mods.to_str().unwrap())));
        // `disabled-mod` 没启用不出现；`ghost-mod` 虽然启用但文件不在（游戏也不会加载它）
        // → 不记；`base` 不算 mod。
        assert_eq!(
            mods,
            vec![ModEntry {
                name: "quality".to_string(),
                version: "2.1.17".to_string(),
            }]
        );
        // `None` = 这次导出**不加载 mod**（原版 + DLC）：必须是空表，不许去猜 `<游戏>/mods`。
        assert!(enabled_mods(None).is_empty());
        let _ = std::fs::remove_dir_all(&root);
    }

    /// 本地化 key：`planet` 的汉化在 `space-location` 段（游戏就是这么存的），
    /// 品质、物品、流体直接用同名 section；机器的派生 kind 回退到 `entity`。
    #[test]
    fn localized_name_maps_planet_to_space_location() {
        let mut map = HashMap::new();
        map.insert("space-location/nauvis".to_string(), "新地星".to_string());
        map.insert("quality/uncommon".to_string(), "精良".to_string());
        map.insert("entity/beacon".to_string(), "插件塔".to_string());
        map.insert("item/speed-module".to_string(), "速度插件".to_string());

        // 星球：索引里的 kind 是 planet，汉化在 space-location
        assert_eq!(localized_name(&map, "planet", "nauvis"), "新地星");
        // 品质：section 同名，直接命中
        assert_eq!(localized_name(&map, "quality", "uncommon"), "精良");
        // 机器的派生 kind 回退到 entity；插件回退到 item
        assert_eq!(localized_name(&map, "machine", "beacon"), "插件塔");
        assert_eq!(localized_name(&map, "module", "speed-module"), "速度插件");
        // 查不到 → 空串（调用方显示原 id）
        assert_eq!(localized_name(&map, "item", "nope"), "");
    }

    /// 上下文元数据：旧缓存（只有 `source`，没有 `game_version`/`mods`）必须照常载入；
    /// 新缓存把「游戏版本 + 启用的 mod」写全；两者都不记路径。
    #[test]
    fn context_manifest_records_mods_and_tolerates_old_caches() {
        // 旧格式（历史上写的是 `source: "exe: …"`）：不能因为多了/少了字段就载不进来。
        let old: ContextMeta = serde_json::from_str(
            r#"{"id":"hash-a","name":"vanilla-2.1","source":"exe: D:\\game\\factorio.exe","created_at":1}"#,
        )
        .expect("旧缓存要能载入");
        assert_eq!(old.game_version, None);
        assert!(old.mods.is_empty());

        // 新格式：版本 + 启用的 mod 逐条记录，路径不出现。
        let dir = std::env::temp_dir().join(format!("metatorio-manifest-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("context.json");
        let meta = ContextMeta {
            id: "hash-b".to_string(),
            name: "py".to_string(),
            created_at: 2,
            game_version: Some("2.1.17".to_string()),
            mods: vec![
                ModEntry {
                    name: "pyalienlife".to_string(),
                    version: "3.1.0".to_string(),
                },
                ModEntry {
                    name: "space-age".to_string(),
                    version: String::new(),
                },
            ],
        };
        write_manifest(&path, &meta);
        let raw = std::fs::read_to_string(&path).unwrap();
        assert!(!raw.contains("source"), "元数据里不该再有路径字段：{raw}");
        let back = read_manifest(&path).expect("读回");
        assert_eq!(back.game_version.as_deref(), Some("2.1.17"));
        assert_eq!(back.mods, meta.mods);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 上下文删除的引用守卫：只有 `context_id` 精确等于目标 id 的项目才算引用；
    /// `None`（跟随激活上下文）不算引用。GUI 命令与消息层共用它，避免 agent 走
    /// dispatch 时能删掉正在被引用的上下文。
    #[test]
    fn context_reference_guard_is_exact() {
        let mut document = AppDocument::default();
        let pinned = metatorio_runtime::document::ProjectDocument {
            context_id: Some("hash-a".to_string()),
            ..Default::default()
        };
        let follows_active = metatorio_runtime::document::ProjectDocument {
            context_id: None,
            ..Default::default()
        };
        document.projects.push(pinned);
        document.projects.push(follows_active);

        assert!(context_referenced(&document, "hash-a"));
        assert!(!context_referenced(&document, "hash-b"));
        assert!(!context_referenced(&document, ""));
    }

    /// `list_prototypes` 的过滤契约：kind 精确、名字大小写不敏感、同时匹配
    /// 本地化名；两个条件都不给时返回全部（工具只负责过滤，不做截断）。
    #[test]
    fn index_entry_filter_matches_kind_and_name() {
        let entry = |kind: &str, name: &str, localized: &str| IndexEntry {
            kind: kind.to_string(),
            name: name.to_string(),
            localized_name: localized.to_string(),
            ..Default::default()
        };
        let entries = vec![
            entry("item", "iron-plate", "铁板"),
            entry("item", "iron-gear-wheel", "铁齿轮"),
            entry("recipe", "iron-gear-wheel", "铁齿轮"),
            entry("fluid", "water", "水"),
        ];

        let names = |filtered: &[IndexEntry]| {
            filtered
                .iter()
                .map(|entry| (entry.kind.clone(), entry.name.clone()))
                .collect::<Vec<_>>()
        };

        // 无过滤 → 全部
        assert_eq!(filter_index_entries(entries.clone(), None, None).len(), 4);
        // kind 精确：recipe 不会连带 item
        assert_eq!(
            names(&filter_index_entries(entries.clone(), Some("recipe"), None)),
            vec![("recipe".to_string(), "iron-gear-wheel".to_string())]
        );
        // 名字子串：大小写不敏感
        assert_eq!(
            filter_index_entries(entries.clone(), None, Some("IRON-")).len(),
            3
        );
        // 本地化名也参与匹配
        assert_eq!(
            names(&filter_index_entries(entries.clone(), None, Some("水"))),
            vec![("fluid".to_string(), "water".to_string())]
        );
        // 两个条件叠加
        assert_eq!(
            names(&filter_index_entries(
                entries.clone(),
                Some("item"),
                Some("iron-plate")
            )),
            vec![("item".to_string(), "iron-plate".to_string())]
        );
    }

    /// 测试用目录条目（只填与匹配相关的字段）。
    fn index_entry(kind: &str, name: &str, localized: &str) -> IndexEntry {
        IndexEntry {
            kind: kind.to_string(),
            name: name.to_string(),
            localized_name: localized.to_string(),
            ..Default::default()
        }
    }

    #[test]
    fn auxiliary_names_keep_categories_separate_and_only_export_display_sections() {
        let locale: HashMap<String, String> = [
            ("item-group/logistics", "物流"),
            ("item-subgroup/belts", "传送带"),
            ("fuel-category/chemical", "[color=red]化学燃料[/color]"),
            ("module-category/speed", "速度"),
            ("recipe-category/crafting", "制造"),
            ("resource-category/solid", "固体矿物"),
            ("surface-property/pressure", "气压"),
            ("space-location/edge", "边缘"),
            ("airborne-pollutant/pollution", "污染"),
            ("virtual-signal/signal-A", "信号 A"),
            ("item/chemical", "同名物品"),
            ("unrelated/secret", "其他文本"),
            ("fuel-category/empty", ""),
        ]
        .into_iter()
        .map(|(key, value)| (key.into(), value.into()))
        .collect();
        let names = auxiliary_names(&locale);
        assert_eq!(names.len(), 10);
        assert_eq!(
            names["fuel-category/chemical"],
            "[color=red]化学燃料[/color]"
        );
        assert_eq!(names["item-subgroup/belts"], "传送带");
        assert!(!names.contains_key("item/chemical"));
        assert!(!names.contains_key("fuel-category/empty"));
    }

    #[test]
    fn recipe_condition_labels_are_localized_without_changing_prototype_constraints() {
        let dump = serde_json::json!({"recipe": {"test": {
            "surface_conditions": [{"property": "pressure", "min": 10}, {"property": "custom", "max": 50}]
        }}});
        let state = AppState::default();
        state
            .runtime
            .lock()
            .unwrap()
            .install_context("test".into(), PrototypeStore::load(&dump).unwrap());
        state.locales.lock().unwrap().insert(
            "test".into(),
            HashMap::from([
                (
                    "surface-property/pressure".into(),
                    "[color=red]气压[/color]".into(),
                ),
                ("item/custom".into(), "同名物品".into()),
            ]),
        );
        let detail = prototype_detail(&state, "test".into(), "recipe".into(), "test".into())
            .unwrap()
            .unwrap();
        assert_eq!(detail.surface_conditions, ["气压: ≥ 10", "custom: ≤ 50"]);
        let runtime = state.runtime.lock().unwrap();
        let record = runtime
            .context_store_by_id("test")
            .unwrap()
            .get(PrototypeGroup::Recipe, "test")
            .unwrap();
        assert_eq!(
            record
                .component::<RecipeComponent>()
                .unwrap()
                .surface_conditions[0]
                .property,
            "pressure"
        );
    }

    #[test]
    fn rich_text_search_uses_visible_words_and_keeps_raw_labels() {
        let raw = "[color=#FF4040]量[/color][color=#FFA020]子[/color]点催化剂";
        let entries = vec![
            index_entry("item", "quantum-dot-catalyst", raw),
            index_entry("item", "iron-plate", "铁板"),
            index_entry("item", "reference", "[item=iron-plate]催化剂"),
        ];
        for query in ["量子点催化剂", "[font=default-bold]量子点催化剂[/font]"] {
            let result = resolve_index_entry(&entries, query, 10);
            assert_eq!(result.exact.len(), 1);
            assert_eq!(result.exact[0].localized_name, raw);
            assert_eq!(result.exact[0].name, "quantum-dot-catalyst");
        }
        for query in ["量子点", "ＱＵＡＮＴＵＭ＿ＤＯＴ", "铁板催化剂"] {
            assert_eq!(
                filter_index_entries(entries.clone(), Some("item"), Some(query)).len(),
                1,
                "{query}"
            );
        }
        assert_eq!(
            resolve_index_entry(&entries, "铁板催化剂", 10).exact[0].name,
            "reference"
        );
        let typo = resolve_index_entry(&entries, "量子点催化济", 10);
        assert_eq!(typo.typo_suggestion.unwrap().name, "quantum-dot-catalyst");
        for query in ["FF4040", "FFA020", "[color=red][/color]"] {
            assert!(
                filter_index_entries(entries.clone(), None, Some(query)).is_empty(),
                "{query}"
            );
        }
    }

    /// 名字解析的两个方向共用排序规则：精确优先，跨组同名保留，截断如实上报。
    #[test]
    fn resolve_index_entry_handles_both_directions() {
        let entries = vec![
            index_entry("item", "iron-plate", "铁板"),
            index_entry("recipe", "iron-plate", "铁板"),
            index_entry("item", "iron-stick", "铁棒"),
            index_entry("item", "iron-plate-long", "铁板条"),
            index_entry("fluid", "water", "水"),
            index_entry("item", "no-translation", ""),
        ];

        // 方向一：id → 本地化名。同名跨组（item/recipe）都要返回，且都是精确命中。
        // `iron-plate-long` 会作为「id 前缀」进入模糊结果（有意如此：id 也只记得
        // 前半截时仍能找回来），所以这里只钉精确组。
        let by_name = resolve_index_entry(&entries, "iron-plate", 8);
        assert_eq!(by_name.exact.len(), 2, "item 与 recipe 都应返回");
        assert!(
            by_name
                .exact
                .iter()
                .all(|hit| hit.localized_name == "铁板" && hit.matched_by == "name-exact")
        );
        assert!(
            by_name
                .partial
                .iter()
                .any(|hit| hit.name == "iron-plate-long" && hit.matched_by == "name-prefix"),
            "{:?}",
            by_name.partial
        );

        // 方向二：口述名 → id。
        let by_localized = resolve_index_entry(&entries, "铁板", 8);
        assert_eq!(by_localized.exact.len(), 2);
        assert!(
            by_localized
                .exact
                .iter()
                .all(|hit| hit.name == "iron-plate" && hit.matched_by == "localized-exact")
        );
        assert!(
            by_localized
                .partial
                .iter()
                .any(|hit| hit.name == "iron-plate-long"),
            "「铁板条」应与「铁板」区分开：只出现在模糊结果里"
        );

        // 大小写不敏感（口述名多半是中文，但 id 会被随手打成大写）。
        assert_eq!(
            resolve_index_entry(&entries, "IRON-PLATE", 8).exact.len(),
            2
        );

        // 模糊排序 + 确定性：全是 name-prefix 时，按本地化名长度再按名字排序。
        let partial = resolve_index_entry(&entries, "iron", 8).partial;
        assert_eq!(
            partial
                .iter()
                .map(|hit| hit.name.as_str())
                .collect::<Vec<_>>(),
            vec![
                "iron-plate",      // item（铁板）
                "iron-plate",      // recipe（同名同长，保持索引顺序）
                "iron-stick",      // 铁棒
                "iron-plate-long", // 铁板条
            ]
        );
        assert!(partial.iter().all(|hit| hit.matched_by == "name-prefix"));

        // 截断要如实上报：命中 4 条、只取 2 条。
        let truncated = resolve_index_entry(&entries, "iron", 2);
        assert_eq!(truncated.partial.len(), 2);
        assert_eq!(truncated.partial_matched, 4);

        // 空/空白查询不匹配任何东西（否则 `contains("")` 会把全库倒出来）。
        for query in ["", "   "] {
            let empty = resolve_index_entry(&entries, query, 8);
            assert!(empty.exact.is_empty() && empty.partial.is_empty());
            assert_eq!(empty.partial_matched, 0);
        }

        // 无翻译的条目不会因为「本地化名为空」而被误命中。
        assert!(
            resolve_index_entry(&entries, "no-translation", 8)
                .exact
                .len()
                == 1
        );
    }

    /// 分隔符归一化：`-` / `_` / 空白（含全角、Unicode 破折号）在比较时等同，
    /// 因此 `processing unit` / `processing_unit` / `PROCESSING-UNIT` 都能命中
    /// `processing-unit`——同一件事在群里会被写成三种样子。
    #[test]
    fn resolve_index_entry_ignores_separators() {
        let entries = vec![
            index_entry("item", "processing-unit", "处理器"),
            index_entry("item", "processing-unit-2", "处理器2"),
            index_entry("fluid", "sulfuric-acid", "硫酸"),
        ];

        for query in [
            "processing unit",
            "processing_unit",
            "PROCESSING-UNIT",
            "  processing   unit  ",
            "processing\u{2011}unit", // Unicode 连字符
            "processing\u{ff0d}unit", // 全角连字符
        ] {
            let resolved = resolve_index_entry(&entries, query, 8);
            assert_eq!(
                resolved.exact.len(),
                1,
                "`{query}` 应精确命中 processing-unit：{:?}",
                resolved
            );
            assert_eq!(resolved.exact[0].name, "processing-unit");
            assert_eq!(resolved.exact[0].matched_by, "name-exact");
        }

        // 带序号的名字同样能被「用空格念出来」的写法找到。
        let numbered = resolve_index_entry(&entries, "processing unit 2", 8);
        assert_eq!(numbered.exact.len(), 1);
        assert_eq!(numbered.exact[0].name, "processing-unit-2");

        // 反方向：本地化名里的空格也归一化。
        let with_space = vec![index_entry("item", "weird-item", "奇怪 物品")];
        let resolved = resolve_index_entry(&with_space, "奇怪物品", 8);
        assert_eq!(resolved.exact.len(), 1, "本地化名里的空格应被忽略");
    }

    /// 打字错误候选：只在精确与模糊都为空时计算，按编辑距离排序，并给出置信证据
    /// ——**绝不替调用方选一个「最佳答案」**。
    #[test]
    fn resolve_index_entry_reports_typo_candidates_with_evidence() {
        let entries = vec![
            index_entry("item", "processing-unit", "处理器"),
            index_entry("item", "chemical-plant", "化工厂"),
        ];

        // 唯一且领先的错拼（漏一个字母 / 相邻换位）→ 给出高置信度建议。
        for query in ["procesing-unit", "processnig-unit"] {
            let resolved = resolve_index_entry(&entries, query, 8);
            assert!(resolved.exact.is_empty() && resolved.partial.is_empty());
            assert_eq!(resolved.typo_matched, 1, "`{query}`：{:?}", resolved.typo);
            assert_eq!(resolved.typo[0].name, "processing-unit");
            assert_eq!(resolved.typo[0].matched_by, "typo");
            assert_eq!(resolved.typo[0].distance, Some(1));
            assert_eq!(resolved.typo_best_distance, Some(1));
            assert_eq!(resolved.typo_best_name_count, 1);
            assert_eq!(
                resolved.typo_suggestion.map(|hit| hit.name),
                Some("processing-unit".to_string()),
                "唯一最接近的候选应作为高置信度建议给出"
            );
        }

        // 同名跨组（item + recipe）**不算歧义**：名字确定，只是 kind 要调用方选。
        let same_name_two_kinds = vec![
            index_entry("item", "processing-unit", "处理器"),
            index_entry("recipe", "processing-unit", "处理器"),
        ];
        let same_name = resolve_index_entry(&same_name_two_kinds, "procesing-unit", 8);
        assert_eq!(same_name.typo_best_name_count, 1);
        assert_eq!(same_name.typo_matched, 2);
        assert!(
            same_name.typo_suggestion.is_some(),
            "同名跨组不该被判成歧义：{:?}",
            same_name.typo
        );

        // 更远的候选仍会列出（供人判断），但不会影响「最佳唯一」的结论。
        let with_numbers = vec![
            index_entry("item", "processing-unit", "处理器"),
            index_entry("item", "processing-unit-2", "处理器2"),
        ];
        let ranked = resolve_index_entry(&with_numbers, "procesing-unit", 8);
        assert_eq!(ranked.typo[0].name, "processing-unit");
        assert_eq!(ranked.typo_best_distance, Some(1));
        assert_eq!(ranked.typo_best_name_count, 1);
        assert!(ranked.typo.len() >= 2, "{:?}", ranked.typo);

        // 两个不同的名字同样接近（`-2` 与 `-3`）→ 不给建议，必须人工确认。
        let ambiguous_entries = vec![
            index_entry("item", "processing-unit-2", "处理器2"),
            index_entry("item", "processing-unit-3", "处理器3"),
        ];
        let ambiguous = resolve_index_entry(&ambiguous_entries, "processing-unit-4", 8);
        assert_eq!(ambiguous.typo.len(), 2, "{:?}", ambiguous.typo);
        assert_eq!(ambiguous.typo_best_distance, Some(1));
        assert_eq!(ambiguous.typo_best_name_count, 2);
        assert!(
            ambiguous.typo_suggestion.is_none(),
            "并列时不能给「高置信度建议」：{:?}",
            ambiguous.typo_suggestion
        );

        // 命中精确/模糊时不计算 typo：正常查询不被近似结果干扰。
        let normal = resolve_index_entry(&entries, "chemical-plant", 8);
        assert_eq!(normal.exact.len(), 1);
        assert!(normal.typo.is_empty() && normal.typo_best_distance.is_none());

        // 查询太短（≤2 字符）时不做错拼匹配：那时任何名字都「差不多」。
        let short = resolve_index_entry(&entries, "zz", 8);
        assert!(short.typo.is_empty());

        // 差距过大时不硬凑答案。
        let unrelated = resolve_index_entry(&entries, "uranium-enrichment", 8);
        assert!(
            unrelated.typo.is_empty(),
            "不该凑近似答案：{:?}",
            unrelated.typo
        );
    }

    /// 错拼候选对**中文名**同样有效——群里玩家报的是中文，`铁版` 应该能查到 `铁板`。
    ///
    /// 以前这里有两个拉丁中心的假设，把中文名彻底挡在门外：
    /// 1. 长度预筛拿 `candidate.len()`（UTF-8 **字节数**）对比 `needle_chars.len()`
    ///    （**字符数**）——`铁齿轮` 是 9 字节 / 3 字符，差距 6 直接超阈值，于是所有
    ///    非 ASCII 名字都被跳过，错拼匹配对中文**从未生效**；
    /// 2. 门槛「3 个字符起」——`铁板` 只有两个字，却是一个完整的词。
    #[test]
    fn typo_candidates_work_for_cjk_names() {
        let entries = vec![
            index_entry("item", "iron-plate", "铁板"),
            index_entry("item", "steel-plate", "钢板"),
            index_entry("item", "iron-gear-wheel", "铁齿轮"),
        ];

        // 两个汉字打错一个：`铁版` → `铁板`（群里最典型的一幕）。`钢板` 有两处不同、
        // 距离 2，超出「2 字名」的阈值，所以这里是**唯一**候选 → 可以给高置信度建议。
        let resolved = resolve_index_entry(&entries, "铁版", 8);
        assert!(resolved.exact.is_empty() && resolved.partial.is_empty());
        assert_eq!(resolved.typo_best_distance, Some(1));
        assert_eq!(resolved.typo_best_name_count, 1, "{:?}", resolved.typo);
        assert_eq!(
            resolved.typo_suggestion.map(|hit| hit.name),
            Some("iron-plate".to_string()),
            "{:?}",
            resolved.typo
        );

        // 三个汉字打错一个：旧写法（字节长度预筛）在这里一条候选都给不出来。
        let resolved = resolve_index_entry(&entries, "铁齿抡", 8);
        assert_eq!(resolved.typo_best_distance, Some(1), "{:?}", resolved.typo);
        assert_eq!(
            resolved.typo_suggestion.map(|hit| hit.name),
            Some("iron-gear-wheel".to_string()),
            "{:?}",
            resolved.typo
        );

        // 单个汉字仍然太短：任何名字都「差不多」，不给候选。
        let short = resolve_index_entry(&entries, "铁", 8);
        assert!(short.typo.is_empty(), "{:?}", short.typo);
        // ASCII 两个字母同样太短（这条旧行为不能因为放宽中文而回退）。
        let short_ascii = resolve_index_entry(&entries, "zz", 8);
        assert!(short_ascii.typo.is_empty(), "{:?}", short_ascii.typo);
    }

    /// `list_prototypes` 的 `name_contains` 与名字解析共用同一套归一化。
    #[test]
    fn index_entry_filter_ignores_separators() {
        let entries = vec![
            index_entry("item", "processing-unit", "处理器"),
            index_entry("item", "iron-plate", "铁板"),
        ];
        let names = |filtered: Vec<IndexEntry>| {
            filtered
                .into_iter()
                .map(|entry| entry.name)
                .collect::<Vec<_>>()
        };
        assert_eq!(
            names(filter_index_entries(
                entries.clone(),
                None,
                Some("processing unit")
            )),
            vec!["processing-unit".to_string()]
        );
        assert_eq!(
            names(filter_index_entries(entries, None, Some("IRON_PLATE"))),
            vec!["iron-plate".to_string()]
        );
    }

    /// 命令汇总契约：求解产出取第一个、错误全部收集、命令按序序列化。
    /// 这是「求解失败必须让 agent 看见」的实现基础。
    #[tokio::test]
    async fn run_commands_collects_errors_and_solve() {
        use metatorio_runtime::message::RuntimeCommand;
        let commands = vec![
            RuntimeCommand::CheckForUpdate,
            RuntimeCommand::Recompute {
                project: ProjectId(1),
                factory: FactoryId(2),
            },
        ];
        let (solve, _universe_solve, serialized, errors, diagnostics) =
            run_commands(&commands, |command| {
                let failed = matches!(command, RuntimeCommand::CheckForUpdate);
                async move {
                    if failed {
                        let mut diagnostic = metatorio_runtime::Diagnostic::new("test", "boom");
                        diagnostic.flows.push(DualVar::Heat);
                        CommandOutcome::failed(diagnostic)
                    } else {
                        CommandOutcome::done(Some(metatorio_runtime::CommandEffect::Solve(
                            metatorio_runtime::SolveResult {
                                revision: 0,
                                project: ProjectId(1),
                                factory: FactoryId(2),
                                report: Default::default(),
                                status: SolveStatus::NotSolved {
                                    no_provider: Vec::new(),
                                    no_consumer: Vec::new(),
                                    description: "test".to_string(),
                                },
                            },
                        )))
                    }
                }
            })
            .await;

        assert!(solve.is_some(), "应保留求解产出");
        assert_eq!(errors, vec!["boom".to_string()], "错误必须被收集");
        assert_eq!(diagnostics[0].message, "boom");
        assert_eq!(diagnostics[0].flows, vec![DualVar::Heat]);
        assert_eq!(serialized.len(), 2, "每条命令都应序列化");
    }

    #[tokio::test]
    async fn autoplan_failure_emits_structured_flow_diagnostic() {
        #[derive(Default)]
        struct DiagnosticHost {
            state: AppState,
            events: Mutex<Vec<(String, serde_json::Value)>>,
        }
        impl Host for DiagnosticHost {
            fn state(&self) -> &AppState {
                &self.state
            }
            fn app_data_dir(&self) -> PathBuf {
                PathBuf::new()
            }
            fn emit(&self, event: &str, payload: serde_json::Value) {
                self.events.lock().unwrap().push((event.into(), payload));
            }
        }
        let concrete = Arc::new(DiagnosticHost::default());
        let (project, factory) = {
            let mut runtime = concrete.state.runtime.lock().unwrap();
            runtime.install_context(
                "test".into(),
                PrototypeStore::load(&serde_json::from_str(DEMO_DUMP).unwrap()).unwrap(),
            );
            runtime.set_active_context(Some("test".into()));
            runtime
                .dispatch(AppMessage::Application(ApplicationAction::NewProject {
                    name: "p".into(),
                }))
                .unwrap();
            let project = runtime.state.document.projects[0].id;
            let factory = runtime.state.document.projects[0].factories[0].id;
            runtime
                .dispatch(AppMessage::Project {
                    project,
                    action: ProjectAction::SetAllAccessible { enabled: true },
                })
                .unwrap();
            runtime
                .dispatch(AppMessage::Factory {
                    project,
                    factory,
                    action: FactoryAction::Flow(metatorio_runtime::FlowAction::AddToTarget {
                        flow: DualVar::Item(IdWithQuality::new("iron-gear-wheel", "normal")),
                        amount: 1.0,
                    }),
                })
                .unwrap();
            (project, factory)
        };
        let host: Arc<dyn Host> = concrete.clone();
        spawn_auto_plan(
            host,
            project,
            factory,
            RuntimeCommand::AutoPlan { project, factory },
        );
        let diagnostic = tokio::time::timeout(std::time::Duration::from_secs(10), async {
            loop {
                if let Some(AutoPlanState::Failed(diagnostic)) = concrete
                    .state
                    .auto_plans
                    .lock()
                    .unwrap()
                    .get(&(project, factory))
                    .cloned()
                {
                    break diagnostic;
                }
                tokio::time::sleep(std::time::Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap();
        assert_eq!(diagnostic.code, "auto-plan-not-solved");
        assert!(
            diagnostic
                .no_provider
                .contains(&DualVar::Item(IdWithQuality::new("iron-plate", "normal")))
        );
        let events = concrete.events.lock().unwrap();
        let (_, payload) = events
            .iter()
            .find(|(name, _)| name == "solve-error")
            .unwrap();
        assert_eq!(
            serde_json::from_value::<metatorio_runtime::Diagnostic>(payload.clone()).unwrap(),
            diagnostic
        );
        assert!(!diagnostic.message.contains("Item("));
    }

    /// 品质上限自动提升必须看到**文档里显式引用的每一个品质**，包括那些
    /// 「当前模型没用到」的字段（蓄电器品质）与容易漏掉的分支（太阳能、
    /// 插件塔及其塔内插件）：漏掉就会让自动规划按过低的上限枚举品质，
    /// 把用户显式选的更高品质设备静默降级。
    #[test]
    fn mechanic_quality_level_covers_every_quality_bearing_field() {
        let qualities: Vec<String> = ["normal", "uncommon", "rare", "epic", "legendary"]
            .iter()
            .map(|quality| quality.to_string())
            .collect();
        let q = |name: &str| IdWithQuality::new("thing", name);
        let level = |mechanic: &Mechanic| mechanic_quality_level(&qualities, mechanic);

        // 各机制主设备（含曾被 `_` 吞掉的 Solar）。
        assert_eq!(
            level(&Mechanic::Solar(metatorio_core::SolarMechanic {
                solar_panel: q("legendary"),
                accumulator: q("normal"),
            })),
            4
        );
        assert_eq!(
            level(&Mechanic::Solar(metatorio_core::SolarMechanic {
                solar_panel: q("normal"),
                accumulator: q("rare"),
            })),
            2,
            "蓄电器品质同样要计入（它是文档里的显式选择）"
        );
        assert_eq!(
            level(&Mechanic::Reactor(metatorio_core::ReactorMechanic {
                reactor: q("epic"),
                ..Default::default()
            })),
            3
        );

        // 插件清单（recipe / mining）。
        let recipe_with_module = Mechanic::Recipe(metatorio_core::RecipeMechanic {
            recipe: q("normal"),
            machine: q("normal"),
            module_config: metatorio_core::ModuleConfig {
                modules: vec![q("uncommon")],
                beacons: Vec::new(),
            },
            ..Default::default()
        });
        assert_eq!(level(&recipe_with_module), 1);

        // 插件塔本体品质影响覆盖效率/耗电，塔内插件品质影响其效果——两者都要计入。
        let recipe_with_beacon = Mechanic::Recipe(metatorio_core::RecipeMechanic {
            recipe: q("normal"),
            machine: q("normal"),
            module_config: metatorio_core::ModuleConfig {
                modules: Vec::new(),
                beacons: vec![metatorio_core::BeaconConfig {
                    beacon: q("epic"),
                    modules: vec![(q("normal"), 1)],
                    ..Default::default()
                }],
            },
            ..Default::default()
        });
        assert_eq!(level(&recipe_with_beacon), 3, "插件塔本体品质要计入");
        let recipe_with_beacon_module = Mechanic::Recipe(metatorio_core::RecipeMechanic {
            recipe: q("normal"),
            machine: q("normal"),
            module_config: metatorio_core::ModuleConfig {
                modules: Vec::new(),
                beacons: vec![metatorio_core::BeaconConfig {
                    beacon: q("normal"),
                    modules: vec![(q("legendary"), 2)],
                    ..Default::default()
                }],
            },
            ..Default::default()
        });
        assert_eq!(level(&recipe_with_beacon_module), 4, "塔内插件品质要计入");

        // 没有品质字段的机制（流体燃料/流体热只有流体名）恒为 normal。
        assert_eq!(
            level(&Mechanic::FluidFuel(metatorio_core::FluidFuelMechanic {
                fluid: "steam".to_string(),
                ..Default::default()
            })),
            0
        );
    }

    /// 幂等缓存：同一 request_id 回放上次载荷、失败释放占位、超容量淘汰最早的。
    #[test]
    fn dispatch_cache_replays_and_evicts() {
        let mut cache = DispatchCache::default();
        assert!(cache.get("a").is_none());
        // 第一个请求拿到处理权，第二个同 id 只能等——并发去重的关键。
        assert!(matches!(cache.reserve("a"), Reservation::Proceed));
        assert!(matches!(cache.reserve("a"), Reservation::Wait(_)));
        cache.complete("a", serde_json::json!({ "revision": 1 }), false);
        let (payload, is_error) = cache.get("a").expect("应命中");
        assert_eq!(payload["revision"], 1);
        assert!(!is_error);

        // 失败/取消：撤掉占位、不记录结果，同 id 可以再来一次。
        assert!(matches!(cache.reserve("b"), Reservation::Proceed));
        cache.release("b");
        assert!(cache.get("b").is_none(), "失败不记录结果");
        assert!(
            matches!(cache.reserve("b"), Reservation::Proceed),
            "释放后应能重新处理"
        );

        for index in 0..DispatchCache::CAPACITY {
            let key = format!("k{index}");
            cache.reserve(&key);
            cache.complete(&key, serde_json::json!({}), false);
        }
        assert!(cache.get("a").is_none(), "最早的条目应被淘汰");
    }

    /// 游戏安装目录推断：`bin/x64/`、`bin/`、根目录三种布局都要命中，
    /// 且返回的是 `data` 目录本身（read-data 的语义）；找不到时返回 None。
    #[test]
    fn factorio_data_dir_handles_common_layouts() {
        let root = std::env::temp_dir().join(format!("metatorio-install-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("data")).unwrap();
        let expected = root.join("data");
        let bin_x64 = root.join("bin").join("x64");
        std::fs::create_dir_all(&bin_x64).unwrap();
        let exe = bin_x64.join("factorio.exe");
        std::fs::write(&exe, b"").unwrap();
        assert_eq!(factorio_data_dir(&exe), Some(expected.clone()));

        let flat = root.join("bin").join("factorio");
        std::fs::write(&flat, b"").unwrap();
        assert_eq!(factorio_data_dir(&flat), Some(expected.clone()));

        let bare = root.join("factorio");
        std::fs::write(&bare, b"").unwrap();
        assert_eq!(factorio_data_dir(&bare), Some(expected));

        let elsewhere =
            std::env::temp_dir().join(format!("metatorio-install-x-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&elsewhere);
        std::fs::create_dir_all(&elsewhere).unwrap();
        let stray = elsewhere.join("factorio");
        std::fs::write(&stray, b"").unwrap();
        assert_eq!(factorio_data_dir(&stray), None, "没有 data/ 时不应猜");

        let _ = std::fs::remove_dir_all(&root);
        let _ = std::fs::remove_dir_all(&elsewhere);
    }

    #[test]
    fn empty_recipe_categories_default_to_crafting() {
        let recipe = RecipeComponent {
            categories: None,
            ..Default::default()
        };
        assert_eq!(effective_recipe_categories(&recipe), vec!["crafting"]);
        let recipe = RecipeComponent {
            categories: Some(vec!["smelting".to_string()]),
            ..Default::default()
        };
        assert_eq!(effective_recipe_categories(&recipe), vec!["smelting"]);
    }

    #[test]
    fn empty_resource_category_defaults_to_basic_solid() {
        let resource = ResourceEntityComponent {
            category: String::new(),
            ..Default::default()
        };
        assert_eq!(effective_resource_category(&resource), "basic-solid");
        let resource = ResourceEntityComponent {
            category: "calcite".to_string(),
            ..Default::default()
        };
        assert_eq!(effective_resource_category(&resource), "calcite");
    }

    /// 复刻用户操作序列（自动规划）：新建项目 → 新建工厂 → 设目标 =
    /// legendary electromagnetic-plant（amount 1e-6 vs 1.0）→ 星球
    /// fulgora → 主品质 legendary → 规划偏好"使用最佳插件"（枚举传奇
    /// 品质 module-3 四件套）→ 严格输入 → 自动规划。
    ///
    /// 诊断：对比目标倍率的可解性（倍率不变性问题暂缓，见
    /// global_scale_sensitivity 测试注释）。跑一次约 100 秒（真实 dump
    /// 16 万候选），标记 ignore 避免拖慢常规测试；调查时手动运行。
    #[test]
    #[ignore]
    fn fulgora_legendary_plant_auto_plan_scale_invariance() {
        use metatorio_runtime::message::{
            ApplicationAction, FactoryAction, FactoryContextAction, PlanningAction, ProjectAction,
        };

        // 仓库内真实 dump（相对路径，测试可移植；不依赖机器上的 %APPDATA%）。
        let path = concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../assets/data-raw-dump.json"
        );
        if !std::path::Path::new(path).exists() {
            eprintln!("[skip] 无真实 dump（{path}），跳过");
            return;
        }
        let raw = std::fs::read(path).expect("读 dump");
        let dump: serde_json::Value = serde_json::from_slice(&raw).expect("解析 dump");
        let store = PrototypeStore::load(&dump).expect("dump 加载失败");

        let mut runtime = Runtime::new();
        runtime.install_context("real".to_string(), store);
        runtime.set_active_context(Some("real".to_string()));

        // 1. 新建项目。
        runtime
            .dispatch(AppMessage::Application(ApplicationAction::NewProject {
                name: "test".to_string(),
            }))
            .unwrap();
        let project = runtime.state.document.projects[0].id;
        // 2. 新建工厂。
        runtime
            .dispatch(AppMessage::Project {
                project,
                action: ProjectAction::AddFactory {
                    name: "factory".to_string(),
                    template: metatorio_runtime::message::FactoryTemplate::Empty,
                },
            })
            .unwrap();
        let factory = runtime.state.project(project).unwrap().factories[0].id;

        // 4. 星球 fulgora + 主品质 legendary。
        runtime
            .dispatch(AppMessage::Factory {
                project,
                factory,
                action: FactoryAction::Context(FactoryContextAction::SetPlanet {
                    planet: Some("fulgora".to_string()),
                }),
            })
            .unwrap();
        runtime
            .dispatch(AppMessage::Project {
                project,
                action: ProjectAction::SetMajorQuality {
                    quality: "legendary".to_string(),
                },
            })
            .unwrap();

        // 5. 规划偏好"使用最佳插件"：枚举传奇品质的 module-3 四件套
        //    （前端 applyBestModules：清空后逐个添加）。
        for name in [
            "efficiency-module-3",
            "speed-module-3",
            "productivity-module-3",
            "quality-module-3",
        ] {
            runtime
                .dispatch(AppMessage::Project {
                    project,
                    action: ProjectAction::Planning(PlanningAction::AddEnumeratedModule {
                        module: IdWithQuality::new(name, "legendary"),
                    }),
                })
                .unwrap();
        }
        // 6. 严格输入。
        runtime
            .dispatch(AppMessage::Factory {
                project,
                factory,
                action: FactoryAction::SetStrictSource { strict: true },
            })
            .unwrap();

        // 7. 品质上限提升到 legendary（UI 设传奇目标时"超出会自动提升"）。
        runtime
            .dispatch(AppMessage::Project {
                project,
                action: metatorio_runtime::message::ProjectAction::SetQualityLimit {
                    quality: Some("legendary".to_string()),
                },
            })
            .unwrap();

        // 复刻用户操作：同一工厂，先设目标 1/s 点自动规划，再改 0.001/s
        // 点自动规划。auto_plan 会用选中机制替换工厂机制（第二次跑时
        // 工厂已有第一次的机制，但目标倍率变化不应影响可解性）。
        // 同一目标跑两次验证求解确定性（用户 0.001 可解、测试不可解，
        // 若两次不一致说明非确定性）。
        fn set_target(runtime: &mut Runtime, project: ProjectId, factory: FactoryId, amount: f64) {
            // 复刻 UI 修改目标金额（SetAmount，目标 id 不变——与删除重建
            // 不同，后者会改变目标列表顺序影响 LP 目标表达式结构）。
            let targets = runtime
                .state
                .factory(project, factory)
                .unwrap()
                .targets
                .clone();
            if let Some(target) = targets.first() {
                runtime
                    .dispatch(AppMessage::Factory {
                        project,
                        factory,
                        action: FactoryAction::Target(
                            metatorio_runtime::message::TargetAction::SetAmount {
                                target: target.id,
                                amount,
                            },
                        ),
                    })
                    .unwrap();
            } else {
                runtime
                    .dispatch(AppMessage::Factory {
                        project,
                        factory,
                        action: FactoryAction::Flow(
                            metatorio_runtime::message::FlowAction::AddToTarget {
                                flow: DualVar::Item(IdWithQuality::new(
                                    "electromagnetic-plant",
                                    "legendary",
                                )),
                                amount,
                            },
                        ),
                    })
                    .unwrap();
            }
        }

        // 每个目标用新工厂隔离（auto_plan 会替换机制），验证确定性。
        fn make_factory(runtime: &mut Runtime, project: ProjectId, amount: f64) -> FactoryId {
            runtime
                .dispatch(AppMessage::Project {
                    project,
                    action: ProjectAction::AddFactory {
                        name: format!("factory-{amount}"),
                        template: metatorio_runtime::message::FactoryTemplate::Empty,
                    },
                })
                .unwrap();
            let factory = runtime
                .state
                .project(project)
                .unwrap()
                .factories
                .last()
                .unwrap()
                .id;
            runtime
                .dispatch(AppMessage::Factory {
                    project,
                    factory,
                    action: FactoryAction::Context(FactoryContextAction::SetPlanet {
                        planet: Some("fulgora".to_string()),
                    }),
                })
                .unwrap();
            runtime
                .dispatch(AppMessage::Project {
                    project,
                    action: ProjectAction::SetMajorQuality {
                        quality: "legendary".to_string(),
                    },
                })
                .unwrap();
            runtime
                .dispatch(AppMessage::Factory {
                    project,
                    factory,
                    action: FactoryAction::SetStrictSource { strict: true },
                })
                .unwrap();
            set_target(runtime, project, factory, amount);
            factory
        }

        // 复刻用户操作：fulgora 传奇电磁工厂自动规划，对比目标倍率
        // （1e-6 vs 1.0）的可解性。这是诊断测试：记录两种倍率的结果，
        // 不强制断言（倍率不变性问题暂缓，根因是 dual_scale 达 5.85e5
        // 导致 global_scale 极小、microlp 数值路径随目标常数变化）。
        let mut outcomes = Vec::new();
        for (label, amount) in [("1e-6（小目标）", 1e-6), ("1.0（大目标）", 1.0)] {
            let factory = make_factory(&mut runtime, project, amount);
            let result = runtime.auto_plan(project, factory);
            let status = match &result {
                Ok(solve) => match &solve.status {
                    SolveStatus::Solved { .. } => "Solved".to_string(),
                    SolveStatus::NotSolved { description, .. } => {
                        format!("NotSolved: {description}")
                    }
                },
                Err(error) => format!("Err: {error}"),
            };
            eprintln!("{label}: {status}");
            outcomes.push((label, amount, result));
        }
        // 记录诊断：两种倍率结果（供后续倍率不变性调查）。
        eprintln!(
            "倍率对比：1e-6={:?}，1.0={:?}",
            outcomes[0].2.is_ok(),
            outcomes[1].2.is_ok()
        );
    }
}

#[cfg(test)]
mod fusion_tests {
    use super::*;
    #[test]
    fn fusion_catalog_details_suggestions_and_quality_facts() {
        let dump = serde_json::json!({
            "quality":{"normal":{"level":0,"next":"rare","order":"a"},"rare":{"level":2,"default_multiplier":1.6,"order":"b"}},
            "fluid":{"cold":{"default_temperature":-150},"hot":{"default_temperature":180},"plasma":{"default_temperature":1000000,"max_temperature":10000000,"heat_capacity":"25J"}},
            "fusion-reactor":{"r":{"max_fluid_usage":4.0/60.0,"power_input":"10MW","burner":{"fuel_categories":["fusion"]},"energy_source":{"type":"electric"},"input_fluid_box":{"filter":"cold"},"output_fluid_box":{"filter":"plasma"}}},
            "fusion-generator":{"g":{"max_fluid_usage":2.0/60.0,"energy_source":{"type":"electric","output_flow_limit":"50MW"},"input_fluid_box":{"filter":"plasma"},"output_fluid_box":{"filter":"hot"}}}
        });
        let store = PrototypeStore::load(&dump).unwrap();
        let index = catalog_index_from_store(&store, &HashMap::new());
        assert!(
            index
                .iter()
                .any(|e| e.kind == "fusion-reactor" && e.name == "r")
        );
        assert!(
            index
                .iter()
                .any(|e| e.kind == "fusion-generator" && e.name == "g")
        );
        assert!(
            suggest_for_flow(&store, DualVar::Electricity)
                .iter()
                .any(|s| s.kind == "fusion-generator")
        );
        let state = AppState::default();
        state
            .runtime
            .lock()
            .unwrap()
            .install_context("fusion".into(), store);
        let reactor =
            prototype_detail(&state, "fusion".into(), "fusion-reactor".into(), "r".into())
                .unwrap()
                .unwrap();
        assert_eq!(reactor.output_fluid_filter.as_deref(), Some("plasma"));
        assert_eq!(reactor.burner_fuel_categories, ["fusion"]);
        let facts = reactor.calculation;
        let stats = &facts
            .qualities
            .iter()
            .find(|q| q.quality == "rare")
            .unwrap()
            .stats;
        assert!(
            stats
                .iter()
                .any(|s| s.key == "power" && (s.value - 10e6).abs() < 1e-5)
        );
        assert!(
            stats
                .iter()
                .any(|s| s.key == "fusion-fuel-power" && (s.value - 160e6).abs() < 1e-5)
        );
        assert_eq!(
            mechanic_quality_level(
                &["normal".into(), "rare".into()],
                &Mechanic::FusionGenerator(metatorio_core::FusionGeneratorMechanic {
                    generator: IdWithQuality::new("g", "rare"),
                    temperature: None
                })
            ),
            1
        );
    }
}
