use metatorio_core::{
    Accessible, BeaconConfig, DualVar, Fuel, IdWithQuality, LocatedDualVar, Location, ModuleConfig,
};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::document::{
    AutoBeaconPlan, BeaconLayoutStrategy, FlowTarget, InfiniteTechLevel, MechanicKind,
    RecipeProductivity, TargetExpression, TargetTerm, TimeScale,
};
use crate::id::{
    ExternalInputId, FactoryId, MechanicId, ProjectId, TargetExpressionId, TargetId, TargetTermId,
    UniverseId,
};

// A missing setter argument must not be interpreted as a deliberate reset.
// deserialize_with makes the key mandatory while accepting an explicit null.
// schema_with keeps the same nullable value in MCP (schemars(required) strips null).
/// 与框架无关的「用户意图」。渲染层应当发出这些消息，而不是直接改项目文档。
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(
    tag = "scope",
    content = "action",
    rename_all = "kebab-case",
    deny_unknown_fields
)]
pub enum AppMessage {
    Application(ApplicationAction),
    Project {
        project: ProjectId,
        action: ProjectAction,
    },
    Factory {
        project: ProjectId,
        factory: FactoryId,
        action: FactoryAction,
    },
    /// 普通工厂和宇宙工厂共用的局部设置。未覆盖的属性跟随项目。
    Settings {
        project: ProjectId,
        target: crate::analysis::AnalysisScope,
        action: crate::SettingAction,
    },
    /// 只读分析的显示参数。编辑项目默认值时需明确传 target: null。
    Inspection {
        project: ProjectId,
        #[serde(deserialize_with = "Option::deserialize")]
        #[schemars(schema_with = "Option::<crate::analysis::AnalysisScope>::json_schema")]
        #[cfg_attr(feature = "specta", specta(type = Option<crate::analysis::AnalysisScope>))]
        target: Option<crate::analysis::AnalysisScope>,
        field: String,
        action: InspectionAction,
    },
    /// 只禁用设备检查确认的不兼容行。必须使用检查时的 EditGuard 提交。
    DisableIncompatible {
        project: ProjectId,
        target: crate::analysis::AnalysisScope,
        mechanics: Vec<MechanicId>,
    },
    /// 宇宙工厂：与普通工厂并列，使用 LocatedMechanic / LocatedDualVar。
    Universe {
        project: ProjectId,
        universe: UniverseId,
        action: UniverseAction,
    },
    /// 撤销/重做：与普通编辑走同一条 dispatch 管线，GUI 与 MCP 共享同一入口
    /// 与同一份历史（见 RuntimeState 的 undo/redo）。
    History(HistoryAction),
}

impl AppMessage {
    /// The scope owner for acquiring a game context or an editor guard.
    /// Application commands and history have separate lifetime checks.
    pub fn project(&self) -> Option<ProjectId> {
        match self {
            Self::Application(_) | Self::History(_) => None,
            Self::Project { project, .. }
            | Self::Settings { project, .. }
            | Self::Inspection { project, .. }
            | Self::DisableIncompatible { project, .. }
            | Self::Factory { project, .. }
            | Self::Universe { project, .. } => Some(*project),
        }
    }
}

/// JSON text preserves integer precision over the WebView boundary.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[serde(rename_all = "kebab-case", deny_unknown_fields)]
pub enum InspectionAction {
    Set {
        json: String,
    },
    Localize,
    /// Resume inheritance, or restore the registered default at the project.
    Reset,
}

pub type RuntimeMessage = AppMessage;

// These records come from the save format. Preserve supported defaults
// (e.g. omitted row IDs and older cost tables), but do not turn a misspelled
// price, bound or tower configuration into its default during an edit.
// Forward the original map so that duplicates still reach the typed decoder.
fn named_input<'de, T: Deserialize<'de>, D: serde::Deserializer<'de>>(d: D) -> Result<T, D::Error> {
    use serde::de::{Error, MapAccess, Visitor, value::MapAccessDeserializer};

    struct Record<T>(std::marker::PhantomData<T>);
    impl<'de, T: Deserialize<'de>> Visitor<'de> for Record<T> {
        type Value = T;

        fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            f.write_str("含具名字段的编辑对象")
        }

        fn visit_map<M: MapAccess<'de>>(self, map: M) -> Result<T, M::Error> {
            let mut unknown = None;
            let value = serde_ignored::deserialize(MapAccessDeserializer::new(map), |path| {
                unknown.get_or_insert_with(|| path.to_string());
            })?;
            match unknown {
                Some(path) => Err(M::Error::custom(format!("编辑参数含未知字段 {path}"))),
                None => Ok(value),
            }
        }
    }
    d.deserialize_map(Record(std::marker::PhantomData))
}

#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ExternalPrice<F> {
    pub flow: F,
    pub penalty: f64,
}

