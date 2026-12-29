//! 原型的纯检视辅助：不产生前端 DTO，返回原始/基础类型。
//!
//! 供 Tauri 的浏览层（catalog/prototype_detail/suggest）与未来纯 Rust GUI
//! 复用——Rust 侧 GUI 直接读这些方法取原型信息，无需二次转换。

use metatorio_core::mechanic::MechanicKind as Kind;
use metatorio_data::store::{PrototypeGroup, PrototypeRecord, PrototypeStore, SciencePack};
use metatorio_data::{FluidComponent, ItemComponent, RecipeComponent, ResourceEntityComponent};

/// Intrinsic requirements of a conversion input. Keep these independent of
/// progress, temperature drafts, installed silos and the availability of
/// the resulting products. Those are separate expansion/planning questions.
pub(crate) fn conversion_input(
    kind: Kind,
    record: PrototypeRecord<'_>,
) -> Result<(), &'static str> {
    match kind {
        Kind::VirtualScience => record
            .component::<SciencePack>()
            .map(|_| ())
            .ok_or("不是实验室或科技使用的科研包"),
        Kind::FluidFuel | Kind::FluidHeat => {
            fluid_conversion_input(kind, record.component().ok_or("缺少流体原型")?)
        }
        _ => item_conversion_input(kind, record.component().ok_or("缺少物品原型")?),
    }
}

pub(crate) fn item_conversion_input(kind: Kind, item: &ItemComponent) -> Result<(), &'static str> {
    match kind {
        Kind::Spoil if item.spoil_ticks.unwrap_or(0) == 0 => Err("没有有效的变质时间"),
        Kind::Plant if item.plant_result.as_deref().is_none_or(str::is_empty) => {
            Err("不是可种植的种子")
        }
        Kind::ItemFuel if item.fuel_value().amount <= 0. || item.fuel_categories.is_empty() => {
            Err("需要正热值和燃料类别")
        }
        Kind::ItemLaunch if item.rocket_launch_products.is_empty() => Err("没有火箭发射产物"),
        _ => Ok(()),
    }
}

pub(crate) fn fluid_conversion_input(
    kind: Kind,
    fluid: &FluidComponent,
) -> Result<(), &'static str> {
    match kind {
        Kind::FluidFuel => metatorio_core::energy::fluid_fuel_grades(fluid).map(drop),
        Kind::FluidHeat => metatorio_core::energy::fluid_heat_grades(fluid).map(drop),
        _ => Ok(()),
    }
}

/// Catalogue tags describe the same inputs as a manual row picker.
pub fn item_tags(store: &PrototypeStore, name: &str) -> Vec<String> {
    let Some(record) = store.get(PrototypeGroup::Item, name) else {
        return Vec::new();
    };
    [
        (Kind::Spoil, "spoilable"),
        (Kind::Plant, "plantable"),
        (Kind::ItemFuel, "fuel"),
        (Kind::ItemLaunch, "launchable"),
        (Kind::VirtualScience, "science-pack"),
    ]
    .into_iter()
    .filter(|(kind, _)| conversion_input(*kind, record).is_ok())
    .map(|(_, name)| name.to_owned())
    .collect()
}

/// 物品燃料信息（燃料类别 + 热值；非燃料 → 空/None）。
pub fn item_fuel_info(store: &PrototypeStore, name: &str) -> (Vec<String>, Option<f64>) {
    let Some(item) = store
        .get(PrototypeGroup::Item, name)
        .and_then(|record| record.component::<ItemComponent>())
    else {
        return (Vec::new(), None);
    };
    (
        item.fuel_categories.clone(),
        item.fuel_value.map(|v| v.amount),
    )
}

/// 流体燃料信息（热值 >0 才有；类别为空——流体按热值视为燃料）。
pub fn fluid_fuel_info(store: &PrototypeStore, name: &str) -> (Vec<String>, Option<f64>) {
    let Some(fluid) = store
        .get(PrototypeGroup::Fluid, name)
        .and_then(|record| record.component::<FluidComponent>())
    else {
        return (Vec::new(), None);
    };
    let value = fluid.fuel_value().amount;
    (Vec::new(), if value > 0.0 { Some(value) } else { None })
}

/// 流体的机制标签：fluid-fuel（有热值可燃烧）/ fluid-heat（有比热容可提热）。
pub fn fluid_tags(store: &PrototypeStore, name: &str) -> Vec<String> {
    let Some(record) = store.get(PrototypeGroup::Fluid, name) else {
        return Vec::new();
    };
    [
        (Kind::FluidFuel, "fluid-fuel"),
        (Kind::FluidHeat, "fluid-heat"),
    ]
    .into_iter()
    .filter(|(kind, _)| conversion_input(*kind, record).is_ok())
    .map(|(_, name)| name.to_owned())
    .collect()
}

/// 配方有效类别：空数组 = 默认 `["crafting"]`，不是"任意机器都能造"。
pub fn effective_recipe_categories(recipe: &RecipeComponent) -> Vec<String> {
    recipe.effective_categories().map(str::to_owned).collect()
}

/// 资源有效类别：空 = 默认 `"basic-solid"`。
pub fn effective_resource_category(resource: &ResourceEntityComponent) -> String {
    resource.effective_category().to_owned()
}

/// A missing inlet and an inlet without compatible prototypes are distinct.
/// The names are physical choices, before applying any UI search filter.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AllowedFuels {
    Item(Vec<String>),
    Fluid(Vec<String>),
}

