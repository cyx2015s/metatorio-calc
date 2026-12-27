//! 原型的纯检视辅助：不产生前端 DTO，返回原始/基础类型。
//!
//! 供 Tauri 的浏览层（catalog/prototype_detail/suggest）与未来纯 Rust GUI
//! 复用——Rust 侧 GUI 直接读这些方法取原型信息，无需二次转换。

use metatorio_data::store::{PrototypeGroup, PrototypeStore};
use metatorio_data::{FluidComponent, ItemComponent, RecipeComponent, ResourceEntityComponent};

/// 物品的机制标签（伪类别，供前端按机制过滤选择器）：
/// spoilable / plantable / fuel / launchable。
pub fn item_tags(store: &PrototypeStore, name: &str) -> Vec<String> {
    let Some(record) = store.get(PrototypeGroup::Item, name) else {
        return Vec::new();
    };
    let Some(item) = record.component::<ItemComponent>() else {
        return Vec::new();
    };
    let mut tags = Vec::new();
    if item
        .spoil_result
        .as_deref()
        .is_some_and(|result| !result.is_empty())
        || item.spoil_ticks.is_some()
    {
        tags.push("spoilable".to_string());
    }
    if item
        .plant_result
        .as_deref()
        .is_some_and(|result| !result.is_empty())
    {
        tags.push("plantable".to_string());
    }
    if !item.fuel_categories.is_empty() || item.fuel_value.is_some() {
        tags.push("fuel".to_string());
    }
    if !item.rocket_launch_products.is_empty() {
        tags.push("launchable".to_string());
    }
    if store.is_science_pack(name) {
        tags.push("science-pack".to_string());
    }
    tags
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
    let Some(fluid) = record.component::<FluidComponent>() else {
        return Vec::new();
    };
    let mut tags = Vec::new();
    if fluid.fuel_value().amount > 0.0 {
        tags.push("fluid-fuel".to_string());
    }
    if fluid.heat_capacity().amount > 0.0 {
        tags.push("fluid-heat".to_string());
    }
    tags
}

/// 配方有效类别：空数组 = 默认 `["crafting"]`，不是"任意机器都能造"。
pub fn effective_recipe_categories(recipe: &RecipeComponent) -> Vec<String> {
    recipe.effective_categories().map(str::to_owned).collect()
}

/// 资源有效类别：空 = 默认 `"basic-solid"`。
pub fn effective_resource_category(resource: &ResourceEntityComponent) -> String {
    resource.effective_category().to_owned()
}

#[derive(Clone, Copy)]
pub enum ModuleTarget {
    Crafting,
    Drill,
    Beacon,
}

/// Shared manual picker. Keep the machine, recipe and module effect
/// restrictions in the same domain as automatic candidate enumeration.
pub fn allowed_modules(
    store: &PrototypeStore,
    target: ModuleTarget,
    machine: &str,
    recipe: Option<&str>,
) -> Vec<String> {
    use metatorio_core::modules::ModuleHost;
    let Some(record) = store.entity(machine) else {
        return Vec::new();
    };
    let host = match target {
        ModuleTarget::Crafting => {
            let recipe = recipe.and_then(|name| {
                store
                    .get(PrototypeGroup::Recipe, name)?
                    .component::<RecipeComponent>()
            });
            record.component().map(|m| ModuleHost::Crafting(m, recipe))
        }
        ModuleTarget::Drill => record.component().map(ModuleHost::Drill),
        ModuleTarget::Beacon => record.component().map(ModuleHost::Beacon),
    };
    let Some(host) = host.filter(|host| host.receiver().is_none_or(|r| r.uses_module_effects))
    else {
        return Vec::new();
    };
    let mut modules = store
        .group(PrototypeGroup::Item)
        .filter(|item| item.component().is_some_and(|module| host.accepts(module)))
        .map(|item| item.name.clone())
        .collect::<Vec<_>>();
    modules.sort();
    modules
}

/// A missing inlet and an inlet without compatible prototypes are distinct.
/// The names are physical choices, before applying any UI search filter.
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
#[serde(tag = "kind", content = "names", rename_all = "kebab-case")]
pub enum AllowedFuels {
    Item(Vec<String>),
    Fluid(Vec<String>),
}

pub fn allowed_fuels(
    store: &PrototypeStore,
    kind: metatorio_core::mechanic::MechanicKind,
    machine: &str,
) -> Option<AllowedFuels> {
    use metatorio_core::energy::{burner_item, fluid_energy_bounds, integer_temperature_range};
    use metatorio_core::mechanic::FuelSource;
    Some(match kind.fuel_source(store, machine)? {
        FuelSource::Item(source) => {
            let mut names: Vec<_> = store
                .group(PrototypeGroup::Item)
                .filter(|item| burner_item(store, source, &item.name).is_ok())
                .map(|item| item.name.clone())
                .collect();
            names.sort_unstable();
            AllowedFuels::Item(names)
        }
        FuelSource::Fluid(source) => {
            let mut names: Vec<_> = store
                .group(PrototypeGroup::Fluid)
                .filter(|fluid| {
                    fluid.component::<FluidComponent>().is_some_and(|f| {
                        fluid_energy_bounds(source, &fluid.name, f)
                            .and_then(integer_temperature_range)
                            .is_some_and(|[_, high]| {
                                source.burns_fluid() || f64::from(high) > f.default_temperature
                            })
                    })
                })
                .map(|fluid| fluid.name.clone())
                .collect();
            names.sort_unstable();
            AllowedFuels::Fluid(names)
        }
    })
}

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
        for (id, fluid) in [("heat", "steam"), ("fuel", "oil")] {
            assert_eq!(
                pick(Boiler, id),
                Some(AllowedFuels::Fluid(vec![fluid.into()]))
            );
        }
        assert_eq!(pick(Boiler, "gap"), Some(AllowedFuels::Fluid(vec![])));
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
