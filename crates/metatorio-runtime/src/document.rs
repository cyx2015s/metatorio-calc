use crate::settings::{SettingField as _, fields};
use metatorio_core::{
    Accessible, DualVar, IdWithQuality, LocalActivity, LocatedDualVar, LocatedMechanic,
    ModuleConfig,
};
use metatorio_solver::LpSolver;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

pub(crate) mod annotations;
pub use annotations::{AnnotationRow, RowAnnotationKind, SavedRowAnnotation};
mod rows;
pub(crate) use rows::FrozenRows;
pub use rows::MechanicRows;

use crate::id::{
    ExternalInputId, FactoryId, MechanicId, ProjectId, TargetExpressionId, TargetId, TargetTermId,
    UniverseId,
};

/// Unversioned JSON from the first typed project format.
pub(crate) const BASE_SCHEMA_VERSION: u32 = 2;
fn unversioned() -> u32 {
    BASE_SCHEMA_VERSION
}
pub const SCOPED_SETTINGS_SCHEMA_VERSION: u32 = 3;
pub const INSPECTION_SETTINGS_SCHEMA_VERSION: u32 = 4;
pub const ROW_ANNOTATIONS_SCHEMA_VERSION: u32 = 5;
/// Earlier readers could admit free imports via a zero coefficient.
pub const ZERO_TERM_SCHEMA_VERSION: u32 = 6;
/// Local launch rows now keep an automatic mode or name one silo.
/// Older readers would silently reinterpret them as a slot launch.
pub const LAUNCH_SCHEMA_VERSION: u32 = 7;
// V8 made an explicit null machine limit override a project limit.
/// V9 charges gross item traffic across all local activities. The same
/// positive rate in an earlier file could select a different optimum.
pub const GROSS_ITEM_FLOW_SCHEMA_VERSION: u32 = 9;
pub const CURRENT_SCHEMA_VERSION: u32 = GROSS_ITEM_FLOW_SCHEMA_VERSION;

/// The project structure is shared by two boundaries. Saved files put
/// tagged records in each table. Live IPC uses the same sparse component
/// row in both tables. Neither conversion has to build the other first.
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Workspace<F, U> {
    #[serde(default = "unversioned")]
    pub schema_version: u32,
    pub projects: Vec<ProjectContent<F, U>>,
}

pub type AppDocument = Workspace<MechanicEntry, UniverseMechanicEntry>;

impl<F, U> Default for Workspace<F, U> {
    fn default() -> Self {
        Self {
            schema_version: CURRENT_SCHEMA_VERSION,
            projects: Vec::new(),
        }
    }
}

impl AppDocument {
    pub(crate) fn from_projects(projects: Vec<ProjectDocument>) -> Self {
        Self {
            projects,
            ..Self::default()
        }
    }

    pub(crate) fn check_version(&self) -> Result<(), crate::RuntimeError> {
        let version = self.schema_version;
        if version > CURRENT_SCHEMA_VERSION {
            return Err(crate::RuntimeError::DataLoad(format!(
                "工程格式版本 {version} 高于当前支持的版本 {CURRENT_SCHEMA_VERSION}，请更新软件"
            )));
        }
        Ok(())
    }

    /// The original factory field is read-only. Reject mixed ownership
    /// before any path can migrate or drop it, including decoded SDK input.
    pub(crate) fn check_legacy_quality(&self) -> Result<bool, crate::RuntimeError> {
        let legacy = self
            .projects
            .iter()
            .flat_map(|p| &p.factories)
            .any(|f| !f.settings.legacy_major_quality.is_empty());
        if legacy
            && (self.schema_version >= SCOPED_SETTINGS_SCHEMA_VERSION
                || self.required_field_version() >= SCOPED_SETTINGS_SCHEMA_VERSION)
        {
            return Err(crate::RuntimeError::DataLoad(
                "新版工程不能混用旧工厂字段 settings.major_quality，请改用 overrides".into(),
            ));
        }
        Ok(legacy)
    }

