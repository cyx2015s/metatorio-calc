//! Factorio projections. Each marker also identifies a world column, so
//! two fields with the same payload type never share data.
use super::{Binding, Definition, SettingField, SettingImpact, SettingKey};
use crate::document::{self, InfiniteTechLevel, Milestone};
use metatorio_core::IdWithQuality;
use metatorio_factorio_model::AutoBeaconPlan;
use metatorio_solver::LpSolver;
use std::collections::{BTreeMap, HashSet};

fn unique<'a, K: Eq + std::hash::Hash + 'a>(mut values: impl Iterator<Item = &'a K>) -> bool {
    let mut seen = HashSet::new();
    values.all(|v| seen.insert(v))
}

pub struct AllAccessible;
impl SettingField for AllAccessible {
    type Value = bool;
    const DEFINITION: Definition<Self::Value> = Definition::<Self::Value>::builtin(
        "all_accessible",
        "无视可达性",
        SettingImpact::Accessibility,
        |s, _| &s.all_accessible,
        |s, _| &mut s.all_accessible,
    );
}

pub struct Milestones;
impl SettingField for Milestones {
    type Value = Vec<Milestone>;
    const DEFINITION: Definition<Self::Value> = Definition::<Self::Value>::builtin(
        "milestones",
        "科技里程碑",
        SettingImpact::Accessibility,
        |s, _| &s.milestones,
        |s, _| &mut s.milestones,
    )
    .validate(|list| unique(list.iter().map(|m| &m.node)));
}

pub struct InfiniteLevels;
impl SettingField for InfiniteLevels {
    type Value = Vec<InfiniteTechLevel>;
    const DEFINITION: Definition<Self::Value> = Definition::<Self::Value>::builtin(
        "infinite_levels",
        "无限科技等级",
        SettingImpact::Solve,
        |s, _| &s.infinite_levels,
        |s, _| &mut s.infinite_levels,
    )
    .validate(|list| {
        list.iter().all(|v| !v.tech.is_empty()) && unique(list.iter().map(|v| &v.tech))
    });
}

pub struct IgnoreProductivity;
impl SettingField for IgnoreProductivity {
    type Value = bool;
    const DEFINITION: Definition<Self::Value> = Definition::<Self::Value>::builtin(
        "ignore_productivity",
        "忽略产能加成",
        SettingImpact::Solve,
        |s, _| &s.ignore_productivity,
        |s, _| &mut s.ignore_productivity,
    );
}

pub struct MiningProductivity;
impl SettingField for MiningProductivity {
    type Value = f64;
    const DEFINITION: Definition<Self::Value> = Definition::<Self::Value>::builtin(
        "mining_productivity",
        "采矿产能",
        SettingImpact::Solve,
        |s, _| &s.mining_productivity,
        |s, _| &mut s.mining_productivity,
    )
    .validate(|x| x.is_finite() && *x >= 0.0);
}

pub struct RecipeProductivity;
impl SettingField for RecipeProductivity {
    type Value = Vec<document::RecipeProductivity>;
    const DEFINITION: Definition<Self::Value> = Definition::<Self::Value>::builtin(
        "recipe_productivity",
        "配方产能",
        SettingImpact::Solve,
        |s, _| &s.recipe_productivity,
        |s, _| &mut s.recipe_productivity,
    )
    .validate(|list| {
        list.iter()
            .all(|v| !v.recipe.is_empty() && v.productivity.is_finite() && v.productivity >= 0.0)
            && unique(list.iter().map(|v| &v.recipe))
    });
}

pub struct MajorQuality;
impl SettingField for MajorQuality {
    type Value = String;
    const DEFINITION: Definition<Self::Value> = Definition::<Self::Value>::builtin(
        "major_quality",
        "主品质",
        SettingImpact::Solve,
        |s, _| &s.major_quality,
        |s, _| &mut s.major_quality,
    )
    .validate(|q| !q.is_empty());
}

pub struct QualityLimit;
impl SettingField for QualityLimit {
    type Value = Option<String>;
    const DEFINITION: Definition<Self::Value> = Definition::<Self::Value>::builtin(
        "quality_limit",
        "品质上限",
        SettingImpact::Solve,
        |s, _| &s.quality_limit,
        |s, _| &mut s.quality_limit,
    )
    .validate(|q| q.as_ref().is_none_or(|name| !name.is_empty()));
}