/// 撤销/重做动作（scope = "history"）。
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub enum HistoryAction {
    Undo,
    Redo,
}

/// 文件、游戏数据上下文、更新与进程级操作。
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "kebab-case", deny_unknown_fields)]
pub enum ApplicationAction {
    /// 新建项目及一个默认空工厂，两个 id 都由 created 回传。
    NewProject {
        name: String,
    },
    OpenProject {
        path: String,
    },
    SaveProject {
        project: ProjectId,
    },
    SaveProjectAs {
        project: ProjectId,
        path: String,
    },
    CloseProject {
        project: ProjectId,
        decision: CloseDecision,
    },
    DeleteProject {
        project: ProjectId,
        decision: DeleteDecision,
    },
    ReorderProject {
        project: ProjectId,
        position: usize,
    },
    LoadGameContext {
        executable_path: String,
        mod_path: Option<String>,
    },
    LoadCachedContext,
    /// 切换当前激活的上下文（`None` = 不激活任何上下文）。
    ///
    /// 上下文注册表（磁盘缓存清单 + 内存 store）由 app 层持有，reducer 不
    /// 接触它，因此 reducer 只发 [`RuntimeCommand::SetActiveContext`]；app 层
    /// 负责校验 id 是否存在、按需从磁盘载入并广播 `contexts-changed`。
    SetActiveContext {
        #[serde(deserialize_with = "Option::deserialize")]
        #[schemars(schema_with = "Option::<String>::json_schema")]
        #[cfg_attr(feature = "specta", specta(type = Option<String>))]
        context: Option<String>,
    },
    /// 重命名已注册的上下文（只改显示名；id 是内容哈希，不可变）。
    RenameContext {
        id: String,
        name: String,
    },
    /// 删除已注册的上下文：被项目引用时拒绝，否则清缓存并卸载 store。
    DeleteContext {
        id: String,
    },
    /// **未实现**（三条更新动作）：reducer 会发出对应的 `RuntimeCommand`，但
    /// app 层没有实现——GUI 的自动更新走前端 `@tauri-apps/plugin-updater`。
    /// 调用会拿到明确的「未实现」错误，而不是静默成功。
    CheckForUpdate,
    InstallUpdate,
    RestartAfterUpdate,
}

#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub enum CloseDecision {
    Cancel,
    Discard,
    Save,
}

#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub enum DeleteDecision {
    Cancel,
    Confirm,
}

/// 项目级的持久改动（原先由 ProjectContext 承担）。
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "kebab-case", deny_unknown_fields)]
pub enum ProjectAction {
    SetName {
        name: String,
    },
    AddFactory {
        name: String,
        template: FactoryTemplate,
    },
    CloneFactory {
        factory: FactoryId,
    },
    RemoveFactory {
        factory: FactoryId,
    },
    ReorderFactory {
        factory: FactoryId,
        position: usize,
    },
    AddUniverse {
        name: String,
    },
    CloneUniverse {
        universe: UniverseId,
    },
    RemoveUniverse {
        universe: UniverseId,
    },
    ReorderUniverse {
        universe: UniverseId,
        position: usize,
    },
    RenameUniverse {
        universe: UniverseId,
        name: String,
    },
    SetValue(
        #[serde(deserialize_with = "crate::settings::wire::deserialize_edit")]
        #[schemars(schema_with = "crate::settings::wire::edit_schema")]
        #[cfg_attr(feature = "specta", specta(type = crate::settings::wire::Values<true>))]
        crate::SettingValue,
    ),
    SetTimeScale {
        time_scale: TimeScale,
    },
    SetAllAccessible {
        enabled: bool,
    },
    /// 添加里程碑（默认解锁；`unlocked=false` 的节点剪枝——自身不可达并
    /// 阻断依赖它的对象，模拟科技树不同分支）。
    AddMilestone {
        node: Accessible,
        unlocked: bool,
    },
    SetMilestoneUnlocked {
        node: Accessible,
        unlocked: bool,
    },
    RemoveMilestone {
        node: Accessible,
    },
    /// 把里程碑整体重置为「默认集合」（实验室消耗的科技瓶物品，全部解锁）。
    ///
    /// 默认集合由原型仓库推导，而 reducer 不持有 store，因此本变体在
    /// [`crate::Runtime::dispatch`] 进入 reducer 之前被拦截解析；reducer 层
    /// 的同名分支只兜底报错（见 `RuntimeState::dispatch`）。
    SetDefaultMilestones,
    SetMiningProductivity {
        productivity: f64,
    },
    SetIgnoreProductivity {
        ignore: bool,
    },
    SetRecipeProductivity {
        #[serde(deserialize_with = "named_input")]
        #[cfg_attr(feature = "specta", specta(type = RecipeProductivity))]
        productivity: RecipeProductivity,
    },
    RemoveRecipeProductivity {
        recipe: String,
    },
    SetInfiniteTechLevel {
        #[serde(deserialize_with = "named_input")]
        #[cfg_attr(feature = "specta", specta(type = InfiniteTechLevel))]
        level: InfiniteTechLevel,
    },
    RemoveInfiniteTechLevel {
        tech: String,
    },
    SetQualityLimit {
        #[serde(deserialize_with = "Option::deserialize")]
        #[schemars(schema_with = "Option::<String>::json_schema")]
        #[cfg_attr(feature = "specta", specta(type = Option<String>))]
        quality: Option<String>,
    },
    /// 主品质。项目默认值可以在单个工厂中单独覆盖。
    SetMajorQuality {
        quality: String,
    },
    /// 选择该项目使用的 LP 后端。
    SetSolver {
        solver: metatorio_solver::LpSolver,
    },
    SetReactorNeighbours {
        estimates: std::collections::BTreeMap<String, u8>,
    },
    SetOrbitalTransportCosts {
        #[serde(deserialize_with = "named_input")]
        #[cfg_attr(feature = "specta", specta(type = crate::document::OrbitalTransportCosts))]
        costs: crate::document::OrbitalTransportCosts,
    },
    /// 把项目绑定到某个游戏上下文（缓存 id）；`None` 表示用当前激活上下文。
    SetContext {
        #[serde(deserialize_with = "Option::deserialize")]
        #[schemars(schema_with = "Option::<String>::json_schema")]
        #[cfg_attr(feature = "specta", specta(type = Option<String>))]
        context: Option<String>,
    },
    Planning(PlanningAction),
}

