use crate::settings::{SettingField as _, fields};
use metatorio_core::{Accessible, DualVar, IdWithQuality, LocalActivity, ModuleConfig};
use metatorio_core::{PlanColumn, resource::Resource};
use metatorio_solver::LpSolver;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

pub(crate) mod annotations;
pub use annotations::{AnnotationRow, RowAnnotationKind, SavedRowAnnotation};
mod rows;
pub(crate) use rows::FrozenRows;
pub use rows::MechanicRows;

use crate::id::{
    ExternalInputId, FactoryId, MechanicId, ProjectId, TargetExpressionId, TargetId, TargetTermId,
};

mod format;
pub use format::FileOrigin;

/// Detached file DTO. Live editor publications have no file header.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct AppDocument {
    pub projects: Vec<ProjectDocument>,
    pub origin: FileOrigin,
}

impl AppDocument {
    /// Assemble current, typed project records in memory. File readers must
    /// decode the whole document so required capabilities and migrations
    /// are checked before a draft can be opened or saved.
    pub fn from_projects(projects: Vec<ProjectDocument>) -> Self {
        Self {
            projects,
            ..Self::default()
        }
    }

    /// The original factory field is read-only. Reject mixed ownership
    /// before any path can migrate or drop it, including decoded SDK input.
    pub(crate) fn check_legacy_quality(&self) -> Result<bool, crate::RuntimeError> {
        let legacy = self
            .projects
            .iter()
            .flat_map(ProjectDocument::factories)
            .any(|f| !f.settings.legacy_major_quality.is_empty());
        if legacy
            && (!self.origin.is_legacy()
                || self
                    .projects
                    .iter()
                    .any(ProjectDocument::has_local_settings))
        {
            return Err(crate::RuntimeError::DataLoad(
                "新版工程不能混用旧工厂字段 settings.major_quality，请改用 overrides".into(),
            ));
        }
        Ok(legacy)
    }

    /// Keep the historical first factory as the shared default, but
    /// preserve distinct factory choices as sparse overrides.
    pub fn migrate_legacy_major_quality(&mut self) {
        for project in &mut self.projects {
            project.migrate_major_quality();
        }
    }
}

impl ProjectDocument {
    pub fn factories(&self) -> std::slice::Iter<'_, FactoryDocument> {
        self.scopes.iter()
    }

    pub fn factories_mut(&mut self) -> std::slice::IterMut<'_, FactoryDocument> {
        self.scopes.iter_mut()
    }

    pub(crate) fn migrate_major_quality(&mut self) {
        let first = self.factories().next();
        if let Some(factory) = first
            && !factory.settings.legacy_major_quality.is_empty()
            && self.settings.major_quality == default_major_quality()
        {
            self.settings.major_quality = factory.settings.legacy_major_quality.clone();
        }
        for f in &mut self.scopes {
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
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ProjectContent<T> {
    pub id: ProjectId,
    pub name: String,
    pub settings: ProjectSettings,
    pub planning: PlanningPreferences,
    /// 该项目使用的游戏上下文（缓存 id）。`None` = 使用应用当前激活的上下文。
    pub context_id: Option<String>,
    /// Factory order is the document order.
    pub scopes: Vec<T>,
    /// Display-only extensions. Addresses are local to this file's project.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub row_annotations: Vec<SavedRowAnnotation>,
    #[serde(
        default,
        skip_serializing_if = "crate::settings::InspectionSettings::is_empty"
    )]
    pub inspection_settings: crate::settings::InspectionSettings,
}

pub type ProjectDocument = ProjectContent<FactoryDocument>;

fn default_project_name() -> String {
    "Unnamed project".to_string()
}

impl<T> Default for ProjectContent<T> {
    fn default() -> Self {
        Self {
            id: ProjectId::default(),
            name: default_project_name(),
            row_annotations: Vec::new(),
            settings: ProjectSettings::default(),
            planning: PlanningPreferences::default(),
            inspection_settings: Default::default(),
            context_id: None,
            scopes: Vec::new(),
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
    /// 项目默认主品质，可在工厂单独指定。
    #[serde(default = "default_major_quality")]
    pub major_quality: String,
    #[serde(default, deserialize_with = "stored_solver")]
    #[cfg_attr(feature = "specta", specta(type = LpSolver))]
    pub solver: LpSolver,
    /// 已建的有向连接。工厂可以用自己的空列表明确切断项目的连接。
    #[serde(
        default,
        skip_serializing_if = "Vec::is_empty",
        deserialize_with = "stored_connections"
    )]
    #[cfg_attr(feature = "specta", specta(type = Vec<metatorio_core::process::Connection>))]
    pub connections: Vec<metatorio_core::process::Connection>,
}