pub struct TimeScale;
impl SettingField for TimeScale {
    type Value = document::TimeScale;
    const DEFINITION: Definition<Self::Value> = Definition::<Self::Value>::builtin(
        "time_scale",
        "时间刻度",
        SettingImpact::Display,
        |s, _| &s.time_scale,
        |s, _| &mut s.time_scale,
    );
}

pub struct Solver;
impl SettingField for Solver {
    type Value = LpSolver;
    const DEFINITION: Definition<Self::Value> = Definition::<Self::Value>::builtin(
        "solver",
        "线性规划后端",
        SettingImpact::Solve,
        |s, _| &s.solver,
        |s, _| &mut s.solver,
    );
}

pub struct ReactorNeighbours;
impl SettingField for ReactorNeighbours {
    type Value = BTreeMap<String, u8>;
    const DEFINITION: Definition<Self::Value> = Definition::<Self::Value>::builtin(
        "reactor_neighbours",
        "反应堆邻接数量",
        SettingImpact::Solve,
        |s, _| &s.reactor_neighbours,
        |s, _| &mut s.reactor_neighbours,
    );
}

pub struct OrbitalTransportCosts;
impl SettingField for OrbitalTransportCosts {
    type Value = metatorio_factorio_model::OrbitalTransportCosts;
    const DEFINITION: Definition<Self::Value> = Definition::<Self::Value>::builtin(
        "orbital_transport_costs",
        "轨道运输与流速成本",
        SettingImpact::Solve,
        |s, _| &s.orbital_transport_costs,
        |s, _| &mut s.orbital_transport_costs,
    )
    .validate(|costs| costs.validate().is_ok());
}

pub struct PreserveExistingMechanics;
impl SettingField for PreserveExistingMechanics {
    type Value = bool;
    const DEFINITION: Definition<Self::Value> = Definition::<Self::Value>::builtin(
        "preserve_existing_mechanics",
        "保留已有机制",
        SettingImpact::Planning,
        |_, p| &p.preserve_existing_mechanics,
        |_, p| &mut p.preserve_existing_mechanics,
    );
}

pub struct IgnoreSurfaceConditions;
impl SettingField for IgnoreSurfaceConditions {
    type Value = bool;
    const DEFINITION: Definition<Self::Value> = Definition::<Self::Value>::builtin(
        "ignore_surface_conditions",
        "忽略表面条件",
        SettingImpact::Accessibility,
        |_, p| &p.ignore_surface_conditions,
        |_, p| &mut p.ignore_surface_conditions,
    );
}

pub struct AlternativeCount;
impl SettingField for AlternativeCount {
    type Value = Option<usize>;
    const DEFINITION: Definition<Self::Value> = Definition::<Self::Value>::builtin(
        "alternative_count",
        "备选机器数量",
        SettingImpact::Planning,
        |_, p| &p.alternative_count,
        |_, p| &mut p.alternative_count,
    )
    .validate(|n| n.is_none_or(|v| v > 0));
}

pub struct MachinePreferences;
impl SettingField for MachinePreferences {
    type Value = Vec<IdWithQuality>;
    const DEFINITION: Definition<Self::Value> = Definition::<Self::Value>::builtin(
        "machine_preferences",
        "机器偏好",
        SettingImpact::Planning,
        |_, p| &p.machine_preferences,
        |_, p| &mut p.machine_preferences,
    )
    .validate(|list| unique(list.iter()));
}

pub struct Connections;
impl SettingField for Connections {
    type Value = Vec<metatorio_core::process::Connection>;
    const DEFINITION: Definition<Self::Value> = Definition::<Self::Value>::builtin(
        "connections",
        "工程连接",
        SettingImpact::Accessibility,
        |s, _| &s.connections,
        |s, _| &mut s.connections,
    )
    .validate(|edges| unique(edges.iter()) && edges.iter().all(|edge| edge.check().is_ok()));
}

