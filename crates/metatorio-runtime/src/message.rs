use metatorio_core::{
    Accessible, BeaconConfig, DualVar, Fuel, IdWithQuality, LocatedDualVar, Location, ModuleConfig,
    Temperature,
};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::analysis::AnalysisScope;
use crate::document::{
    AutoBeaconPlan, BeaconLayoutStrategy, InfiniteTechLevel, RecipeProductivity,
};
use crate::id::{
    ExternalInputId, FactoryId, MechanicId, ProjectId, TargetExpressionId, TargetId, TargetTermId,
    UniverseId,
};

mod tables;
pub use tables::{
    ExpressionTerm, ExternalInputAction, NewTarget, TargetAction, TargetExpressionAction,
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
    /// 在两类工厂上语义一致的操作只带一个有类型的地址。
    Edit {
        project: ProjectId,
        target: AnalysisScope,
        action: ScopeAction,
    },
    /// 只有普通工厂能接受不带地点的流与本地环境编辑。
    Factory {
        project: ProjectId,
        factory: FactoryId,
        action: FactoryAction,
    },
    /// target 必填。null 写项目默认值，指定工厂仅写该工厂的本地值。
    Settings {
        project: ProjectId,
        #[serde(deserialize_with = "Option::deserialize")]
        #[schemars(schema_with = "Option::<crate::analysis::AnalysisScope>::json_schema")]
        #[cfg_attr(feature = "specta", specta(type = Option<crate::analysis::AnalysisScope>))]
        target: Option<crate::analysis::AnalysisScope>,
        action: SettingAction,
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
    pub fn edit(project: ProjectId, target: impl Into<AnalysisScope>, action: ScopeAction) -> Self {
        Self::Edit {
            project,
            target: target.into(),
            action,
        }
    }

    /// A private draft accepts only edits to its own rows and settings.
    /// Dispatches that need a host, history or a separate guard stay outside.
    pub(crate) fn edits_scope(&self, project: ProjectId, scope: AnalysisScope) -> bool {
        if self.project() != Some(project) {
            return false;
        }
        let selected = match self {
            Self::Edit {
                action: ScopeAction::Solve(_) | ScopeAction::Cleanup(_),
                ..
            }
            | Self::Application(_)
            | Self::History(_)
            | Self::DisableIncompatible { .. }
            | Self::Project { .. } => return false,
            Self::Edit { target, .. } => Some(*target),
            Self::Settings { target, .. } | Self::Inspection { target, .. } => *target,
            Self::Factory { factory, .. } => Some((*factory).into()),
            Self::Universe { universe, .. } => Some((*universe).into()),
        };
        selected == Some(scope)
    }

    /// The existing project addressed by this message. A save, close or
    /// reorder has an owner even though it need not load its game data.
    pub fn project(&self) -> Option<ProjectId> {
        match self {
            Self::History(_) => None,
            Self::Application(action) => match action {
                ApplicationAction::SaveProject { project }
                | ApplicationAction::SaveProjectAs { project, .. }
                | ApplicationAction::CloseProject { project, .. }
                | ApplicationAction::DeleteProject { project, .. }
                | ApplicationAction::ReorderProject { project, .. } => Some(*project),
                ApplicationAction::NewProject { .. }
                | ApplicationAction::OpenProject { .. }
                | ApplicationAction::LoadGameContext { .. }
                | ApplicationAction::LoadCachedContext
                | ApplicationAction::SetActiveContext { .. }
                | ApplicationAction::RenameContext { .. }
                | ApplicationAction::DeleteContext { .. } => None,
            },
            Self::Project { project, .. }
            | Self::Settings { project, .. }
            | Self::Inspection { project, .. }
            | Self::DisableIncompatible { project, .. }
            | Self::Edit { project, .. }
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

// These records come from the save format. Preserve supported defaults
// (e.g. omitted row IDs and older cost tables), but do not turn a misspelled
// price, bound or tower configuration into its default during an edit.
// Forward the original map so that duplicates still reach the typed decoder.
fn named_input<'de, T: Deserialize<'de>, D: serde::Deserializer<'de>>(d: D) -> Result<T, D::Error> {
    use serde::de::{MapAccess, Visitor, value::MapAccessDeserializer};

    struct Record<T>(std::marker::PhantomData<T>);
    impl<'de, T: Deserialize<'de>> Visitor<'de> for Record<T> {
        type Value = T;

        fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            f.write_str("含具名字段的编辑对象")
        }

        fn visit_map<M: MapAccess<'de>>(self, map: M) -> Result<T, M::Error> {
            metatorio_json::reject_unknown(MapAccessDeserializer::new(map))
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

/// 项目身份、结构与原型上下文。字段值使用 [SettingAction]。
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "kebab-case", deny_unknown_fields)]
pub enum ProjectAction {
    SetName {
        name: String,
    },
    AddFactory {
        name: String,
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
    /// 把项目绑定到某个游戏上下文（缓存 id）；`None` 表示用当前激活上下文。
    SetContext {
        #[serde(deserialize_with = "Option::deserialize")]
        #[schemars(schema_with = "Option::<String>::json_schema")]
        #[cfg_attr(feature = "specta", specta(type = Option<String>))]
        context: Option<String>,
    },
}

/// 项目和两类工厂共用一套字段操作。集合的增量操作以当前可见值为起点。
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "kebab-case", deny_unknown_fields)]
pub enum SettingAction {
    SetValue(
        #[serde(deserialize_with = "crate::settings::wire::deserialize_edit")]
        #[schemars(schema_with = "crate::settings::wire::edit_schema")]
        #[cfg_attr(feature = "specta", specta(type = crate::settings::wire::Values<true>))]
        crate::SettingValue,
    ),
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
    Planning(PlanningAction),
}