#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub enum FactoryTemplate {
    Empty,
    DefaultMechanics,
}

/// 对某个工厂文档的改动。
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "kebab-case", deny_unknown_fields)]
pub enum FactoryAction {
    /// 一次提交一组预算。只有运行时校验过的前沿快照可以携带候选机制。
    SetBudgets {
        #[serde(deserialize_with = "crate::analysis::metrics::requested_budgets")]
        #[cfg_attr(feature = "specta", specta(type = Vec<crate::analysis::Budget>))]
        budgets: Vec<crate::analysis::Budget>,
        /// 草稿开始时的预算。提供时在同一事务内检查，避免覆盖其它客户端的编辑。
        #[serde(
            default,
            skip_serializing_if = "Option::is_none",
            deserialize_with = "crate::analysis::metrics::expected_budgets"
        )]
        #[cfg_attr(feature = "specta", specta(type = Option<Vec<crate::analysis::Budget>>))]
        expected: Option<Vec<crate::analysis::Budget>>,
        #[serde(skip)]
        #[cfg_attr(feature = "specta", specta(skip))]
        plan: Option<Vec<metatorio_core::Mechanic>>,
    },
    SetName {
        name: String,
    },
    SetStrictSource {
        strict: bool,
    },
    SetStrictSink {
        strict: bool,
    },
    Context(FactoryContextAction),
    Target(TargetAction),
    TargetExpression(TargetExpressionAction),
    ExternalInput(ExternalInputAction),
    MechanicList(MechanicListAction),
    Mechanic {
        mechanic: MechanicId,
        action: MechanicAction,
    },
    Flow(FlowAction),
    Cleanup(CleanupAction),
    Solve(SolveAction),
}