    /// Validate only the fields on input. A pre-v6 zero weight is valid
    /// legacy data and must reach migration with its terms intact.
    pub(crate) fn required_field_version(&self) -> u32 {
        // The file reader validates the versioned launch key before
        // normalizing it away. A typed automatic choice can come from v2.
        if self.projects.iter().any(|p| !p.row_annotations.is_empty()) {
            return ROW_ANNOTATIONS_SCHEMA_VERSION;
        }
        if self.projects.iter().any(|p| {
            !p.inspection_settings.is_empty()
                || p.factories
                    .iter()
                    .any(|f| !f.inspection_settings.is_empty())
                || p.universes
                    .iter()
                    .any(|u| !u.inspection_settings.is_empty())
        }) {
            return INSPECTION_SETTINGS_SCHEMA_VERSION;
        }
        if self
            .projects
            .iter()
            .any(ProjectDocument::has_local_settings)
        {
            SCOPED_SETTINGS_SCHEMA_VERSION
        } else {
            BASE_SCHEMA_VERSION
        }
    }

    /// Keep the historical first factory as the shared default, but
    /// preserve distinct factory choices as sparse overrides.
    pub fn migrate_legacy_major_quality(&mut self) {
        for project in &mut self.projects {
            project.migrate_major_quality();
        }
        if self.schema_version < SCOPED_SETTINGS_SCHEMA_VERSION
            && self
                .projects
                .iter()
                .any(ProjectDocument::has_local_settings)
        {
            self.schema_version = SCOPED_SETTINGS_SCHEMA_VERSION;
        }
    }
}

impl ProjectDocument {
    pub(crate) fn migrate_major_quality(&mut self) {
        if let Some(first) = self.factories.first()
            && !first.settings.legacy_major_quality.is_empty()
            && self.settings.major_quality == default_major_quality()
        {
            self.settings
                .major_quality
                .clone_from(&first.settings.legacy_major_quality);
        }
        for f in &mut self.factories {
            let quality = std::mem::take(&mut f.settings.legacy_major_quality);
            if !quality.is_empty()
                && quality != self.settings.major_quality
                && !f.overrides.contains(fields::MajorQuality::KEY)
            {
                f.overrides.set(crate::SettingValue::new::<
                    crate::settings::fields::MajorQuality,
                >(quality));
            }
        }
    }
}

#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ProjectContent<F, U> {
    pub id: ProjectId,
    pub name: String,
    pub settings: ProjectSettings,
    pub planning: PlanningPreferences,
    /// 该项目使用的游戏上下文（缓存 id）。`None` = 使用应用当前激活的上下文。
    pub context_id: Option<String>,
    pub factories: Vec<FactoryContent<F>>,
    /// 宇宙工厂与普通工厂并列。每座工厂逐项继承项目默认值。
    pub universes: Vec<UniverseContent<U>>,
    /// Display-only extensions. Addresses are local to this file's project.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub row_annotations: Vec<SavedRowAnnotation>,
    #[serde(
        default,
        skip_serializing_if = "crate::settings::InspectionSettings::is_empty"
    )]
    pub inspection_settings: crate::settings::InspectionSettings,
}

pub type ProjectDocument = ProjectContent<MechanicEntry, UniverseMechanicEntry>;

impl<F, U> Default for ProjectContent<F, U> {
    fn default() -> Self {
        Self {
            id: ProjectId::default(),
            name: "Unnamed project".to_string(),
            row_annotations: Vec::new(),
            settings: ProjectSettings::default(),
            planning: PlanningPreferences::default(),
            inspection_settings: Default::default(),
            context_id: None,
            factories: Vec::new(),
            universes: Vec::new(),
        }
    }
}

#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ProjectSettings {
    /// 按建筑原型名覆盖邻居数估算，核反应堆与聚变反应堆共用；缺省为 3。
    pub reactor_neighbours: std::collections::BTreeMap<String, u8>,
    /// 轨道运输与本地物品流量的估算成本，独立于物理流量系数。
    pub orbital_transport_costs: OrbitalTransportCosts,
    pub time_scale: TimeScale,
    /// 里程碑（可达性节点级，默认是各科技瓶物品；`unlocked` 是**强制覆盖**——
    /// `unlocked=false` 强制不可达并阻断依赖它的对象，`unlocked=true` 强制可达，
    /// 自动解析（依赖传播）不能覆盖此状态）。
    pub milestones: Vec<Milestone>,
    /// 用户**手动固定**的配方产能（2.a）：指定某配方的产能为指定值，
    /// **替换**该配方的自动推算值。
    pub recipe_productivity: Vec<RecipeProductivity>,
    /// 用户对**无限科技**的研究次数覆盖（2.b）：据此推断该科技的产能贡献，
    /// 替换默认（按可达性推断的等级 1）。
    pub infinite_levels: Vec<InfiniteTechLevel>,
    /// 忽略产能加成（2.c）：丢弃按可达性自动推算的配方/采矿产能，
    /// 但保留用户设定值（recipe_productivity / infinite_levels / mining_productivity）。
    pub ignore_productivity: bool,
    /// 用户**手动固定**的采矿产出加成：作为替换值（设置后替换自动推算值）。
    pub mining_productivity: f64,
    pub all_accessible: bool,
    pub quality_limit: Option<String>,
    /// 项目默认主品质，可在工厂或宇宙工厂单独指定。
    #[serde(default = "default_major_quality")]
    pub major_quality: String,
    #[serde(default, deserialize_with = "stored_solver")]
    #[cfg_attr(feature = "specta", specta(type = LpSolver))]
    pub solver: LpSolver,
}