/// 同时提交预算与可选的草稿基线。前沿方案由运行时保管，只接受折点编号。
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct BudgetEdit {
    #[serde(deserialize_with = "crate::analysis::metrics::requested_budgets")]
    #[cfg_attr(feature = "specta", specta(type = Vec<crate::analysis::Budget>))]
    pub budgets: Vec<crate::analysis::Budget>,
    /// 草稿开始时的预算。提供时在同一事务内检查，避免覆盖其它客户端的编辑。
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "crate::analysis::metrics::expected_budgets"
    )]
    #[cfg_attr(feature = "specta", specta(type = Option<Vec<crate::analysis::Budget>>))]
    pub expected: Option<Vec<crate::analysis::Budget>>,
}

/// 直接寻址同一作用域内的组件。位置专属的动作由各自入口处理。
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "kebab-case", deny_unknown_fields)]
pub enum ScopeAction {
    /// 一次性复制仍在继承的可见值。已有本地值保持不变。
    LocalizeSettings {
        fields: Vec<crate::SettingKey>,
    },
    /// 放弃本地值（包括显式 null 和空列表），重新跟随项目。
    InheritSettings {
        fields: Vec<crate::SettingKey>,
    },
    SetBudgets(
        #[serde(deserialize_with = "named_input")]
        #[cfg_attr(feature = "specta", specta(type = BudgetEdit))]
        BudgetEdit,
    ),
    SetName {
        name: String,
    },
    SetStrictSource {
        strict: bool,
    },
    SetStrictSink {
        strict: bool,
    },
    /// 新建行并在同一事务中应用初始组件。宇宙工厂必须指定地点。
    AddMechanic {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        location: Option<Location>,
        #[serde(deserialize_with = "named_input")]
        #[cfg_attr(feature = "specta", specta(type = NewMechanic))]
        mechanic: NewMechanic,
    },
    MechanicList(MechanicListAction),
    ReplaceMechanic(
        #[serde(deserialize_with = "named_input")]
        #[cfg_attr(feature = "specta", specta(type = MechanicReplacement))]
        MechanicReplacement,
    ),
    Mechanic {
        mechanic: MechanicId,
        #[serde(deserialize_with = "named_input")]
        #[cfg_attr(feature = "specta", specta(type = MechanicAction))]
        action: MechanicAction,
    },
    Cleanup(CleanupAction),
    Solve(SolveAction),
}

