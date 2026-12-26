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
    if metatorio_core::science::science_pack_names(store).contains(name) {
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