// Retired backends are a file migration, never aliases in commands or requests.
fn stored_solver<'de, D: serde::Deserializer<'de>>(d: D) -> Result<LpSolver, D::Error> {
    let id = String::deserialize(d)?;
    match id.as_str() {
        "rust-certified" | "rust-based" => Ok(LpSolver::default()),
        _ => id.parse().map_err(serde::de::Error::custom),
    }
}

fn default_major_quality() -> String {
    "normal".to_string()
}

impl Default for ProjectSettings {
    fn default() -> Self {
        Self {
            reactor_neighbours: Default::default(),
            orbital_transport_costs: OrbitalTransportCosts::default(),
            time_scale: TimeScale::Seconds,
            milestones: Vec::new(),
            recipe_productivity: Vec::new(),
            infinite_levels: Vec::new(),
            ignore_productivity: false,
            mining_productivity: 0.0,
            all_accessible: false,
            quality_limit: None,
            major_quality: default_major_quality(),
            solver: LpSolver::default(),
        }
    }
}

/// 轨道运输与本地物品流量的成本系数。原型数据中重量单位为克。
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(default)]
pub struct OrbitalTransportCosts {
    pub rocket_export_per_kg: f64,
    pub orbital_drop_per_stack: f64,
    /// 额外空投惩罚 = 该系数 / 有效变质时间（tick）。
    pub orbital_drop_spoil_penalty: f64,
    /// 本地物品流量费率，乘以所有本地活动的物品输入与输出之和（件/秒）。
    /// 返还物进出各计一次。跨地点运输、外供和目标不计入此项。默认 0，不限制单机速度。
    pub item_flow_penalty_per_sec: f64,
}

impl Default for OrbitalTransportCosts {
    fn default() -> Self {
        Self {
            rocket_export_per_kg: f64::from(64_u32.pow(3)),
            orbital_drop_per_stack: 64.0,
            orbital_drop_spoil_penalty: f64::from(64_u32.pow(3)),
            item_flow_penalty_per_sec: 0.0,
        }
    }
}

impl OrbitalTransportCosts {
    pub fn validate(&self) -> Result<(), String> {
        if [
            self.rocket_export_per_kg,
            self.orbital_drop_per_stack,
            self.orbital_drop_spoil_penalty,
            self.item_flow_penalty_per_sec,
        ]
        .into_iter()
        .all(|cost| cost.is_finite() && cost >= 0.0)
        {
            Ok(())
        } else {
            Err("成本系数必须是有限的非负数".into())
        }
    }
}

#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum TimeScale {
    #[default]
    Seconds,
    Minutes,
    Hours,
}

#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Milestone {
    /// 里程碑节点（默认是科技瓶物品；也支持科技/配方等可达性对象）。
    pub node: Accessible,
    /// true = 已解锁；false = 未解锁（剪枝自身并阻断依赖它的对象）。
    pub unlocked: bool,
}

impl Default for Milestone {
    fn default() -> Self {
        Self {
            node: Accessible::Item(String::new()),
            unlocked: true,
        }
    }
}

#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Default, Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(default)]
pub struct RecipeProductivity {
    pub recipe: String,
    pub productivity: f64,
}

/// 无限科技的研究次数覆盖（2.b）。
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Default, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(default)]
pub struct InfiniteTechLevel {
    pub tech: String,
    pub level: u32,
}