pub struct OrbitalLinks;
impl SettingField for OrbitalLinks {
    type Value = Option<Vec<metatorio_core::OrbitalLink>>;
    const DEFINITION: Definition<Self::Value> = Definition::<Self::Value>::builtin(
        "orbital_links",
        "自动货运连接",
        SettingImpact::Planning,
        |_, p| &p.orbital_links,
        |_, p| &mut p.orbital_links,
    )
    .validate(|v| {
        v.as_ref().is_none_or(|links| {
            unique(links.iter()) && links.iter().all(|link| link.view().check().is_ok())
        })
    });
}

pub struct ProcessFilters;
impl SettingField for ProcessFilters {
    type Value = Vec<metatorio_factorio_catalog::processes::ProcessFilter>;
    const DEFINITION: Definition<Self::Value> = Definition::<Self::Value>::builtin(
        "process_filters",
        "工作点限制",
        SettingImpact::Planning,
        |_, p| &p.process_filters,
        |_, p| &mut p.process_filters,
    )
    .validate(|filters| {
        let valid = |s: &str| !s.is_empty() && s.trim() == s && !s.contains(char::is_control);
        unique(filters.iter().map(|f| &f.provider))
            && filters.iter().all(|f| {
                f.revision != 0
                    && metatorio_games::validate_id(&f.provider).is_ok()
                    && !f.facets.is_empty()
                    && f.facets
                        .iter()
                        .all(|(key, value)| valid(key) && valid(value))
            })
    });
}

pub struct EnumerateModules;
impl SettingField for EnumerateModules {
    type Value = Vec<IdWithQuality>;
    const DEFINITION: Definition<Self::Value> = Definition::<Self::Value>::builtin(
        "enumerate_modules",
        "枚举插件",
        SettingImpact::Planning,
        |_, p| &p.enumerate_modules,
        |_, p| &mut p.enumerate_modules,
    )
    .validate(|list| unique(list.iter()));
}

pub struct EnumerateBeacons;
impl SettingField for EnumerateBeacons {
    type Value = Vec<AutoBeaconPlan>;
    const DEFINITION: Definition<Self::Value> = Definition::<Self::Value>::builtin(
        "enumerate_beacons",
        "枚举插件塔",
        SettingImpact::Planning,
        |_, p| &p.enumerate_beacons,
        |_, p| &mut p.enumerate_beacons,
    )
    .validate(|plans| {
        plans
            .iter()
            .flat_map(|p| &p.module_config.beacons)
            .all(|b| b.share.is_finite() && b.share >= 0.0)
    });
}

impl SettingKey {
    pub const ALL: &'static [Self] = &{
        let mut keys = [CATALOG[0].field; CATALOG.len()];
        let mut i = 0;
        while i < keys.len() {
            keys[i] = CATALOG[i].field;
            i += 1;
        }
        keys
    };
}

/// Ordered metadata for editors. The wire key and invalidation policy come
/// from the component. UI metadata stays out of every stored setting value.
#[derive(serde::Serialize)]
pub struct Field {
    #[serde(skip)]
    pub(super) binding: Binding,
    #[serde(skip)]
    pub(super) direct: Option<Direct>,
    pub field: SettingKey,
    pub label: &'static str,
    #[serde(skip)]
    pub short_label: &'static str,
    pub group: &'static str,
    /// Which legacy projection contains the value, independent of which
    /// calculations a change invalidates.
    pub planning: bool,
    pub impact: &'static str,
    pub toggle: Option<Toggle>,
}

#[derive(serde::Serialize)]
pub struct Toggle {
    pub title: &'static str,
    pub help: &'static str,
    #[serde(skip)]
    pub read: fn(&super::ResolvedSettings) -> bool,
    #[serde(skip)]
    pub edit: fn(bool) -> crate::SettingAction,
}

/// Whole-value editors are opt-in. Lists with element-level validation
/// must remain behind their own commands, even for offline edits.
pub(crate) struct Direct {
    pub(super) schema: fn(&mut schemars::SchemaGenerator) -> schemars::Schema,
}

struct Group {
    title: &'static str,
    planning: bool,
}
const GENERAL: Group = Group {
    title: "品质与求解",
    planning: false,
};
const PROGRESS: Group = Group {
    title: "科技与产能",
    planning: false,
};
const PLANNING: Group = Group {
    title: "自动规划",
    planning: true,
};
const ESTIMATES: Group = Group {
    title: "成本估算",
    planning: false,
};