/// 外供、目标和表达式的读写共享同一套动作。F 由入口确定，
/// 普通流与带地点流在解码和类型检查时就已区分。
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(
    rename_all = "kebab-case",
    deny_unknown_fields,
    bound(deserialize = "F: Deserialize<'de>")
)]
pub enum TableAction<F = DualVar> {
    Target(
        #[serde(deserialize_with = "tables::edit")]
        #[cfg_attr(feature = "specta", specta(type = TargetAction<F>))]
        TargetAction<F>,
    ),
    TargetExpression(
        #[serde(deserialize_with = "tables::edit")]
        #[cfg_attr(feature = "specta", specta(type = TargetExpressionAction<F>))]
        TargetExpressionAction<F>,
    ),
    ExternalInput(
        #[serde(deserialize_with = "tables::edit")]
        #[cfg_attr(feature = "specta", specta(type = ExternalInputAction<F>))]
        ExternalInputAction<F>,
    ),
}

/// 新增与首次配置共享一次事务。地点由所属工厂的类型决定。
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "kebab-case", deny_unknown_fields)]
pub struct NewMechanic {
    pub kind: crate::ActivityKind,
    /// Empty for an independent draft. Cargo requires one graded item and
    /// a provider mode requires one complete process selection. Otherwise,
    /// selecting work can infer a device from the factory preference.
    #[serde(default)]
    pub fields: Vec<MechanicAction>,
}

impl NewMechanic {
    pub fn new(kind: impl Into<crate::ActivityKind>) -> Self {
        Self {
            kind: kind.into(),
            fields: Vec::new(),
        }
    }

    pub fn with(mut self, field: MechanicAction) -> Self {
        self.fields.push(field);
        self
    }

    /// Reconfigure one existing row in place, keeping its location, state
    /// and independent components. No new ID is allocated.
    pub fn replace(self, mechanic: MechanicId) -> ScopeAction {
        ScopeAction::ReplaceMechanic(MechanicReplacement {
            mechanic,
            with: self,
        })
    }

    pub fn at(self, location: Option<Location>) -> ScopeAction {
        ScopeAction::AddMechanic {
            location,
            mechanic: self,
        }
    }
}

#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "kebab-case", deny_unknown_fields)]
pub enum FactoryAction {
    Context(FactoryContextAction),
    Table(TableAction<DualVar>),
}

#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "kebab-case", deny_unknown_fields)]
pub enum UniverseAction {
    Table(TableAction<LocatedDualVar>),
    SetMechanicLocation {
        mechanic: MechanicId,
        location: Location,
    },
}

#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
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
}