#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct FactoryContent<R> {
    pub id: FactoryId,
    pub name: String,
    pub settings: FactorySettings,
    pub targets: Vec<FlowTarget>,
    pub target_expressions: Vec<TargetExpression>,
    #[serde(deserialize_with = "saved_prices")]
    #[cfg_attr(feature = "specta", specta(type = Vec<ExternalInput>))]
    pub external_inputs: Vec<ExternalInput>,
    #[cfg_attr(feature = "specta", specta(type = Vec<R>))]
    pub mechanics: MechanicRows<R>,
    pub strict_source: bool,
    pub strict_sink: bool,
    /// 用户预算和已确认的前沿边界。空列表沿用旧工程的默认模型。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub budgets: Vec<crate::analysis::Budget>,
    /// Only fields explicitly owned by this factory are saved here.
    #[serde(default, skip_serializing_if = "crate::LocalSettings::is_empty")]
    pub overrides: crate::LocalSettings,
    #[serde(
        default,
        skip_serializing_if = "crate::settings::InspectionSettings::is_empty"
    )]
    pub inspection_settings: crate::settings::InspectionSettings,
}

pub type FactoryDocument = FactoryContent<MechanicEntry>;

impl<R> Default for FactoryContent<R> {
    fn default() -> Self {
        Self {
            id: FactoryId::default(),
            overrides: Default::default(),
            inspection_settings: Default::default(),
            name: "Unnamed factory".to_string(),
            settings: FactorySettings::default(),
            targets: Vec::new(),
            target_expressions: Vec::new(),
            external_inputs: Vec::new(),
            mechanics: MechanicRows::default(),
            strict_source: false,
            strict_sink: false,
            budgets: Vec::new(),
        }
    }
}

/// Location and transport are part of a universe mechanism, never a
/// second implementation of row metadata.
pub type UniverseMechanicEntry = MechanicEntry<LocatedMechanic>;

impl Default for UniverseMechanicEntry {
    fn default() -> Self {
        Self {
            id: MechanicId::default(),
            enabled: true,
            mechanic: LocatedMechanic::default(),
        }
    }
}

// Only project records may omit part of a location. A newly issued
// universe edit must supply both the site and its resource explicitly.
#[derive(Deserialize)]
#[serde(remote = "LocatedDualVar")]
struct SavedCoordinate {
    #[serde(default = "saved_location")]
    location: metatorio_core::Location,
    #[serde(default)]
    flow: DualVar,
}

fn saved_location() -> metatorio_core::Location {
    LocatedDualVar::default().location
}