/// 宇宙工厂的动作。
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "kebab-case", deny_unknown_fields)]
pub enum UniverseAction {
    /// 一次提交一组预算。只有运行时校验过的前沿快照可以携带候选机制。
    SetBudgets {
        #[serde(deserialize_with = "crate::analysis::metrics::requested_budgets")]
        #[cfg_attr(feature = "specta", specta(type = Vec<crate::analysis::Budget>))]
        budgets: Vec<crate::analysis::Budget>,
        /// 草稿开始时的预算。提供时在同一事务内检查，避免覆盖其它客户端的编辑。
        #[serde(
            default,
            skip_serializing_if = "Option::is_none",
            deserialize_with = "crate::analysis::metrics::expected_budgets"
        )]
        #[cfg_attr(feature = "specta", specta(type = Option<Vec<crate::analysis::Budget>>))]
        expected: Option<Vec<crate::analysis::Budget>>,
        #[serde(skip)]
        #[cfg_attr(feature = "specta", specta(skip))]
        plan: Option<Vec<metatorio_core::LocatedMechanic>>,
    },
    Solve(SolveAction),
    Cleanup(CleanupAction),
    /// 一次写入同一宇宙的外供价格。只更新指定资源，包含地点。
    SetExternalPrices {
        prices: Vec<ExternalPrice<LocatedDualVar>>,
    },
    AddExternalInput {
        flow: LocatedDualVar,
        penalty: f64,
    },
    RemoveExternalInput {
        input: ExternalInputId,
    },
    SetExternalInputFlow {
        input: ExternalInputId,
        flow: LocatedDualVar,
    },
    SetExternalInputPenalty {
        input: ExternalInputId,
        penalty: f64,
    },
    ReorderExternalInput {
        input: ExternalInputId,
        position: usize,
    },
    ReorderTargetExpression {
        expression: TargetExpressionId,
        position: usize,
    },
    ReorderTargetExpressionTerm {
        expression: TargetExpressionId,
        term: TargetTermId,
        position: usize,
    },
    CloneMechanic {
        mechanic: MechanicId,
    },
    SetTransportItem {
        mechanic: MechanicId,
        item: IdWithQuality,
    },
    /// 添加一个本地机制；实际机制由 `kind.default_mechanic()` 生成。
    AddLocalMechanic {
        location: Location,
        kind: crate::document::MechanicKind,
    },
    /// 添加一个星球 -> 太空的火箭发运。
    AddRocketExport {
        location: Location,
        item: IdWithQuality,
    },
    /// 太空 -> 星球的显式轨道投送，按物品堆叠计价。
    AddOrbitalDrop {
        location: Location,
        item: IdWithQuality,
    },
    RemoveMechanic {
        mechanic: MechanicId,
    },
    ReorderMechanic {
        mechanic: MechanicId,
        position: usize,
    },
    SetMechanicEnabled {
        mechanic: MechanicId,
        enabled: bool,
    },
    SetStrictSource {
        strict: bool,
    },
    SetStrictSink {
        strict: bool,
    },
    SetMechanicLocation {
        mechanic: MechanicId,
        location: Location,
    },
    /// 高级入口：用 JSON 整体替换 Local 承载的原机制（用于尚无专用编辑器的种类）。
    SetLocalMechanic {
        mechanic: MechanicId,
        mechanic_json: String,
    },
    /// 修改 Local 承载的原机制；Transfer 不支持这个入口。
    Mechanic {
        mechanic: MechanicId,
        action: MechanicAction,
    },
    AddTarget {
        flow: LocatedDualVar,
        amount: f64,
    },
    RemoveTarget {
        target: TargetId,
    },
    SetTargetFlow {
        target: TargetId,
        flow: LocatedDualVar,
    },
    SetTargetAmount {
        target: TargetId,
        amount: f64,
    },
    ReorderTarget {
        target: TargetId,
        position: usize,
    },
    AddTargetExpression,
    RemoveTargetExpression {
        expression: TargetExpressionId,
    },
    SetTargetExpressionConstant {
        expression: TargetExpressionId,
        constant: f64,
    },
    AddTargetExpressionTerm {
        expression: TargetExpressionId,
        flow: LocatedDualVar,
    },
    RemoveTargetExpressionTerm {
        expression: TargetExpressionId,
        term: TargetTermId,
    },
    SetTargetExpressionTermFlow {
        expression: TargetExpressionId,
        term: TargetTermId,
        flow: LocatedDualVar,
    },
    SetTargetExpressionTermCoefficient {
        expression: TargetExpressionId,
        term: TargetTermId,
        coefficient: f64,
    },
}

#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "kebab-case", deny_unknown_fields)]
pub enum FactoryContextAction {
    SetPlanet {
        #[serde(deserialize_with = "Option::deserialize")]
        #[schemars(schema_with = "Option::<String>::json_schema")]
        #[cfg_attr(feature = "specta", specta(type = Option<String>))]
        planet: Option<String>,
    },
    SetSurface {
        #[serde(deserialize_with = "Option::deserialize")]
        #[schemars(schema_with = "Option::<String>::json_schema")]
        #[cfg_attr(feature = "specta", specta(type = Option<String>))]
        surface: Option<String>,
    },
    SetDebug { enabled: bool },
}

#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "kebab-case", deny_unknown_fields)]
pub enum TargetAction {
    Add {
        #[serde(deserialize_with = "named_input")]
        #[cfg_attr(feature = "specta", specta(type = FlowTarget))]
        target: FlowTarget,
    },
    Remove { target: TargetId },
    SetFlow { target: TargetId, flow: DualVar },
    SetAmount { target: TargetId, amount: f64 },
    Reorder { target: TargetId, position: usize },
}

#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "kebab-case", deny_unknown_fields)]
pub enum TargetExpressionAction {
    Add {
        #[serde(deserialize_with = "named_input")]
        #[cfg_attr(feature = "specta", specta(type = TargetExpression))]
        expression: TargetExpression,
    },
    Remove {
        expression: TargetExpressionId,
    },
    SetConstant {
        expression: TargetExpressionId,
        constant: f64,
    },
    AddTerm {
        expression: TargetExpressionId,
        #[serde(deserialize_with = "named_input")]
        #[cfg_attr(feature = "specta", specta(type = TargetTerm))]
        term: TargetTerm,
    },
    RemoveTerm {
        expression: TargetExpressionId,
        term: TargetTermId,
    },
    SetTermFlow {
        expression: TargetExpressionId,
        term: TargetTermId,
        flow: DualVar,
    },
    SetTermCoefficient {
        expression: TargetExpressionId,
        term: TargetTermId,
        coefficient: f64,
    },
    Reorder {
        expression: TargetExpressionId,
        position: usize,
    },
    ReorderTerm {
        expression: TargetExpressionId,
        term: TargetTermId,
        position: usize,
    },
}

