use metatorio_core::{Accessible, IdWithQuality, Location};
use metatorio_factorio_catalog::preset::{MechanicAction, ModuleAction, NewMechanic};
use metatorio_json::named_input;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::document::{
    AutoBeaconPlan, BeaconLayoutStrategy, InfiniteTechLevel, RecipeProductivity,
};
use crate::id::{
    ExternalInputId, FactoryId, MechanicId, ProjectId, TargetExpressionId, TargetId, TargetTermId,
};
use metatorio_core::resource::Resource;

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
    /// 所有编辑以项目和工厂编号寻址。资源和生产行可分别指定地点。
    Edit {
        project: ProjectId,
        target: FactoryId,
        action: ScopeAction,
    },
    /// target 必填。null 写项目默认值，指定工厂仅写该工厂的本地值。
    Settings {
        project: ProjectId,
        #[serde(deserialize_with = "Option::deserialize")]
        #[schemars(schema_with = "Option::<FactoryId>::json_schema")]
        #[cfg_attr(feature = "specta", specta(type = Option<FactoryId>))]
        target: Option<FactoryId>,
        action: SettingAction,
    },
    /// 只读分析的显示参数。编辑项目默认值时需明确传 target: null。
    Inspection {
        project: ProjectId,
        #[serde(deserialize_with = "Option::deserialize")]
        #[schemars(schema_with = "Option::<FactoryId>::json_schema")]
        #[cfg_attr(feature = "specta", specta(type = Option<FactoryId>))]
        target: Option<FactoryId>,
        field: String,
        action: InspectionAction,
    },
    /// 只禁用设备检查确认的不兼容行。必须使用检查时的 EditGuard 提交。
    DisableIncompatible {
        project: ProjectId,
        target: FactoryId,
        mechanics: Vec<MechanicId>,
    },
    /// 指定项目时只撤销该项目的一步。显式传 null 才沿工作区时间线移动。
    History {
        #[serde(deserialize_with = "Option::deserialize")]
        #[schemars(schema_with = "Option::<ProjectId>::json_schema")]
        #[cfg_attr(feature = "specta", specta(type = Option<ProjectId>))]
        project: Option<ProjectId>,
        action: HistoryAction,
    },
}

impl AppMessage {
    pub fn edit(project: ProjectId, target: FactoryId, action: ScopeAction) -> Self {
        Self::Edit {
            project,
            target,
            action,
        }
    }

    /// A private draft accepts only edits to its own rows and settings.
    /// Dispatches that need a host, history or a separate guard stay outside.
    pub fn edits_scope(&self, project: ProjectId, scope: FactoryId) -> bool {
        if self.project() != Some(project) {
            return false;
        }
        let selected = match self {
            Self::Edit {
                action: ScopeAction::Solve(_) | ScopeAction::Cleanup(_),
                ..
            }
            | Self::Application(_)
            | Self::History { .. }
            | Self::DisableIncompatible { .. }
            | Self::Project { .. } => return false,
            Self::Edit { target, .. } => Some(*target),
            Self::Settings { target, .. } | Self::Inspection { target, .. } => *target,
        };
        selected == Some(scope)
    }