// Scope the fallback to the universe's file fields. The transparent wrapper
// keeps serde_ignored on the original field paths, including inside terms.
#[derive(Default, Deserialize)]
#[serde(transparent)]
struct SavedFlow(#[serde(deserialize_with = "SavedCoordinate::deserialize")] LocatedDualVar);

fn saved_targets<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Vec<LocatedTarget>, D::Error> {
    Ok(Vec::<FlowTarget<SavedFlow>>::deserialize(d)?
        .into_iter()
        .map(|row| FlowTarget {
            id: row.id,
            flow: row.flow.0,
            amount: row.amount,
        })
        .collect())
}

fn saved_expressions<'de, D: serde::Deserializer<'de>>(
    d: D,
) -> Result<Vec<LocatedTargetExpression>, D::Error> {
    Ok(Vec::<TargetExpression<SavedFlow>>::deserialize(d)?
        .into_iter()
        .map(|row| TargetExpression {
            id: row.id,
            constant: row.constant,
            terms: row
                .terms
                .into_iter()
                .map(|term| TargetTerm {
                    id: term.id,
                    flow: term.flow.0,
                    coefficient: term.coefficient,
                })
                .collect(),
        })
        .collect())
}

/// 宇宙工厂目标：在流身份中保留所属空间位置。
pub type LocatedTarget = FlowTarget<LocatedDualVar>;
/// 目标表达式中的每一项可各自指向不同空间位置。
pub type LocatedTargetExpression = TargetExpression<LocatedDualVar>;
pub type LocatedTargetTerm = TargetTerm<LocatedDualVar>;

pub type LocatedExternalInput = ExternalInput<LocatedDualVar>;

// Old local prices allowed all fields to be omitted, while a universe
// required a flow record and only defaulted fields *inside* a coordinate.
fn saved_prices<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Vec<ExternalInput>, D::Error> {
    #[derive(Deserialize)]
    struct SavedPrice {
        #[serde(default)]
        id: ExternalInputId,
        #[serde(default)]
        flow: DualVar,
        #[serde(default = "unit_price")]
        penalty: f64,
    }
    fn unit_price() -> f64 {
        1.
    }
    Ok(Vec::<SavedPrice>::deserialize(d)?
        .into_iter()
        .map(|row| ExternalInput {
            id: row.id,
            flow: row.flow,
            penalty: row.penalty,
        })
        .collect())
}

fn saved_located_prices<'de, D: serde::Deserializer<'de>>(
    d: D,
) -> Result<Vec<LocatedExternalInput>, D::Error> {
    Ok(Vec::<ExternalInput<SavedFlow>>::deserialize(d)?
        .into_iter()
        .map(|row| ExternalInput {
            id: row.id,
            flow: row.flow.0,
            penalty: row.penalty,
        })
        .collect())
}

/// 跨地点联合规划的宇宙工厂。
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct UniverseContent<R> {
    pub id: UniverseId,
    pub name: String,
    #[cfg_attr(feature = "specta", specta(type = Vec<R>))]
    pub mechanics: MechanicRows<R>,
    #[serde(deserialize_with = "saved_targets")]
    #[cfg_attr(feature = "specta", specta(type = Vec<LocatedTarget>))]
    pub targets: Vec<LocatedTarget>,
    #[serde(deserialize_with = "saved_expressions")]
    #[cfg_attr(feature = "specta", specta(type = Vec<LocatedTargetExpression>))]
    pub target_expressions: Vec<LocatedTargetExpression>,
    #[serde(deserialize_with = "saved_located_prices")]
    #[cfg_attr(feature = "specta", specta(type = Vec<LocatedExternalInput>))]
    pub external_inputs: Vec<LocatedExternalInput>,
    pub strict_source: bool,
    pub strict_sink: bool,
    /// 用户预算和已确认的前沿边界。空列表沿用旧工程的默认模型。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub budgets: Vec<crate::analysis::Budget>,
    /// Only fields explicitly owned by this factory are saved here.
    #[serde(default, skip_serializing_if = "crate::LocalSettings::is_empty")]
    pub overrides: crate::LocalSettings,
    #[serde(
        default,
        skip_serializing_if = "crate::settings::InspectionSettings::is_empty"
    )]
    pub inspection_settings: crate::settings::InspectionSettings,
}

pub type UniverseDocument = UniverseContent<UniverseMechanicEntry>;

impl<R> Default for UniverseContent<R> {
    fn default() -> Self {
        Self {
            id: UniverseId::default(),
            overrides: Default::default(),
            inspection_settings: Default::default(),
            name: "Unnamed universe".to_string(),
            mechanics: MechanicRows::default(),
            targets: Vec::new(),
            target_expressions: Vec::new(),
            external_inputs: Vec::new(),
            strict_source: false,
            strict_sink: false,
            budgets: Vec::new(),
        }
    }
}

#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Default, Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct FactorySettings {
    pub planet: Option<String>,
    pub surface: Option<String>,
    /// 旧版工厂级主品质，加载时迁移为项目默认值或工厂本地值。
    /// 新工程不再序列化该字段。
    #[serde(rename = "major_quality", default, skip_serializing)]
    pub legacy_major_quality: String,
    /// 仅用于往返保留旧版 metatorio-egui 工程中的值。
    pub debug: bool,
}

#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Default, Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(default)]
#[schemars(bound = "F: JsonSchema + Serialize + Default")]
pub struct FlowTarget<F = DualVar> {
    pub id: TargetId,
    pub flow: F,
    pub amount: f64,
}

#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(default)]
#[schemars(bound = "F: JsonSchema + Serialize + Default")]
#[serde(bound(deserialize = "F: Deserialize<'de> + Default"))]
pub struct TargetExpression<F = DualVar> {
    pub id: TargetExpressionId,
    pub constant: f64,
    pub terms: Vec<TargetTerm<F>>,
}

impl<F> TargetExpression<F> {
    /// The exact support of the equation. A zero multiplier stays editable
    /// without opening an inventory port or generating candidates.
    pub fn active_terms(&self) -> impl Iterator<Item = &TargetTerm<F>> {
        self.terms
            .iter()
            .filter(|term| term.active_flow().is_some())
    }
}