#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "kebab-case", deny_unknown_fields)]
pub enum ExternalInputAction {
    /// 显式设价。更新已有行或新增，整组只写一次历史。
    SetPrices {
        prices: Vec<ExternalPrice<DualVar>>,
    },
    /// 已有相同资源时保留原价格并返回 existing_external_input。
    Add {
        #[serde(deserialize_with = "named_input")]
        #[cfg_attr(feature = "specta", specta(type = crate::document::ExternalInput))]
        input: crate::document::ExternalInput,
    },
    Remove {
        input: ExternalInputId,
    },
    SetFlow {
        input: ExternalInputId,
        flow: DualVar,
    },
    SetPenalty {
        input: ExternalInputId,
        penalty: f64,
    },
    Reorder {
        input: ExternalInputId,
        position: usize,
    },
    /// **未实现**：reducer 会发出 `ReplaceExternalInputs` 命令，app 层没有实现
    /// （GUI 的「隐式来源」走只读的 `implicit_sources` 命令 + `external-input`
    /// 消息）。调用会拿到明确的「未实现」错误。
    ReplaceFromLocation {
        location: ExternalLocation,
    },
}

#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub enum ExternalLocation {
    Planet(String),
    Surface(String),
}

#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "kebab-case", deny_unknown_fields)]
pub enum MechanicListAction {
    Add {
        kind: MechanicKind,
    },
    Remove {
        mechanic: MechanicId,
    },
    Clone {
        mechanic: MechanicId,
    },
    Reorder {
        mechanic: MechanicId,
        position: usize,
    },
    SetEnabled {
        mechanic: MechanicId,
        enabled: bool,
    },
}

/// 温度（℃）。传 null 恢复该字段的默认行为，不得省略要编辑的字段。
/// 流体流的身份使用整数温度，热网供热温度保留小数。
/// - Input 选择输入流体或等离子体温度，默认按原型决定。
/// - Output 选择连续加热的输出流体温度，默认使用最高温度。
/// - Fuel 选择指定流体燃料的温度，默认按流体原型决定。
/// - Heat 限制热源的可用温度，默认按额定负荷运行。
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub enum TemperatureEdit {
    Input(Option<i32>),
    Output(Option<i32>),
    Fuel(Option<i32>),
    Heat(Option<f64>),
}

/// 对一个机制的操作。跨机制的编辑由目标能力分派；旧的按种类分派的
/// 消息仍要求种类匹配，防止过期或错误的操作写入其他类型的机制。
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub enum MechanicAction {
    SetTemperature(TemperatureEdit),
    VirtualScience(ItemFuelMechanicAction),
    Recipe(RecipeMechanicAction),
    Mining(MiningMechanicAction),
    Spoil(SpoilMechanicAction),
    Plant(PlantMechanicAction),
    ItemFuel(ItemFuelMechanicAction),
    ItemLaunch(ItemLaunchMechanicAction),
    Generator(GeneratorMechanicAction),
    Boiler(BoilerMechanicAction),
    Reactor(ReactorMechanicAction),
    FusionReactor(ReactorMechanicAction),
    FusionGenerator(FusionGeneratorMechanicAction),
    Solar(SolarMechanicAction),
    FluidFuel(FluidFuelMechanicAction),
    FluidHeat(FluidHeatMechanicAction),
    TileExtract(TileExtractMechanicAction),
    TileDispose(TileDisposeMechanicAction),
}

#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub enum RecipeMechanicAction {
    SetRecipe { recipe: IdWithQuality },
    SetMachine { machine: IdWithQuality },
    SetFuel { fuel: Option<Fuel> },
    SetFuelTemperature { temperature: Option<i32> },
    Module(ModuleAction),
}

#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub enum MiningMechanicAction {
    SetResource { resource: String },
    SetMachine { machine: IdWithQuality },
    SetFuel { fuel: Option<Fuel> },
    SetFuelTemperature { temperature: Option<i32> },
    Module(ModuleAction),
}

#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub enum SpoilMechanicAction {
    SetItem { item: IdWithQuality },
}

/// 地格抽取：换地格（决定产出哪种流体）或换机械（决定速率）。
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub enum TileExtractMechanicAction {
    SetTile { tile: String },
    SetMachine { machine: IdWithQuality },
}

