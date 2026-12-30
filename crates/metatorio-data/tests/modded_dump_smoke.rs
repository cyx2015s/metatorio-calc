//! 在同一个测试进程中比较原版和 SE/K2 导出的真实目录。

#[path = "../../../tests/support/factorio.rs"]
mod factorio;

use factorio::VANILLA;
use metatorio_data::{
    AssemblingMachineComponent, CraftingMachineComponent, FurnaceComponent, ItemComponent,
    RecipeComponent,
    crafting::{FluidSlotError, RecipeMismatch},
    item_weight::WeightSource,
    store::{PrototypeGroup, PrototypeStore},
};
use serde_json::json;
use std::sync::LazyLock;

static MODDED: LazyLock<PrototypeStore> =
    LazyLock::new(|| factorio::load("data-raw-dump-heavily-modded.json").store);

#[test]
fn recipe_quality_selection_matches_factorio_defaults_and_overrides() {
    let selectable = |store: &PrototypeStore, name: &str| {
        let record = store.get(PrototypeGroup::Recipe, name).unwrap();
        record.can_set_recipe_quality(record.component_required::<RecipeComponent>())
    };
    assert!(selectable(&VANILLA, "iron-plate"));
    assert!(!selectable(&VANILLA, "sulfur")); // Only fluid ingredients.
    assert!(selectable(&VANILLA, "parameter-0")); // No ingredients.

    // Variants measured in tests/factorio/quality.py on Factorio 2.1.28.
    let zero = json!({"type":"item","name":"iron-ore","amount":1,"quality_change":0});
    let bounded = json!({"type":"item","name":"copper-ore","amount":1,"quality_min":"normal"});
    let variants = PrototypeStore::load(&json!({"recipe":{
        "zero":{"ingredients":[zero]},
        "min":{"ingredients":[bounded]},
        "max":{"ingredients":[{"type":"item","name":"iron-ore","amount":1,"quality_max":"rare"}]},
        "shift":{"ingredients":[{"type":"item","name":"iron-ore","amount":1,"quality_change":1}]},
        "mixed":{"ingredients":[bounded,zero]},
        "disabled":{"ingredients":[zero],"can_set_quality":false},
        "enabled":{"ingredients":[bounded],"can_set_quality":true}
    }}))
    .unwrap();
    for (name, expected) in [
        ("zero", true),
        ("min", false),
        ("max", false),
        ("shift", false),
        ("mixed", true),
        ("disabled", false),
        ("enabled", true),
    ] {
        assert_eq!(selectable(&variants, name), expected, "{name}");
    }
}

#[test]
fn heavily_modded_dump_loads_all_concerned_prototypes() {
    let store = &*MODDED;
    let name = "se-kr-fertilizer-with-nutrients";
    let recipe = store
        .get(PrototypeGroup::Recipe, name)
        .unwrap()
        .component::<RecipeComponent>()
        .unwrap();
    let plant = store.entity("chemical-plant").unwrap();
    assert!(matches!(
        plant.recipe_machine(name, recipe),
        Err(RecipeMismatch::InputSlots(FluidSlotError::Capacity {
            required: 3,
            available: 2,
        }))
    ));

    assert!(store.entity("assembling-machine-1").is_some());
    assert!(store.entity("se-delivery-cannon").is_some());
    assert!(store.entity("kr-advanced-splitter").is_some());
    assert_eq!(store.groups().map(|(_, n)| n).sum::<usize>(), store.len());

    // 两份目录里同名的石炉属于不同子类，仍共享制造能力。
    let original = VANILLA.entity("stone-furnace").unwrap();
    let modified = store.entity("stone-furnace").unwrap();
    assert!(original.is_exact::<FurnaceComponent>());
    assert!(modified.is_exact::<AssemblingMachineComponent>());
    for machine in [original, modified] {
        assert!(machine.component::<CraftingMachineComponent>().is_some());
    }
}

#[test]
fn full_assets_have_finite_cached_weights_for_every_item() {
    // 原版 1 矿 → 1 板，模组 20 矿 → 15 板。矿石重 2 kg，按 50% 计重，
    // 火箭载重 1 t，每组 100 板，两种配方分别能装满 10 组和 7 组。
    for (store, stacks) in [(&*VANILLA, 10.0), (&*MODDED, 7.0)] {
        let plate = store.item_weight("iron-plate").unwrap();
        assert!(matches!(plate.source, WeightSource::Recipe));
        assert_eq!(plate.recipe.as_deref(), Some("iron-plate"));
        assert!(
            (plate.weight - 10_000.0 / stacks).abs() < 1.0 / 65536.0,
            "{plate:?}"
        );

        for record in store.group(PrototypeGroup::Item) {
            let result = store.item_weight(&record.name).unwrap();
            assert!(
                result.weight.is_finite() && result.weight >= 0.0,
                "{}: {result:?}",
                record.name
            );
            if let Some(explicit) = record.component_required::<ItemComponent>().weight {
                assert!(
                    matches!(result.source, WeightSource::Explicit),
                    "{}",
                    record.name
                );
                assert_eq!(result.weight, (explicit * 65536.0).floor() / 65536.0);
            }
        }
    }
}