impl ProjectDocument {
    pub(crate) fn has_zero_terms(&self) -> bool {
        fn contains_zero<F>(rows: &[TargetExpression<F>]) -> bool {
            rows.iter()
                .any(|row| row.terms.iter().any(|t| t.active_flow().is_none()))
        }
        self.factories
            .iter()
            .any(|f| contains_zero(&f.target_expressions))
            || self
                .universes
                .iter()
                .any(|u| contains_zero(&u.target_expressions))
    }
}

impl<F> Default for TargetExpression<F> {
    fn default() -> Self {
        Self {
            id: TargetExpressionId::default(),
            constant: 1.0,
            terms: Vec::new(),
        }
    }
}

#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(default)]
#[schemars(bound = "F: JsonSchema + Serialize + Default")]
pub struct TargetTerm<F = DualVar> {
    pub id: TargetTermId,
    pub flow: F,
    pub coefficient: f64,
}

impl<F> TargetTerm<F> {
    /// Keep even extremely small coefficients. A non-finite value is
    /// invalid and must reach validation, never disappear as a zero.
    pub(crate) fn active_flow(&self) -> Option<&F> {
        (self.coefficient != 0.).then_some(&self.flow)
    }
}

impl<F: Default> Default for TargetTerm<F> {
    fn default() -> Self {
        Self {
            id: TargetTermId::default(),
            flow: F::default(),
            coefficient: 1.0,
        }
    }
}

#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct ExternalInput<F = DualVar> {
    pub id: ExternalInputId,
    pub flow: F,
    pub penalty: f64,
}

impl<F: Default> Default for ExternalInput<F> {
    fn default() -> Self {
        Self {
            id: ExternalInputId::default(),
            flow: F::default(),
            penalty: 1.0,
        }
    }
}

/// Ordered production in a file or a detached planning frame. Stable
/// identities and activation are separate from the physical selection.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(
    default,
    bound(deserialize = "M: Deserialize<'de>, MechanicEntry<M>: Default")
)]
pub struct MechanicEntry<M = LocalActivity> {
    pub id: MechanicId,
    pub enabled: bool,
    pub mechanic: M,
}

impl MechanicEntry {
    pub fn new(id: MechanicId, kind: MechanicKind) -> Option<Self> {
        Some(Self {
            id,
            enabled: true,
            mechanic: kind.default_activity()?,
        })
    }

    pub fn kind(&self) -> MechanicKind {
        self.mechanic.kind()
    }
}

impl Default for MechanicEntry {
    fn default() -> Self {
        Self::new(MechanicId::default(), MechanicKind::Recipe).expect("recipe is supported")
    }
}

/// 由项目提供默认值，工厂可按字段覆盖的候选生成选项。
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct PlanningPreferences {
    /// 将已启用的手动机制纳入候选并追加结果，不替换现有条目；保留手动地表例外。
    pub preserve_existing_mechanics: bool,
    /// 自动规划时忽略配方/实体表面条件、地格可建造性和种植物地点限制。
    /// 同步放宽地格流体与植物的可达性，保留当地矿藏、科技依赖、机器兼容性、日照和供暖。
    pub ignore_surface_conditions: bool,
    /// 未设置上限时保留所有合格机型。显式偏好机型始终保留。
    pub alternative_count: Option<usize>,
    pub machine_preferences: Vec<IdWithQuality>,
    /// 仅限制自动生成的工作点。空列表允许所有已安装的来源。
    pub process_filters: Vec<ProcessFilter>,
    pub enumerate_modules: Vec<IdWithQuality>,
    pub enumerate_beacons: Vec<AutoBeaconPlan>,
}

/// 同一工作点必须满足该来源的全部维度。来源版本、键和值均按原文匹配。
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ProcessFilter {
    pub provider: String,
    pub revision: u32,
    #[serde(deserialize_with = "process_facets")]
    #[cfg_attr(feature = "specta", specta(type = BTreeMap<String, String>))]
    pub facets: BTreeMap<String, String>,
}

fn process_facets<'de, D: serde::Deserializer<'de>>(
    d: D,
) -> Result<BTreeMap<String, String>, D::Error> {
    // A repeated key must not silently replace an earlier restriction.
    BTreeMap::deserialize(metatorio_json::unique_value(d)?).map_err(serde::de::Error::custom)
}