/// 地格销毁：换地格（必须带 `destroys_dropped_items`）或换被销毁的物品。
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub enum TileDisposeMechanicAction {
    SetTile { tile: String },
    SetItem { item: IdWithQuality },
}

#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub enum PlantMechanicAction {
    SetSeed { seed: IdWithQuality },
}

#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub enum ItemFuelMechanicAction {
    SetItem { item: IdWithQuality },
}

#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub enum ItemLaunchMechanicAction {
    SetItem { item: IdWithQuality },
    SetWeightMode { weight_mode: bool },
}

#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub enum GeneratorMechanicAction {
    SetGenerator { generator: IdWithQuality },
    SetFluid { fluid: String },
    SetTemperature { temperature: Option<i32> },
}

#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub enum BoilerMechanicAction {
    SetBoiler {
        boiler: IdWithQuality,
    },
    SetFluid {
        fluid: String,
    },
    SetTemperature {
        temperature: Option<i32>,
    },
    /// `HeatFluidInside` 模式的输出温度（见 `BoilerMechanic::output_temperature`）。
    SetOutputTemperature {
        temperature: Option<i32>,
    },
    /// Heat-buffer temperature at the boiler. Clear to request full load.
    SetHeatTemperature {
        temperature: Option<f64>,
    },
    SetFuel {
        fuel: Option<Fuel>,
    },
    SetFuelTemperature {
        temperature: Option<i32>,
    },
    // SetMode（工作模式）已移除：锅炉 mode 只读，运行/展开时从原型读取。
}

#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub enum ReactorMechanicAction {
    SetReactor { reactor: IdWithQuality },
    SetFuel { fuel: Option<Fuel> },
    SetNeighbours { neighbours: Option<u8> },
}

#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub enum SolarMechanicAction {
    SetSolarPanel { solar_panel: IdWithQuality },
    SetAccumulator { accumulator: IdWithQuality },
}

#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub enum FluidFuelMechanicAction {
    SetFluid { fluid: String },
}

#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub enum FluidHeatMechanicAction {
    SetFluid { fluid: String },
    SetTemperature { temperature: Option<i32> },
}

/// 整组替换必须明确给出两列及每座塔的所有字段。存档里的默认值仅适用于迁移，
/// 不能让命令中漏写或拼错的字段清空已有配置。
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ModuleConfigInput {
    pub modules: Vec<IdWithQuality>,
    pub beacons: Vec<BeaconConfigInput>,
}

#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct BeaconConfigInput {
    pub modules: Vec<(IdWithQuality, usize)>,
    pub beacon: IdWithQuality,
    pub count: usize,
    pub share: f64,
}

impl From<ModuleConfig> for ModuleConfigInput {
    fn from(config: ModuleConfig) -> Self {
        let ModuleConfig { modules, beacons } = config;
        let beacons = beacons
            .into_iter()
            .map(|b| BeaconConfigInput {
                modules: b.modules,
                beacon: b.beacon,
                count: b.count,
                share: b.share,
            })
            .collect();
        Self { modules, beacons }
    }
}

impl From<ModuleConfigInput> for ModuleConfig {
    fn from(input: ModuleConfigInput) -> Self {
        let ModuleConfigInput { modules, beacons } = input;
        let beacons = beacons
            .into_iter()
            .map(|b| BeaconConfig {
                modules: b.modules,
                beacon: b.beacon,
                count: b.count,
                share: b.share,
            })
            .collect();
        Self { modules, beacons }
    }
}

/// ReplaceConfig 以一次编辑替换整套插件和插件塔，其余操作按槽位或列表下标编辑。
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "kebab-case", deny_unknown_fields)]
pub enum ModuleAction {
    ReplaceConfig {
        #[serde(deserialize_with = "named_input")]
        #[cfg_attr(feature = "specta", specta(type = ModuleConfigInput))]
        config: ModuleConfigInput,
    },
    SetModuleSlot {
        slot: usize,
        #[serde(deserialize_with = "Option::deserialize")]
        #[schemars(schema_with = "Option::<IdWithQuality>::json_schema")]
        #[cfg_attr(feature = "specta", specta(type = Option<IdWithQuality>))]
        module: Option<IdWithQuality>,
    },
    /// 钳制插件数量到机器槽位上限（由外层适配层触发）。
    ClampModules {
        max: usize,
    },
    ClearModules,
    /// 添加一个插件塔配置。必须携带插件塔本体（不允许空 id），且不能与已有
    /// 插件塔重复——"插件塔配置必须绑定一个有效插件塔"。
    AddBeacon {
        beacon: IdWithQuality,
    },
    RemoveBeacon {
        beacon: usize,
    },
    SetBeacon {
        beacon: usize,
        value: IdWithQuality,
    },
    SetBeaconCount {
        beacon: usize,
        count: usize,
    },
    SetBeaconShare {
        beacon: usize,
        share: f64,
    },
    AddBeaconModule {
        beacon: usize,
        module: IdWithQuality,
    },
    RemoveBeaconModule {
        beacon: usize,
        module: usize,
    },
    SetBeaconModule {
        beacon: usize,
        module: usize,
        value: IdWithQuality,
    },
    SetBeaconModuleCount {
        beacon: usize,
        module: usize,
        count: usize,
    },
}

