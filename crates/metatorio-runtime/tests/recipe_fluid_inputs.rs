#[cfg(feature = "highs")]
use metatorio_core::IdWithQuality;
use metatorio_core::{Context, GameState, LocalActivity, RecipeMechanic, expand::expand};
use metatorio_data::{CraftingMachineComponent, store::PrototypeStore};
#[cfg(feature = "highs")]
use metatorio_factorio_candidates::{EnumerateOptions, enumerate_all};
use serde_json::Value;
#[cfg(feature = "highs")]
use serde_json::json;

fn dump() -> Value {
    serde_json::from_str(include_str!(
        "../../metatorio-data/tests/fixtures/ammonia-fluid-smelting.json"
    ))
    .unwrap()
}

#[cfg(feature = "highs")]
#[test]
fn ammonia_fluid_smelting_enumerates_only_input_capable_machines_even_when_preferred() {
    let mut raw = dump();
    raw["item"] = json!({
        "iron-ore":{"stack_size":50},"iron-plate":{"stack_size":100},
        "coal":{"stack_size":50,"fuel_category":"chemical","fuel_value":"4MJ"}
    });
    raw["recipe"]["dry-smelting"] = json!({"categories":["smelting"],
        "ingredients":[{"type":"item","name":"iron-ore","amount":1}],
        "results":[{"type":"item","name":"iron-plate","amount":1}]
    });
    let store = PrototypeStore::load(&raw).unwrap();
    let game = GameState {
        qualities: vec!["normal".into()],
        ..Default::default()
    };
    let context = Context::new(&store, &game);
    let options = EnumerateOptions {
        heat_temperatures: Vec::new(),
        ignore_surface_conditions: false,
        alternative_count: Some(20),
        machine_preferences: [
            "stone-furnace",
            "steel-furnace",
            "electric-furnace",
            "assembling-machine-1",
        ]
        .into_iter()
        .map(IdWithQuality::from)
        .collect(),
        enumerate_modules: vec![],
        enumerate_beacons: vec![],
        quality_limit: 0,
        major_quality: 0,
        planet: None,
        surface: None,
        accessibility: None,
    };
    let candidates = enumerate_all(&store, &context, &options);
    for recipe in ["reduce-iron-chloride", "reduce-copper-chloride"] {
        let machines: Vec<_> = candidates
            .iter()
            .map(LocalActivity::components)
            .filter(|m| m.recipe.is_some_and(|r| r.id == recipe))
            .map(|m| m.machine.unwrap().id.as_str())
            .collect();
        assert_eq!(
            machines,
            ["blast-furnace"],
            "{recipe}: no input-less furnace may be enumerated"
        );
    }
    assert!(
        candidates.iter().map(LocalActivity::components).any(|m| {
            m.recipe.is_some_and(|r| r.id == "dry-smelting")
                && m.machine.unwrap().id == "stone-furnace"
        }),
        "solid-only recipes still work in stone furnaces"
    );
}

#[test]
fn imported_or_manual_invalid_machine_cannot_expand_fluid_recipe() {
    let store = PrototypeStore::load(&dump()).unwrap();
    let game = GameState {
        qualities: vec!["normal".into()],
        ..Default::default()
    };
    let context = Context::new(&store, &game);
    for (machine, valid) in [
        ("stone-furnace", false),
        ("steel-furnace", false),
        ("electric-furnace", false),
        ("assembling-machine-1", false),
        ("blast-furnace", true),
    ] {
        let mechanic = LocalActivity::recipe(RecipeMechanic {
            recipe: "reduce-iron-chloride".into(),
            machine: machine.into(),
            ..Default::default()
        });
        assert_eq!(
            !expand([(0, &mechanic)], &context).variables.is_empty(),
            valid,
            "{machine}"
        );
    }
    assert!(
        store
            .entity("assembling-machine-2")
            .unwrap()
            .component::<CraftingMachineComponent>()
            .unwrap()
            .supports_fluid_input()
    );
}