/// 自动规划插件塔布局策略。
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub enum BeaconLayoutStrategy {
    /// 手动指定塔数、共享比例与全部塔内插件总数（兼容旧配置）。
    #[default]
    Custom,
    /// 沿机器列密排信标，按占格与物流空间选择偏移、机器间距与可用侧数，
    /// 自动计算每台机器实际吃到的信标数与每塔覆盖机器数；`modules` 为单塔插件配置。
    DualColumnSandwich,
    /// 单侧密铺信标：在机器一侧密铺一列信标，机器纵向步距对齐信标周期，
    /// 省去另一侧信标占地与耗电，天然兼容含流体/多料配方；`modules` 为单塔插件配置。
    SingleColumnDense,
    /// 稀疏信标 + 密集建筑：保证每台机器恰好吃到 1 座信标（count = 1），
    /// 自动推导每塔覆盖机器数 `share`；`modules` 为单塔插件配置。
    SparseBeaconsDenseMachines,
}

#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(default)]
pub struct AutoBeaconPlan {
    pub strategy: BeaconLayoutStrategy,
    pub module_config: ModuleConfig,
}

// Preserve the public document API while sharing the wire tags and defaults
// with the core role declaration.
pub use metatorio_core::mechanic::MechanicKind;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn target_wire_defaults_preserve_plain_and_located_flows() {
        use serde_json::json;
        fn check<T: serde::de::DeserializeOwned + Serialize + JsonSchema + Default>(
            input: serde_json::Value,
            expected: serde_json::Value,
        ) {
            let schema = serde_json::to_value(schemars::schema_for!(T)).unwrap();
            let defaults = serde_json::to_value(T::default()).unwrap();
            for (field, value) in defaults.as_object().unwrap() {
                assert_eq!(
                    &schema["properties"][field]["default"], value,
                    "schema default for {field} must agree with persisted JSON"
                );
            }
            let parsed: T = serde_json::from_value(input).unwrap();
            assert_eq!(serde_json::to_value(parsed).unwrap(), expected);
        }
        check::<FlowTarget>(json!({}), json!({"id":0,"flow":"Unknown","amount":0.0}));
        check::<LocatedTarget>(
            json!({}),
            json!({"id":0,"flow":{"location":{"kind":"space"},"flow":"Unknown"},"amount":0.0}),
        );
        check::<TargetExpression>(
            json!({"id":7,"terms":[{"id":8}]}),
            json!({"id":7,"constant":1.0,"terms":[{"id":8,"flow":"Unknown","coefficient":1.0}]}),
        );
        check::<LocatedTargetExpression>(
            json!({"id":7,"terms":[{"id":8}]}),
            json!({"id":7,"constant":1.0,"terms":[{"id":8,"flow":{"location":{"kind":"space"},"flow":"Unknown"},"coefficient":1.0}]}),
        );
        let located = json!({"id":9,"constant":2.0,"terms":[
            {"id":10,"flow":{"location":{"kind":"space"},"flow":"Electricity"},"coefficient":3.0},
            {"id":11,"flow":{"location":{"kind":"planet","name":"nauvis"},"flow":"Electricity"},"coefficient":4.0}
        ]});
        check::<LocatedTargetExpression>(located.clone(), located);
    }

    #[test]
    fn only_saved_factories_default_missing_prices_and_only_saved_universes_fill_coordinates() {
        let f: FactoryDocument =
            serde_json::from_str(r#"{"external_inputs":[{},{"id":9,"flow":"Heat"}]}"#).unwrap();
        assert_eq!(
            f.external_inputs,
            [
                ExternalInput::default(),
                ExternalInput {
                    id: ExternalInputId(9),
                    flow: DualVar::Heat,
                    penalty: 1.
                }
            ]
        );
        let u: UniverseDocument = serde_json::from_str(
            r#"{"external_inputs":[{"id":1,"flow":{"flow":"Heat"},"penalty":2}]}"#,
        )
        .unwrap();
        assert_eq!(
            u.external_inputs[0].flow,
            LocatedDualVar::new(metatorio_core::Location::Space, DualVar::Heat)
        );
        assert!(
            serde_json::from_str::<UniverseDocument>(
                r#"{"external_inputs":[{"id":1,"penalty":2}]}"#
            )
            .is_err()
        );
        assert!(serde_json::from_str::<ExternalInput>("{}").is_err());
        assert!(
            serde_json::from_str::<LocatedExternalInput>(
                r#"{"id":1,"flow":{"flow":"Heat"},"penalty":2}"#
            )
            .is_err()
        );
        assert!(serde_json::from_str::<LocatedExternalInput>("{}").is_err());
        assert!(serde_json::from_str::<LocatedExternalInput>(r#"{"id":1,"penalty":2}"#).is_err());
    }

    #[test]
    fn legacy_project_settings_migrate_to_the_default_solver() {
        let legacy: ProjectSettings = serde_json::from_str("{}").unwrap();
        assert_eq!(legacy.solver, LpSolver::default());
        for id in ["rust-certified", "rust-based"] {
            let project: ProjectSettings =
                serde_json::from_value(serde_json::json!({"solver": id})).unwrap();
            assert_eq!(project.solver, LpSolver::default());
            assert_eq!(
                serde_json::to_value(project).unwrap()["solver"],
                LpSolver::default().as_str()
            );
        }
        assert!(serde_json::from_str::<ProjectSettings>(r#"{"solver":"unknown"}"#).is_err());
        let fresh = ProjectSettings::default();
        assert!(fresh.solver.is_available());
        assert_eq!(fresh.solver, LpSolver::default());
        let encoded = serde_json::to_value(&fresh).unwrap();
        assert_eq!(encoded["solver"], fresh.solver.as_str());
    }

    #[test]
    fn retired_solvers_are_only_valid_in_saved_projects() {
        use crate::message::AppMessage;
        let change = |id: &str| {
            serde_json::from_value::<AppMessage>(serde_json::json!({
                "scope":"settings",
                "action":{"project":1, "target":null,
                    "action":{"set-value":{"field":"solver","value":id}}}
            }))
        };
        assert!(change("highs").is_ok());
        for id in ["rust-certified", "rust-based"] {
            assert!(change(id).is_err());
            let file: AppDocument = serde_json::from_value(serde_json::json!({
                "projects":[{"id":1,"settings":{"solver":id}}]
            }))
            .unwrap();
            assert_eq!(file.projects[0].settings.solver, LpSolver::default());
        }
    }

    #[test]
    fn legacy_factory_major_quality_migrates_to_the_project() {
        let json = serde_json::json!({
            "projects": [{
                "id": 1,
                "name": "legacy",
                "factories": [{
                    "id": 2,
                    "name": "old",
                    "settings": { "major_quality": "epic" }
                }]
            }]
        });
        let mut document: AppDocument = serde_json::from_value(json).unwrap();
        document.migrate_legacy_major_quality();
        assert_eq!(document.projects[0].settings.major_quality, "epic");
        let encoded = serde_json::to_value(&document).unwrap();
        assert!(
            encoded["projects"][0]["factories"][0]["settings"]
                .get("major_quality")
                .is_none()
        );
    }

    #[test]
    fn all_current_core_mechanics_have_runtime_defaults() {
        for kind in MechanicKind::ALL {
            let row = MechanicEntry::new(MechanicId(7), kind).unwrap();
            assert_eq!(kind.default_activity(), Some(row.mechanic.clone()));
            assert_eq!(row.kind(), kind);
            let wire = serde_json::to_value(&row).unwrap();
            assert_eq!(
                wire["mechanic"]["type"],
                serde_json::to_value(kind).unwrap()
            );
            assert_eq!(serde_json::from_value::<MechanicEntry>(wire).unwrap(), row);
        }
        assert!(MechanicEntry::new(MechanicId(7), MechanicKind::Unsupported).is_none());
    }

    #[test]
    fn document_roundtrip_keeps_ordered_mechanic_entries() {
        let project = ProjectDocument {
            id: ProjectId(7),
            ..ProjectDocument::default()
        };
        let project = ProjectDocument {
            factories: vec![FactoryDocument {
                id: FactoryId(9),
                mechanics: vec![MechanicEntry::new(MechanicId(12), MechanicKind::Mining).unwrap()]
                    .into(),
                ..FactoryDocument::default()
            }],
            ..project
        };
        let document = AppDocument {
            projects: vec![project],
            ..AppDocument::default()
        };
        let encoded = serde_json::to_string(&document).unwrap();
        let decoded: AppDocument = serde_json::from_str(&encoded).unwrap();
        assert_eq!(decoded, document);
    }
}