fn stored_connections<'de, D: serde::Deserializer<'de>>(
    d: D,
) -> Result<Vec<metatorio_core::process::Connection>, D::Error> {
    let edges = Vec::deserialize(d)?;
    crate::settings::validate_field::<fields::Connections>(&edges)
        .map_err(serde::de::Error::custom)?;
    Ok(edges)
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
            connections: Vec::new(),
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
    #[serde(deserialize_with = "format::milestone_address")]
    #[cfg_attr(feature = "specta", specta(type = Accessible))]
    pub node: Accessible,
    /// true = 已解锁；false = 未解锁（剪枝自身并阻断依赖它的对象）。
    pub unlocked: bool,
}

impl Default for Milestone {
    fn default() -> Self {
        Self {
            node: Accessible::item(String::new()),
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

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct FactoryDocument {
    pub id: FactoryId,
    pub name: String,
    pub settings: FactorySettings,
    /// Include other reachable places when looking for production routes.
    /// This never changes coordinates authored on individual rows.
    pub discover_sites: bool,
    pub targets: Vec<FlowTarget<Resource>>,
    pub target_expressions: Vec<TargetExpression<Resource>>,
    pub external_inputs: Vec<ExternalInput<Resource>>,
    pub mechanics: MechanicRows<ProductionEntry>,
    pub strict_source: bool,
    pub strict_sink: bool,
    /// 用户预算和已确认的前沿边界。空列表沿用旧工程的默认模型。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub budgets: Vec<crate::budget::Budget>,
    /// Only fields explicitly owned by this factory are saved here.
    #[serde(default, skip_serializing_if = "crate::LocalSettings::is_empty")]
    pub overrides: crate::LocalSettings,
    #[serde(
        default,
        skip_serializing_if = "crate::settings::InspectionSettings::is_empty"
    )]
    pub inspection_settings: crate::settings::InspectionSettings,
}

impl Default for FactoryDocument {
    fn default() -> Self {
        Self {
            id: FactoryId::default(),
            overrides: Default::default(),
            inspection_settings: Default::default(),
            name: "Unnamed factory".to_string(),
            settings: FactorySettings::default(),
            discover_sites: false,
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

impl FactoryDocument {
    pub(crate) fn check_unique_resources(&self) -> Result<(), crate::RuntimeError> {
        let site = self.settings.environment().default_location();
        crate::validate::unique_prices(
            site.as_ref(),
            self.external_inputs.iter().map(|p| &p.flow),
        )?;
        for expr in &self.target_expressions {
            crate::validate::unique_terms(site.as_ref(), expr.terms.iter().map(|t| &t.flow))?;
        }
        Ok(())
    }
}

pub type ProductionEntry = MechanicEntry<PlanColumn>;

impl Default for ProductionEntry {
    fn default() -> Self {
        let row: MechanicEntry = Default::default();
        Self {
            id: row.id,
            enabled: row.enabled,
            mechanic: row.mechanic.into(),
        }
    }
}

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

impl FactorySettings {
    pub fn environment(&self) -> crate::FactoryEnvironment {
        crate::FactoryEnvironment {
            planet: self.planet.clone(),
            surface: self.surface.clone(),
        }
    }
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
        self.factories().any(|factory| {
            factory
                .target_expressions
                .iter()
                .any(|row| row.terms.iter().any(|t| t.active_flow().is_none()))
        })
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
    pub process_filters: Vec<metatorio_factorio_catalog::processes::ProcessFilter>,
    /// 未设置时沿用原来的各星球与公共太空网络。空表禁止自动添加货运。
    /// 显式连接只定义候选，已有行的物理端点不受规划偏好影响。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub orbital_links: Option<Vec<metatorio_core::OrbitalLink>>,
    pub enumerate_modules: Vec<IdWithQuality>,
    pub enumerate_beacons: Vec<AutoBeaconPlan>,
}

pub use metatorio_core::beacon::BeaconLayoutStrategy;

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
        check::<FlowTarget<Resource>>(
            json!({}),
            json!({"id":0,"flow":{"location":null,"flow":"Unknown"},"amount":0.0}),
        );
        check::<TargetExpression>(
            json!({"id":7,"terms":[{"id":8}]}),
            json!({"id":7,"constant":1.0,"terms":[{"id":8,"flow":"Unknown","coefficient":1.0}]}),
        );
        check::<TargetExpression<Resource>>(
            json!({"id":7,"terms":[{"id":8}]}),
            json!({"id":7,"constant":1.0,"terms":[{"id":8,"flow":{"location":null,"flow":"Unknown"},"coefficient":1.0}]}),
        );
        let located = json!({"id":9,"constant":2.0,"terms":[
            {"id":10,"flow":{"location":{"kind":"space"},"flow":"Electricity"},"coefficient":3.0},
            {"id":11,"flow":{"location":{"kind":"planet","name":"nauvis"},"flow":"Electricity"},"coefficient":4.0}
        ]});
        check::<TargetExpression<Resource>>(located.clone(), located);
    }

    #[test]
    fn only_an_archived_shipment_can_skip_the_process_capabilities() {
        use metatorio_core::Location;
        use serde_json::json;
        let host = Location::planet("nauvis");
        let peer = Location::orbit("nauvis").named("warehouse");
        let item = IdWithQuality::new("gear", "rare");
        let shipment = json!({"type":"orbital-drop","location":host,"platform":peer,"item":item});
        let split = json!({
            "schema_version":{"game":"factorio","requires":["inventory-sites"]},
            "projects":[{"id":1,"universes":[{"id":2,"mechanics":[{"id":3,"mechanic":shipment}]}]}]
        });
        let wrapped = json!({
            "schema_version":{"game":"factorio","requires":["ordered-scopes","unified-factories","inventory-sites"]},
            "projects":[{"id":1,"scopes":[{"id":2,"mechanics":[{"id":3,"mechanic":{"type":"cargo","shipment":shipment}}]}]}]
        });
        // A wrapper cannot supply missing direction or disguise an authored
        // activity as a historical shipment to bypass the capability check.
        for old in [
            json!({}),
            json!({"type":"cargo"}),
            json!({"type":"local","item":item}),
            json!({"type":"orbital-drop","platform":null}),
            json!({"type":"rocket-export","mechanic":{}}),
        ] {
            let mut malformed = split.clone();
            malformed["projects"][0]["universes"][0]["mechanics"][0]["mechanic"] = old.clone();
            assert!(serde_json::from_value::<AppDocument>(malformed).is_err());
            let mut malformed = wrapped.clone();
            malformed["projects"][0]["scopes"][0]["mechanics"][0]["mechanic"]["shipment"] = old;
            assert!(serde_json::from_value::<AppDocument>(malformed).is_err());
        }
        let mut malformed = wrapped.clone();
        malformed["projects"][0]["scopes"][0]["mechanics"][0]["mechanic"]["shipment"] =
            json!({"type":"local"});
        assert!(serde_json::from_value::<AppDocument>(malformed).is_err());
        for source in [split, wrapped] {
            let doc: AppDocument = serde_json::from_value(source).unwrap();
            let saved = serde_json::to_value(&doc).unwrap();
            let reopened: AppDocument = serde_json::from_value(saved.clone()).unwrap();
            let row = &reopened.projects[0].scopes[0].mechanics[0];
            assert_eq!(row.id, MechanicId(3));
            assert_eq!(row.mechanic.location(), Some(&host));
            let fields = row.mechanic.components();
            assert_eq!(
                fields.process,
                Some(&metatorio_core::process::orbital_drop())
            );
            assert_eq!(fields.item, Some(&item));
            assert_eq!(fields.peer, Some(&peer));
            assert!(fields.machine.is_none());
            for capability in ["process-keys", "parameterized-processes"] {
                let mut undeclared = saved.clone();
                undeclared["schema_version"]["requires"]
                    .as_array_mut()
                    .unwrap()
                    .retain(|name| name != capability);
                assert!(serde_json::from_value::<AppDocument>(undeclared).is_err());
            }
        }
    }

    #[test]
    fn old_prices_keep_their_original_defaults() {
        let p: ProjectDocument = serde_json::from_value(serde_json::json!({
            "factories":[{"external_inputs":[{},{"id":9,"flow":"Heat"}]}],
            "universes":[{"external_inputs":[{"id":1,"flow":{"flow":"Heat"},"penalty":2}]}]
        }))
        .unwrap();
        assert_eq!(
            p.scopes[0].external_inputs,
            [
                ExternalInput::<Resource>::default(),
                ExternalInput {
                    id: ExternalInputId(9),
                    flow: DualVar::heat().into(),
                    penalty: 1.
                }
            ]
        );
        assert!(!p.scopes[0].discover_sites);
        assert!(p.scopes[1].discover_sites);
        assert_eq!(
            p.scopes[1].external_inputs[0].flow,
            Resource::new(metatorio_core::Location::space(), DualVar::heat())
        );
        assert!(
            serde_json::from_str::<ProjectDocument>(
                r#"{"universes":[{"external_inputs":[{"id":1,"penalty":2}]}]}"#
            )
            .is_err()
        );
        assert!(serde_json::from_str::<ExternalInput<Resource>>("{}").is_err());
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
        // File-only utilities may have no linked LP backend. Configured
        // applications must always pick one of the compiled solvers.
        let available = LpSolver::ALL.into_iter().any(LpSolver::is_available);
        assert_eq!(fresh.solver.is_available(), available);
        for solver in LpSolver::ALL {
            let value = serde_json::json!({"solver":solver});
            let stored: ProjectSettings = serde_json::from_value(value).unwrap();
            assert_eq!(stored.solver, solver);
        }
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
        let settings = encoded["projects"][0]["scopes"][0]["settings"]
            .as_object()
            .unwrap();
        assert!(!settings.contains_key("major_quality"));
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
    fn old_table_ids_and_links_are_rebased_together_before_the_first_edit() {
        use serde_json::json;
        let id = 9_007_199_254_740_993u64;
        let old = json!({
            "schema_version":{"game":"factorio","requires":["ordered-scopes","extension-records"]},
            "projects":[{"id":7,"scopes":[
                {"universe":{"id":id,"mechanics":[{"id":12,"mechanic":{"type":"local","location":{"kind":"space"},"mechanic":{"type":"boiler"}}}]}},
                {"factory":{"id":id,"mechanics":[{"id":12,"mechanic":{"type":"mining"}}]}},
                {"factory":{"id":1}}
            ],"row_annotations":[{"kind":"display","key":"test.notes@1","json":"{}",
                "owner":{"target":{"factory":id},"mechanic":12,"occurrence":0},
                "links":[{"target":{"universe":id},"mechanic":12,"occurrence":0},null]}]}]
        });
        let input: AppDocument = serde_json::from_value(old).unwrap();
        let project = &input.projects[0];
        let [first, second, other] = project.scopes.as_slice() else {
            panic!()
        };
        assert_eq!((first.id, other.id), (FactoryId(id), FactoryId(1)));
        assert_ne!(second.id, first.id);
        assert_ne!(second.id, other.id);
        assert_eq!(project.row_annotations[0].owner.target, second.id);
        assert_eq!(
            project.row_annotations[0].links[0].unwrap().target,
            first.id
        );
        let document = crate::RuntimeState::new(input)
            .unwrap()
            .read_snapshot()
            .export_document();
        let encoded = serde_json::to_value(&document).unwrap();
        let decoded = crate::ProjectImport::parse(&encoded.to_string())
            .unwrap()
            .into_document()
            .unwrap();
        assert_eq!(decoded, document);
    }
}

impl OrbitalTransportCosts {
    pub fn handling(&self) -> metatorio_core::expand::HandlingPrices {
        metatorio_core::expand::HandlingPrices {
            kilograms: self.rocket_export_per_kg,
            stacks: self.orbital_drop_per_stack,
            spoilage: self.orbital_drop_spoil_penalty,
        }
    }
}
