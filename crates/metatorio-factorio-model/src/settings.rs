//! User policy resolved by the caller for a single job. No World or
//! knowledge of defaults, overrides, file versions or plugin host required.
use metatorio_core::{IdWithQuality, ModuleConfig};
use metatorio_solver::LpSolver;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy)]
pub struct FactoryRules<'a> {
    pub planning: &'a PlanningPreferences,
    pub major_quality: &'a str,
    pub costs: OrbitalTransportCosts,
    pub solver: LpSolver,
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
impl OrbitalTransportCosts {
    pub fn handling(&self) -> metatorio_core::expand::HandlingPrices {
        metatorio_core::expand::HandlingPrices {
            kilograms: self.rocket_export_per_kg,
            stacks: self.orbital_drop_per_stack,
            spoilage: self.orbital_drop_spoil_penalty,
        }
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