const fn field<F: SettingField>(group: Group) -> Field {
    let binding = Binding::of::<F>();
    let key = binding.1;
    Field {
        binding,
        direct: None,
        field: key,
        label: key.label,
        short_label: key.label,
        group: group.title,
        planning: group.planning,
        impact: match key.impact {
            SettingImpact::Display => "只影响显示",
            SettingImpact::Planning => "影响自动规划",
            SettingImpact::Solve => "影响求解与自动规划",
            SettingImpact::Accessibility => "影响可达性、求解与自动规划",
        },
        toggle: None,
    }
}

impl Field {
    const fn compact(mut self, label: &'static str) -> Self {
        self.short_label = label;
        self
    }
}

const fn direct<F: SettingField<Value: schemars::JsonSchema>>(group: Group) -> Field {
    editable::<F>(group, |g| g.subschema_for::<F::Value>())
}

const fn editable<F: SettingField>(
    group: Group,
    schema: fn(&mut schemars::SchemaGenerator) -> schemars::Schema,
) -> Field {
    let mut entry = field::<F>(group);
    entry.direct = Some(Direct { schema });
    entry
}

const fn toggle<F: SettingField<Value = bool>>(
    group: Group,
    title: &'static str,
    help: &'static str,
) -> Field {
    let mut entry = direct::<F>(group);
    entry.toggle = Some(Toggle {
        title,
        help,
        edit: crate::SettingAction::replace::<F>,
        read: |v| match F::DEFINITION.origin {
            super::Origin::Builtin { read, .. } => *read(&v.settings, &v.planning),
            super::Origin::Extension(default) => {
                v.extensions.value::<F>().copied().unwrap_or_else(default)
            }
        },
    });
    entry
}

/// This is also the built-in component registry. Keep each group contiguous
/// so editors can render it without building a separate index.
pub const CATALOG: &[Field] = &[
    direct::<MajorQuality>(GENERAL),
    direct::<QualityLimit>(GENERAL),
    direct::<TimeScale>(GENERAL),
    direct::<Solver>(GENERAL),
    toggle::<AllAccessible>(
        PROGRESS,
        "全部原型可用",
        "开启后绕过科技与里程碑限制，并可使用全部品质。已配置的进度会保留。",
    ),
    field::<Milestones>(PROGRESS),
    direct::<Connections>(PROGRESS),
    field::<InfiniteLevels>(PROGRESS).compact("无限科技"),
    toggle::<IgnoreProductivity>(
        PROGRESS,
        "忽略自动推算的产能加成",
        "手动设置的配方产能、采矿产能与无限科技研究次数仍然生效。",
    ),
    editable::<MiningProductivity>(PROGRESS, |_| schemars::json_schema!({"type": "number", "minimum": 0})),
    field::<RecipeProductivity>(PROGRESS),
    toggle::<PreserveExistingMechanics>(
        PLANNING,
        "保留已启用的手动机制并追加规划结果",
        "停用的配置不会在原地点重新生成。已有同配置的启用行仍可参与。关闭保留后，规划按候选重新选择。",
    ),
    toggle::<IgnoreSurfaceConditions>(
        PLANNING,
        "放宽地表条件和地格限制",
        "放宽表面属性、地砖、种植和抽水限制。地砖流体和植物也会参与可达性推算。保留当地矿藏、供暖、日照、科技依赖和机器兼容性。结果可能无法在当地建造。",
    ),
    editable::<AlternativeCount>(PLANNING, |_| schemars::json_schema!({
         "type": ["integer", "null"], "minimum": 1,
         "description": "null 允许所有合格机型。正整数将每项操作补选至指定机型数，可能漏掉可行或更优方案。合格偏好全部保留，同一机型的多个品质只占一个名额。"
    })).compact("候选机器数量"),
    field::<MachinePreferences>(PLANNING),
    direct::<ProcessFilters>(PLANNING),
    direct::<OrbitalLinks>(PLANNING),
    field::<EnumerateModules>(PLANNING),
    field::<EnumerateBeacons>(PLANNING),
    direct::<ReactorNeighbours>(ESTIMATES),
    direct::<OrbitalTransportCosts>(ESTIMATES).compact("运输与流量成本"),
];