#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "kebab-case", deny_unknown_fields)]
pub enum MechanicListAction {
    /// One exact permutation, used when dragging a merged group.
    SetOrder {
        mechanics: Vec<MechanicId>,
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

impl MechanicListAction {
    pub(crate) fn row(&self) -> Option<MechanicId> {
        match self {
            Self::Remove { mechanic }
            | Self::Clone { mechanic }
            | Self::SetEnabled { mechanic, .. } => Some(*mechanic),
            Self::Reorder { .. } | Self::SetOrder { .. } => None,
        }
    }
}

/// 温度（℃）。传 null 恢复该字段的默认行为，不得省略要编辑的字段。
/// 流体温度保留有限小数，−0 ℃ 与 0 ℃ 对应同一档。
/// - Input 选择输入流体或等离子体温度，默认按原型决定。
/// - Output 选择连续加热的输出流体温度，默认使用最高温度。
/// - Fuel 锁定供能流体的温度。清空后化学燃烧接受整个入口温区，显热按原型默认温度计算。
/// - Heat 限制热源的可用温度，默认按额定负荷运行。
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub enum TemperatureEdit {
    Input(Option<Temperature>),
    Output(Option<Temperature>),
    Fuel(Option<Temperature>),
    Heat(Option<f64>),
}

/// 在同一实体上重建生产或运输内容。先按模板初始化组件，
/// 与新建共用配置规则。先选设备，省略时按工作内容应用工厂偏好，再按顺序写入其余字段。
/// 任一字段或最终配置不合法时，整次替换回滚。
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct MechanicReplacement {
    pub mechanic: MechanicId,
    #[serde(deserialize_with = "named_input")]
    #[cfg_attr(feature = "specta", specta(type = NewMechanic))]
    pub with: NewMechanic,
}

// Fuel is internally tagged. Serde buffers those variants, hiding ignored
// fields from the surrounding map visitor. Keep the stricter decoder local
// to edit requests so that historical files keep their original defaults.
fn requested_fuel<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Option<Fuel>, D::Error> {
    #[derive(Deserialize)]
    #[serde(
        remote = "Fuel",
        tag = "kind",
        rename_all = "kebab-case",
        deny_unknown_fields
    )]
    enum Choice {
        Item {
            #[serde(deserialize_with = "named_input")]
            item: IdWithQuality,
        },
        Fluid {
            fluid: String,
            temperature: Option<Temperature>,
        },
    }
    #[derive(Deserialize)]
    #[serde(transparent)]
    struct Requested(#[serde(with = "Choice")] Fuel);
    Ok(Option::<Requested>::deserialize(d)?.map(|value| value.0))
}

// The only two encodings for individual prototype references are a
// graded id and a name. A provider selection owns a whole tuple, including
// its device. None of these edits accepts a client-supplied role type.
macro_rules! selection_edits {
    (
        graded { $( $gfield:ident: $graded:ident, )+ }
        named { $( $nfield:ident: $named:ident, )+ }
        $($other:tt)*
    ) => {
        #[cfg_attr(feature = "specta", derive(specta::Type))]
        #[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
        #[serde(tag = "role", content = "value", rename_all = "snake_case", deny_unknown_fields)]
        pub enum SelectionEdit {
            $(
                $graded(
                    #[serde(deserialize_with = "named_input")]
                    #[cfg_attr(feature = "specta", specta(type = IdWithQuality))]
                    IdWithQuality,
                ),
            )+
            $( $named(String), )+
            /// 同时选择目录中的生产方式及其设备。流量与功率由本次安装的扩展冻结。
            Process(
                #[serde(deserialize_with = "named_input")]
                #[cfg_attr(feature = "specta", specta(type = metatorio_core::ProcessKey))]
                metatorio_core::ProcessKey,
            ),
        }

        /// Component address shared by the form, eligibility query and edit.
        #[cfg_attr(feature = "specta", derive(specta::Type))]
        #[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
        #[serde(rename_all = "snake_case")]
        pub enum PrototypeRole {
            $( $graded, )+
            $( $named, )+
            Process,
        }

        impl SelectionEdit {
            pub fn role(&self) -> PrototypeRole {
                match self {
                    $( Self::$graded(_) => PrototypeRole::$graded, )+
                    $( Self::$named(_) => PrototypeRole::$named, )+
                    Self::Process(_) => PrototypeRole::Process,
                }
            }
        }
    };
}

metatorio_core::production_roles!(selection_edits);

/// 修改行上已有的字段。由当前 World 校验字段是否存在及原型限制。
/// 普通生产、带地点的生产和轨道货运共用这组操作。
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "kebab-case", deny_unknown_fields)]
pub enum MechanicAction {
    /// 恢复从设备继承。仅当相应选择器提供有效的默认原型时可用。
    Inherit(PrototypeRole),
    SetTemperature(TemperatureEdit),
    Select(
        #[serde(deserialize_with = "named_input")]
        #[cfg_attr(feature = "specta", specta(type = SelectionEdit))]
        SelectionEdit,
    ),
    SetFuel(
        #[serde(deserialize_with = "requested_fuel")]
        #[cfg_attr(feature = "specta", specta(type = Option<Fuel>))]
        Option<Fuel>,
    ),
    Module(ModuleAction),
    SetNeighbours(Option<u8>),
    SetLaunch(metatorio_core::LaunchChoice),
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
    ClearModules,
    /// 添加一组插件塔。每组分别记录数量、共享比例和装填，仍受设备及频道约束。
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

/// 自动规划使用的机型、插件和插件塔候选集合。
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "kebab-case", deny_unknown_fields)]
pub enum PlanningAction {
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
    /// 用当前作用域可达的各类别最高 tier 插件替换枚举列表。同 tier 按名称取最小者。
    /// 品质由调用方显式提供，解锁品质并不保证能量产该品质的插件。
    /// 计算依赖原型和可达性，由 [crate::Runtime] 准备并在提交前校验输入代次。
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
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub enum CleanupAction {
    /// 移除用量**恰为 0** 的机制（后端只给精确顶点解，未用到的就是精确 0）。
    RemoveUnused,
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
    Recompute {
        project: ProjectId,
        target: AnalysisScope,
    },
    AutoPlan {
        project: ProjectId,
        target: AnalysisScope,
    },
    Cleanup {
        project: ProjectId,
        target: AnalysisScope,
        action: CleanupAction,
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
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nested_mechanic_message_roundtrips_as_tagged_json() {
        let message = AppMessage::Edit {
            project: ProjectId(1),
            target: AnalysisScope::Factory(FactoryId(2)),
            action: ScopeAction::Mechanic {
                mechanic: MechanicId(3),
                action: MechanicAction::Module(ModuleAction::SetModuleSlot {
                    slot: 1,
                    module: Some(IdWithQuality::new("speed-module-3", "rare")),
                }),
            },
        };
        let encoded = serde_json::to_value(&message).unwrap();
        assert_eq!(encoded["scope"], "edit");
        assert_eq!(encoded["action"]["target"]["factory"], 2);
        assert_eq!(
            encoded["action"]["action"]["mechanic"]["action"]["module"]["set-module-slot"]["slot"],
            1
        );
        let decoded: AppMessage = serde_json::from_value(encoded).unwrap();
        assert_eq!(decoded, message);
    }

    #[test]
    fn messages_pair_actions_with_their_exact_destination() {
        use serde_json::json;
        let scope = |ty: &str, id: &str, action: serde_json::Value| {
            json!({
                "scope":ty,"action":{"project":1,(id):2,"action":action}
            })
        };
        let local = |a| scope("factory", "factory", a);
        let located = |a| scope("universe", "universe", a);
        let draft = json!({"kind":"recipe", "fields":[]});
        let edit = |target: serde_json::Value, action: serde_json::Value| json!({"scope":"edit","action":{"project":1,"target":target,"action":action}});
        let add = json!({"add-mechanic": {"mechanic":draft}});
        let orbit = json!({"add-mechanic":{"location":{"kind":"space"},"mechanic": draft}});
        // Requests may omit the preset. Published drafts always enumerate
        // their component edits, including the empty list.
        let short: AppMessage = serde_json::from_value(edit(
            json!({"factory":2}),
            json!({
                "add-mechanic":{"mechanic":{"kind":"recipe"}}
            }),
        ))
        .unwrap();
        assert_eq!(
            serde_json::to_value(short).unwrap(),
            edit(json!({"factory":2}), add.clone())
        );
        let set = |flow| json!({"table":{"target":{"set-flow":{"target":3,"flow":flow}}}});
        let item = serde_json::to_value(DualVar::Heat).unwrap();
        let at = serde_json::to_value(LocatedDualVar::new(Location::Space, DualVar::Heat)).unwrap();
        for value in [
            edit(json!({"factory":2}), add.clone()),
            edit(json!({"universe":2}), orbit.clone()),
            local(set(item.clone())),
            located(set(at.clone())),
        ] {
            let message: AppMessage = serde_json::from_value(value.clone()).unwrap();
            assert_eq!(serde_json::to_value(message).unwrap(), value);
        }
        for value in [
            local(orbit),
            located(add),
            located(set(item)),
            local(set(at)),
            local(json!({"add-mechanic":{"kind":"recipe","location":{"kind":"space"}}})),
            local(json!({"set-name":{"name":"old"}})),
            located(json!({"set-name":{"name":"old"}})),
            local(json!({"mechanic-list":{"add":{"kind":"recipe"}}})),
            local(json!({"target":{"set-amount":{"target":3,"amount":60}}})),
            json!({"scope":"project","action":{"project":1,"action":{"rename-universe":{"universe":2,"name":"old"}}}}),
        ] {
            assert!(
                serde_json::from_value::<AppMessage>(value.clone()).is_err(),
                "{value}"
            );
        }
    }
}