/// 项目级的自动规划偏好：描述规划器如何枚举备选方案，**故意**不绑定任何单个机制。
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "kebab-case", deny_unknown_fields)]
pub enum PlanningAction {
    SetIgnoreSurfaceConditions {
        ignore: bool,
    },
    SetPreserveExistingMechanics {
        preserve: bool,
    },
    SetAlternativeCount {
        #[schemars(
            range(min = 1),
            description = "自动规划按每项操作补选至指定的机型数。符合条件的机器偏好全部保留并计入该数量。同机型不同品质各自参选，只占一个名额。"
        )]
        count: usize,
    },
    AddMachinePreference {
        machine: IdWithQuality,
    },
    RemoveMachinePreference {
        machine: IdWithQuality,
    },
    ReorderMachinePreference {
        machine: IdWithQuality,
        position: usize,
    },
    AddEnumeratedModule {
        module: IdWithQuality,
    },
    RemoveEnumeratedModule {
        module: IdWithQuality,
    },
    /// 用「每个插件类别中 tier 最高的插件」整体替换**项目级**枚举插件列表
    /// （`planning.enumerate_modules`，自动规划参与组合的插件集合）。
    ///
    /// 语义要点：
    /// - 这是**项目级**偏好，所以不接收 factory / mechanic——旧版
    ///   `UseBestModules { factory, mechanic }` 把 factory/mechanic 塞进一个项目级
    ///   设置里，语义错位，且 app 层从未实现；
    /// - **品质必须由调用方显式给出**，运行时不做任何推断。品质是特殊维度：
    ///   「解锁了某个品质」不等于「能大规模量产该品质的插件」（产能、废料、
    ///   配方链都可能卡住），所以不能拿「项目品质上限」之类的东西当默认值。
    ///   GUI 的「使用最佳插件」传项目主品质（`project.settings.major_quality`），
    ///   与品质无关的调用方应传 `normal`；
    /// - 候选按**当前可达性**过滤（不可达插件不进枚举列表）；
    /// - 同类别 tier 并列时取名字最小者，保证确定性与幂等。
    ///
    /// 需要原型仓库（reducer 不持有），因此在 [`crate::Runtime::dispatch`] 进入
    /// reducer 之前拦截解析；reducer 分支只兜底报错。
    UseBestModules {
        quality: String,
    },
    AddEnumeratedBeacon,
    /// 在单条撤销历史中直接创建带原型与插件配置的插件塔枚举计划（避免产生中间空条目）。
    AddEnumeratedBeaconWithPrototype {
        beacon: IdWithQuality,
    },
    RemoveEnumeratedBeacon {
        beacon: usize,
    },
    SetEnumeratedBeacon {
        beacon: usize,
        #[serde(deserialize_with = "named_input")]
        #[cfg_attr(feature = "specta", specta(type = AutoBeaconPlan))]
        plan: AutoBeaconPlan,
    },
    SetEnumeratedBeaconStrategy {
        beacon: usize,
        strategy: BeaconLayoutStrategy,
    },
    EnumeratedBeaconModule {
        beacon: usize,
        action: ModuleAction,
    },
}

#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "kebab-case", deny_unknown_fields)]
pub enum FlowAction {
    AddToTarget {
        flow: DualVar,
        amount: f64,
    },
    AddToExternalInput {
        flow: DualVar,
        penalty: f64,
    },
    /// **未实现**：reducer 会发出 `RequestSuggestions` 命令，但 app 层没有实现
    /// （GUI 的「建议」面板走只读的 `suggest` 命令，返回候选后由前端用
    /// `mechanic-list` 消息落地）。调用会拿到明确的「未实现」错误。
    RequestSuggestions {
        flow: DualVar,
        amount: f64,
    },
}

#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub enum CleanupAction {
    /// 移除用量**恰为 0** 的机制（后端只给精确顶点解，未用到的就是精确 0）。
    RemoveUnused,
    /// 历史别名，语义已与 [`Self::RemoveUnused`] 合并（同为"用量恰为 0"）。
    RemoveUnsolvable,
    /// 按求解用量从大到小重排机制（不动机制集合）。
    SortBySolutionRate,
}

