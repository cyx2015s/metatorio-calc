//! Shared data returned by prototype browsers. The edit path always reads
//! EditorFacts from the pinned catalog, never from a presentation provider.
use metatorio_core::planet::TileCapabilities;
use metatorio_factorio_catalog::prototype::EditorFacts;
use serde::Serialize;

use ecs_app::App;
use metatorio_data::store::PrototypeStore;
use metatorio_games::{Capability, Service};
use std::collections::HashMap;

pub struct Browser;
impl Capability for Browser {
    const GAME: &'static str = super::ID;
    const ID: &'static str = "browse";
    type Provider = dyn Fn(Prototype<'_>) -> Result<Option<PrototypeDetail>, String> + Send + Sync;
}

pub struct Prototype<'a> {
    pub store: &'a PrototypeStore,
    pub locale: &'a HashMap<String, String>,
    pub kind: &'a str,
    pub name: &'a str,
}

#[derive(serde::Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Lookup {
    pub kind: String,
    pub name: String,
}

impl metatorio_games::Operation for Browser {
    type Document = super::Project;
    type Input = Lookup;
    fn invoke<'a>(
        document: &'a Self::Document,
        inspect: metatorio_games::Selected<'a, Self>,
        input: Lookup,
    ) -> Result<impl metatorio_games::Response + 'a, String> {
        let details = (inspect.provider)(Prototype {
            store: document.store(),
            locale: &HashMap::new(),
            kind: &input.kind,
            name: &input.name,
        })?;
        Ok(metatorio_games::present(
            document.answer(details),
            |answer| {
                let mut v = metatorio_games::ReportView::default();
                let Some(d) = answer.result() else {
                    v.notes.push("在当前目录中没有匹配的原型".into());
                    return v;
                };
                v.fact("原型类别", &d.kind);
                v.fact("内部名", &d.name);
                if !d.localized_name.is_empty() && d.localized_name != d.name {
                    v.fact("名称", &d.localized_name);
                }
                if let Some(n) = d.stack_size {
                    v.fact("堆叠数量", n);
                }
                if let Some(t) = d.energy_required {
                    v.fact("基础用时（秒）", t);
                }
                if let Some(n) = d.crafting_speed {
                    v.fact("制造速度", n);
                }
                if !d.categories.is_empty() {
                    v.fact("类别", d.categories.join(" / "));
                }
                for (title, side) in [("原料", &d.ingredients), ("期望产物", &d.results)] {
                    v.table(
                        title,
                        ["类别", "内部名", "单次", "每秒（速度 1）"],
                        side,
                        |r| {
                            [
                                r.kind.clone(),
                                r.name.clone(),
                                r.amount.to_string(),
                                r.base_rate.map_or_else(|| "—".into(), |n| n.to_string()),
                            ]
                        },
                    );
                }
                if let Some(tech) = &d.calculation.research {
                    v.fact("单份研究用时（秒）", tech.unit_seconds);
                    if !tech.prerequisites.is_empty() {
                        v.fact("前置科技", tech.prerequisites.join("、"));
                    }
                }
                v
            },
        ))
    }
}

pub fn install_service(app: &mut App) {
    app.provide::<Service>(Service::command::<Browser>(
        "原型浏览",
        "查看目录原型的属性和计算依据",
    ));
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
    pub calculation: CalculationDetail,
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
    #[serde(flatten)]
    pub editor: EditorFacts,
    /// 设备或配方允许的插件类别。未指定时不限制，显式空集不接受任何类别。
    pub allowed_module_categories: Option<Vec<String>>,
    /// 焦耳/刻（功率）；前端换算为 W。
    pub energy_usage_j: Option<f64>,
    // generator / boiler / reactor
    /// 发电效率。
    pub effectivity: Option<f64>,
    /// 最大出力（焦耳/刻）。
    pub max_power_output_j: Option<f64>,
    /// 最高/目标温度。
    pub maximum_temperature: Option<f64>,
    /// 发电机流体用量（单位/刻）。
    pub fluid_usage_per_tick: Option<f64>,
    /// 锅炉能耗（焦耳/刻）。
    pub energy_consumption_j: Option<f64>,
    /// 锅炉目标温度。
    pub target_temperature: Option<f64>,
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

#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum StatUnit {
    Number,
    Seconds,
    Watts,
    Joules,
    JoulesPerDegree,
    Percent,
    Multiplier,
    PerSecond,
    Grams,
}
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Clone, Serialize)]
pub struct CalculationStat {
    pub key: &'static str,
    pub value: f64,
    pub unit: StatUnit,
}
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Clone, Serialize)]
pub struct QualityCalculation {
    pub quality: String,
    pub stats: Vec<CalculationStat>,
}
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Clone, Default, Serialize)]
pub struct CalculationDetail {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub item_weight: Option<metatorio_data::item_weight::ItemWeight>,
    #[serde(skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub surface_properties: std::collections::BTreeMap<String, f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub research: Option<ResearchCalculation>,
    pub stats: Vec<CalculationStat>,
    pub qualities: Vec<QualityCalculation>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tile: Option<TileCapabilities>,
}
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Clone, Serialize)]
pub struct ResearchCalculation {
    pub units: Option<u64>,
    pub unit_seconds: f64,
    pub ingredients: Vec<ResearchIngredient>,
    pub prerequisites: Vec<String>,
}
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Clone, Serialize)]
pub struct ResearchIngredient {
    pub name: String,
    pub per_unit: u16,
    pub total: Option<f64>,
}