    /// The existing project addressed by this edit.
    pub fn project(&self) -> Option<ProjectId> {
        match self {
            Self::History { project, .. } => *project,
            Self::Application(action) => match action {
                ApplicationAction::ReorderProject { project, .. } => Some(*project),
                ApplicationAction::NewProject { .. } => None,
            },
            Self::Project { project, .. }
            | Self::Settings { project, .. }
            | Self::Inspection { project, .. }
            | Self::DisableIncompatible { project, .. }
            | Self::Edit { project, .. } => Some(*project),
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

#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ExternalPrice {
    #[serde(deserialize_with = "named_input")]
    #[cfg_attr(feature="specta", specta(type = Resource))]
    pub resource: Resource,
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
    ReorderProject {
        project: ProjectId,
        position: usize,
    },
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
    CloneScope {
        target: FactoryId,
    },
    RemoveScope {
        target: FactoryId,
    },
    ReorderScope {
        target: FactoryId,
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

/// 项目和工厂共用一套字段操作。集合的增量操作以当前可见值为起点。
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
    /// `Runtime::dispatch` 进入 reducer 之前被拦截解析；reducer 层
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
    #[serde(deserialize_with = "crate::budget::requested_budgets")]
    #[cfg_attr(feature = "specta", specta(type = Vec<crate::budget::Budget>))]
    pub budgets: Vec<crate::budget::Budget>,
    /// 草稿开始时的预算。提供时在同一事务内检查，避免覆盖其它客户端的编辑。
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "crate::budget::expected_budgets"
    )]
    #[cfg_attr(feature = "specta", specta(type = Option<Vec<crate::budget::Budget>>))]
    pub expected: Option<Vec<crate::budget::Budget>>,
}

/// 直接寻址工厂内的组件。
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "kebab-case", deny_unknown_fields)]
pub enum ScopeAction {
    Context(FactoryContextAction),
    SetDiscoverSites(bool),
    SetMechanicLocation {
        mechanic: MechanicId,
        /// null restores the factory environment for local work.
        #[serde(deserialize_with = "Option::deserialize")]
        #[schemars(schema_with = "Option::<Location>::json_schema")]
        #[cfg_attr(feature = "specta", specta(type = Option<Location>))]
        location: Option<Location>,
    },
    Target(
        #[serde(deserialize_with = "tables::edit")]
        #[cfg_attr(feature = "specta", specta(type = TargetAction))]
        TargetAction,
    ),
    TargetExpression(
        #[serde(deserialize_with = "tables::edit")]
        #[cfg_attr(feature = "specta", specta(type = TargetExpressionAction))]
        TargetExpressionAction,
    ),
    ExternalInput(
        #[serde(deserialize_with = "tables::edit")]
        #[cfg_attr(feature = "specta", specta(type = ExternalInputAction))]
        ExternalInputAction,
    ),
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
    /// 新建行并在同一事务中应用初始组件。省略地点时跟随工厂环境。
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

impl ScopeAction {
    /// Keep row identity, placement and independent components intact.
    pub fn replace(mechanic: MechanicId, with: NewMechanic) -> Self {
        Self::ReplaceMechanic(MechanicReplacement {
            mechanic,
            with,
            location: None,
        })
    }
    pub fn place(mechanic: NewMechanic, location: Option<Location>) -> Self {
        Self::AddMechanic { location, mechanic }
    }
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

/// 在同一实体上重建生产或运输内容。先按模板初始化组件，
/// 与新建共用配置规则。先选设备，省略时按工作内容应用工厂偏好，再按顺序写入其余字段。
/// 任一字段或最终配置不合法时，整次替换回滚。
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct MechanicReplacement {
    pub mechanic: MechanicId,
    /// Omit to keep the row's own location. Use SetMechanicLocation to clear it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub location: Option<Location>,
    #[serde(deserialize_with = "named_input")]
    #[cfg_attr(feature = "specta", specta(type = NewMechanic))]
    pub with: NewMechanic,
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
    /// 计算依赖原型和可达性，由 `Runtime` 准备并在提交前校验输入代次。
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

/// Numerical work requested by the user or invalidated by an edit.
#[derive(Debug, Clone, PartialEq)]
pub enum RuntimeCommand {
    Recompute {
        project: ProjectId,
        target: FactoryId,
    },
    AutoPlan {
        project: ProjectId,
        target: FactoryId,
    },
    Cleanup {
        project: ProjectId,
        target: FactoryId,
        action: CleanupAction,
    },
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nested_mechanic_message_roundtrips_as_tagged_json() {
        let message = AppMessage::Edit {
            project: ProjectId(1),
            target: FactoryId(2),
            action: ScopeAction::Mechanic {
                mechanic: MechanicId(3),
                action: MechanicAction::Module(ModuleAction::SetModuleSlot {
                    slot: 1,
                    module: Some(IdWithQuality::new("speed-module-3", "rare")),
                }),
            },
        };
        let encoded = serde_json::to_string(&message).unwrap();
        assert_eq!(
            serde_json::from_str::<AppMessage>(&encoded).unwrap(),
            message
        );
    }

    #[test]
    fn a_factory_can_mix_ambient_and_explicit_coordinates() {
        use metatorio_core::DualVar;
        for resource in [
            Resource::from(DualVar::heat()),
            Resource::new(Location::space().named("port"), DualVar::heat()),
        ] {
            let edit = AppMessage::edit(
                ProjectId(1),
                FactoryId(2),
                ScopeAction::Target(TargetAction::add(resource, 1.0)),
            );
            let wire = serde_json::to_string(&edit).unwrap();
            let decoded = serde_json::from_str::<AppMessage>(&wire).unwrap();
            assert_eq!(decoded, edit);
            crate::validate::offline(&decoded).unwrap();
        }
    }
}

impl AppMessage {
    /// 该消息是否可能改变项目的可达性（里程碑/无视可达性/绑定上下文/换仓库）。
    /// 若是则需失效 `accessibilities` 缓存；否则保留（可达性计算耗时，不每次重算）。
    pub fn affects_accessibility(&self) -> bool {
        match self {
            AppMessage::Settings { action, .. } => {
                crate::SettingKey::for_edit(action).is_ok_and(|key| key.impact().accessibility())
            }
            AppMessage::Edit {
                action: crate::ScopeAction::InheritSettings { fields },
                ..
            } => fields.iter().any(|key| key.impact().accessibility()),
            AppMessage::History { .. }
            | AppMessage::Project {
                action: ProjectAction::SetContext { .. },
                ..
            } => true,
            _ => false,
        }
    }
}
