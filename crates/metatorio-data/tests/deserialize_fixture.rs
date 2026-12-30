//! fixture 反序列化测试：用真实游戏 dump 的裁剪数据验证
//! 生成的组件结构体能正确反序列化（忠实层的正确性锚点）。
//!
//! fixture 由 make_fixture.py 从完整 data-raw-dump.json 裁剪生成，
//! 提交进仓库，CI 可离线运行。

mod fixtures;

use fixtures::FIXTURE;
use metatorio_data::{
    types::{EffectType, EffectTypeLimitation, EnergySource, Ingredient, Product},
    *,
};
use serde::de::DeserializeOwned;

fn decode<T: DeserializeOwned>(class: &str, name: &str) -> T {
    let source = FIXTURE
        .get(class)
        .and_then(|rows| rows.get(name))
        .unwrap_or_else(|| panic!("fixture 缺少 {class}/{name}"));
    T::deserialize(source).unwrap_or_else(|error| panic!("{class}/{name} 反序列化失败: {error}"))
}

#[test]
fn assembling_machine_has_three_roles() {
    let name = "assembling-machine-1";
    let item: ItemComponent = decode("item", name);
    assert_eq!(item.stack_size, 50);
    let recipe: RecipeComponent = decode("recipe", name);
    assert!(!recipe.ingredients.is_empty());
    assert!(matches!(recipe.results.as_slice(), [Product::Item(out)] if out.name == name));

    // 精确的字段类型是已编译组件的契约。其他组件的同名字段不能替代这里的检查。
    let machine: CraftingMachineComponent = decode("assembling-machine", name);
    let speed: f64 = machine.crafting_speed;
    let categories: Vec<String> = machine.crafting_categories;
    let slots: Option<u16> = machine.module_slots;
    let effects: Option<EffectTypeLimitation> = machine.allowed_effects;
    let receiver: Option<EffectReceiver> = machine.effect_receiver;
    assert_eq!(speed, 0.5);
    assert_eq!(categories, ["crafting", "advanced-crafting"]);
    assert_eq!(slots, None);
    let effects = effects.unwrap();
    assert!(effects[EffectType::Speed]);
    assert!(!effects[EffectType::Productivity]);
    assert!(!receiver.unwrap().uses_module_effects);
    assert!(matches!(machine.energy_source, EnergySource::Electric(_)));

    let assembly: AssemblingMachineComponent = decode("assembling-machine", name);
    let fixed_recipe: String = assembly.fixed_recipe;
    assert_eq!(fixed_recipe, "");
}

#[test]
fn furnace_shares_crafter_component() {
    let furnace: CraftingMachineComponent = decode("furnace", "stone-furnace");
    assert_eq!(furnace.crafting_speed, 1.0);
    assert_eq!(furnace.crafting_categories, ["smelting"]);
    assert!(matches!(furnace.energy_source, EnergySource::Burner(_)));
}

#[test]
fn entity_health_layer_parses_physical_fields() {
    let health: EntityWithHealthComponent = decode("assembling-machine", "assembling-machine-1");
    assert_eq!(health.max_health, 300.0);
    let entity: EntityComponent = decode("assembling-machine", "assembling-machine-1");
    assert!(entity.collision_box.is_some());
}

#[test]
fn module_is_item_subclass() {
    let module: ModuleComponent = decode("module", "speed-module");
    assert_eq!(module.category, "speed");
    assert_eq!(module.tier, 1);
    let item: ItemComponent = decode("module", "speed-module");
    assert_eq!(item.stack_size, 50);
}

#[test]
fn fluid_parses_temperature_and_heat_capacity() {
    let fluid: FluidComponent = decode("fluid", "water");
    assert_eq!(fluid.default_temperature, 15.0);
    let capacity: EnergyAmount = fluid.heat_capacity.unwrap();
    assert_eq!(capacity.amount, 2000.0, "2kJ 应转换为焦耳");
}

#[test]
fn recipe_categories_and_results_parse() {
    let recipe: RecipeComponent = decode("recipe", "iron-plate");
    assert!(
        matches!(recipe.ingredients.as_slice(), [Ingredient::Item(input)] if input.name == "iron-ore" && input.amount == 1)
    );
    assert!(matches!(recipe.results.as_slice(), [Product::Item(out)] if out.name == "iron-plate"));
    assert_eq!(recipe.categories.unwrap(), ["smelting"]);
}

#[test]
fn ignored_visual_fields_do_not_break_parsing() {
    let machine: CraftingMachineComponent = decode("assembling-machine", "assembling-machine-2");
    assert_eq!(machine.crafting_speed, 0.75);
    assert_eq!(machine.module_slots, Some(2));
}