pub fn allowed_fuels(
    store: &PrototypeStore,
    kind: metatorio_core::mechanic::MechanicKind,
    machine: &str,
) -> Option<AllowedFuels> {
    use metatorio_core::energy::{check_burner_item, fluid_energy_bounds};
    use metatorio_core::mechanic::FuelSource;
    Some(match kind.fuel_source(store, machine)? {
        FuelSource::Item(source) => {
            let mut names: Vec<_> = store
                .query::<ItemComponent>()
                .filter(|(r, item)| {
                    r.group == PrototypeGroup::Item && check_burner_item(source, item).is_ok()
                })
                .map(|(r, _)| r.name.clone())
                .collect();
            names.sort_unstable();
            AllowedFuels::Item(names)
        }
        FuelSource::Fluid(source) => {
            let mut names: Vec<_> = store
                .query::<FluidComponent>()
                .filter(|(r, f)| {
                    r.group == PrototypeGroup::Fluid
                        && fluid_energy_bounds(source, &r.name, f)
                            .and_then(metatorio_core::Temperature::range)
                            .is_some_and(|[_, high]| {
                                source.burns_fluid() || f64::from(high) > f.default_temperature
                            })
                })
                .map(|(r, _)| r.name.clone())
                .collect();
            names.sort_unstable();
            AllowedFuels::Fluid(names)
        }
    })
}

mod editing;
mod equipment;
pub use editing::{DeviceControls, EditorFacts, EditorTarget, Inlet, fluid_temperature_range};
pub use equipment::{EQUIPMENT, Equipment, equipment};
pub use metatorio_core::modules::effective_module_slots;

/// 有效产出概率 = 独立概率 × 共享概率区间宽（与 egui normalized_output 一致）。
pub fn effective_probability(independent: f64, shared_min: f64, shared_max: f64) -> f64 {
    independent * (shared_max - shared_min)
}

/// 数字去尾零（3.000 → 3，1.500 → 1.5）。
pub fn trim_number(value: f64) -> String {
    let mut text = format!("{value:.3}");
    while text.ends_with('0') {
        text.pop();
    }
    if text.ends_with('.') {
        text.pop();
    }
    text
}

/// 表面条件文本：`property: ≥x` / `property: ≤x` / `property: x ~ y`。
pub fn surface_condition_text(condition: &metatorio_data::SurfaceCondition) -> String {
    let min = condition.min();
    let max = condition.max();
    let range = match (min, max) {
        (min, max) if min == f64::MIN && max == f64::MAX => "任意".to_string(),
        (_, max) if max == f64::MAX => format!("≥ {}", trim_number(min)),
        (min, _) if min == f64::MIN => format!("≤ {}", trim_number(max)),
        (min, max) => format!("{} ~ {}", trim_number(min), trim_number(max)),
    };
    format!("{}: {range}", condition.property)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn manual_fuels_use_the_physical_inlet_not_just_the_catalog_tags() {
        use metatorio_core::mechanic::MechanicKind::*;
        let store = PrototypeStore::load(&serde_json::json!({
            "item": {
                "stone": {"fuel_categories": ["chemical"]},
                "wood": {"fuel_categories": ["wood","chemical"],"fuel_value": "1MJ"},
                "shell": {"fuel_categories": ["chemical"],"fuel_value":"2MJ","burnt_result":"stone"},
                "cell": {"fuel_categories": ["fusion"],"fuel_value":"3MJ"}
            },
            "furnace": {
                "kiln": {"energy_source":{"type":"burner","fuel_categories":["chemical"]}},
                "electric": {"energy_source":{"type":"electric"}}
            },
            "mining-drill":{"drill":{"energy_source":{
                "type":"burner","fuel_categories":["chemical"],"burnt_inventory_size":1
            }}},
            "fusion-reactor":{"fusion":{"energy_source":{"type":"electric"},"burner":{"fuel_categories":["fusion"]}}},
            "fluid": {
                "cold": {"default_temperature":15,"max_temperature":60,"heat_capacity":"2kJ"},
                "steam": {"default_temperature":15,"max_temperature":500,"heat_capacity":"2kJ"},
                "oil": {"default_temperature":15,"fuel_value":"4MJ"}
            },
            "boiler": {
                "heat": {"energy_source":{"type":"fluid","burns_fluid":false,"minimum_input_temperature":100}},
                "fuel": {"energy_source":{"type":"fluid","burns_fluid":true,"fluid_box":{"filter":"oil"}}},
                "gap": {"energy_source":{"type":"fluid","burns_fluid":false,
                    "minimum_input_temperature":100.25,"maximum_input_temperature":100.75}}
            }
        })).unwrap();
        let pick = |kind, id: &str| allowed_fuels(&store, kind, id);
        assert_eq!(
            pick(Recipe, "kiln"),
            Some(AllowedFuels::Item(vec!["wood".into()]))
        );
        assert_eq!(
            pick(Mining, "drill"),
            Some(AllowedFuels::Item(vec!["shell".into(), "wood".into()]))
        );
        assert_eq!(
            pick(FusionReactor, "fusion"),
            Some(AllowedFuels::Item(vec!["cell".into()]))
        );
        for (id, fluid) in [("heat", "steam"), ("gap", "steam"), ("fuel", "oil")] {
            assert_eq!(
                pick(Boiler, id),
                Some(AllowedFuels::Fluid(vec![fluid.into()]))
            );
        }
        assert_eq!(pick(Recipe, "electric"), None);
        assert_eq!(pick(Generator, "kiln"), None);
        assert_eq!(pick(Mining, "kiln"), None);
    }

    #[test]
    fn trim_number_strips_trailing_zeros() {
        assert_eq!(trim_number(3.0), "3");
        assert_eq!(trim_number(1.5), "1.5");
        assert_eq!(trim_number(0.250), "0.25");
    }

    #[test]
    fn effective_resource_category_defaults_to_basic_solid() {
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
}