#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub enum SolveAction {
    /// 按工厂**当前的** `strict_source` / `strict_sink` 重新求解（不修改文档设置）。
    Recompute,
    /// 自动规划：按项目的枚举偏好生成候选机制 → LP 选优 → **回写机制列表** → 重解。
    ///
    /// **总是按严格供给（strict source）求解**，并在回写时把工厂的 `strict_source`
    /// 置为 true：规划用严格供给算出 A，而普通重解按工厂设置可能给出 B，同一个工厂
    /// 两套结果会让人和 agent 都无法判断哪个算数。因此调用方**不需要**先手动开严格
    /// 供给；如果只想按当前设置重解，用 `recompute`。
    ///
    /// 候选空间由 `planning`（替代数量 / 机器偏好 / 枚举插件 / 枚举插件塔）决定。
    AutoPlan,
}

/// 提交后仍需宿主执行的操作。品质和设备修复已在本次编辑中完成。
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub enum RuntimeCommand {
    RecomputeUniverse {
        project: ProjectId,
        universe: UniverseId,
    },
    AutoPlanUniverse {
        project: ProjectId,
        universe: UniverseId,
    },
    CleanupUniverse {
        project: ProjectId,
        universe: UniverseId,
        action: CleanupAction,
    },
    Recompute {
        project: ProjectId,
        factory: FactoryId,
    },
    AutoPlan {
        project: ProjectId,
        factory: FactoryId,
    },
    Persist {
        project: ProjectId,
        path: Option<String>,
    },
    /// 显式保存到「已记忆的路径」：与自动落盘的 [`Self::Persist`] 不同，这里
    /// 没有记忆路径时由 app 层**报错**（而不是静默 no-op），否则 agent 会把
    /// 「什么都没做」当成保存成功。
    SaveProject {
        project: ProjectId,
    },
    LoadProject {
        path: String,
    },
    LoadGameContext {
        executable_path: String,
        mod_path: Option<String>,
    },
    LoadCachedContext,
    /// 切换当前激活的上下文（`None` = 不激活；项目需自带 `context_id`）。
    /// 上下文注册表在 app 层，reducer 只发命令。
    SetActiveContext {
        context: Option<String>,
    },
    /// 重命名已注册的上下文（只改显示名；`id` 是内容哈希，不可变）。
    RenameContext {
        id: String,
        name: String,
    },
    /// 删除已注册的上下文；被项目引用时由 app 层拒绝。
    DeleteContext {
        id: String,
    },
    CloseProject {
        project: ProjectId,
    },
    /// 以下三条命令**已在 reducer 中声明但 app 层未实现**（`execute_command`
    /// 返回明确的「未实现」错误）：更新三连由前端 updater 插件承担，
    /// `ReplaceExternalInputs` / `RequestSuggestions` 的等效能力由只读命令
    /// `implicit_sources` / `suggest` 提供。保留变体是为了让协议不自相矛盾地
    /// 假装支持，同时给 headless 模式留接口。
    CheckForUpdate,
    InstallUpdate,
    RestartAfterUpdate,
    ReplaceExternalInputs {
        project: ProjectId,
        factory: FactoryId,
        location: ExternalLocation,
    },
    RequestSuggestions {
        project: ProjectId,
        factory: FactoryId,
        flow: DualVar,
        amount: f64,
    },
    Cleanup {
        project: ProjectId,
        factory: FactoryId,
        action: CleanupAction,
    },
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nested_mechanic_message_roundtrips_as_tagged_json() {
        let message = AppMessage::Factory {
            project: ProjectId(1),
            factory: FactoryId(2),
            action: FactoryAction::Mechanic {
                mechanic: MechanicId(3),
                action: MechanicAction::Recipe(RecipeMechanicAction::Module(
                    ModuleAction::SetModuleSlot {
                        slot: 1,
                        module: Some(IdWithQuality::new("speed-module-3", "rare")),
                    },
                )),
            },
        };
        let encoded = serde_json::to_value(&message).unwrap();
        assert_eq!(encoded["scope"], "factory");
        assert_eq!(
            encoded["action"]["action"]["mechanic"]["action"]["recipe"]["module"]["set-module-slot"]
                ["slot"],
            1
        );
        let decoded: AppMessage = serde_json::from_value(encoded).unwrap();
        assert_eq!(decoded, message);
    }

    #[test]
    fn old_planner_operations_have_distinct_document_messages() {
        let actions = [
            FactoryAction::Target(TargetAction::SetAmount {
                target: TargetId(1),
                amount: 60.0,
            }),
            FactoryAction::ExternalInput(ExternalInputAction::SetPenalty {
                input: ExternalInputId(2),
                penalty: 1.0,
            }),
            FactoryAction::MechanicList(MechanicListAction::Reorder {
                mechanic: MechanicId(3),
                position: 0,
            }),
            FactoryAction::Solve(SolveAction::AutoPlan),
        ];
        assert_eq!(actions.len(), 4);
    }
}

#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub enum FusionGeneratorMechanicAction {
    SetGenerator { generator: IdWithQuality },
    SetTemperature { temperature: Option<i32> },
}
