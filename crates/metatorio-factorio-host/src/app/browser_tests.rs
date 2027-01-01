//! The host's authoring index and the optional browser should agree on the
//! same frozen catalog. Exercise the real session and provider selection.
use metatorio_data::store::PrototypeStore;
use serde_json::json;

fn store() -> PrototypeStore {
    PrototypeStore::load(&json!({
        "quality": {"normal":{"level":0,"order":"a","next":"rare"},"rare":{"level":2,"order":"b","module_speed_multiplier":4,"science_capacity_multiplier":5,"tool_durability_multiplier":8}},
        "item": {"red":{"science_capacity":2},"ore":{}},
        "technology": {"test-tech":{"unit":{"count":10,"time":5,"ingredients":[["red",2]]}}},
        "planet": {"test-planet":{"surface_properties":{"gravity":10}}},
        "fluid": {"water":{"default_temperature":15}},
        "tile": {"water":{"fluid":"water"},"land":{},"lava":{"destroys_dropped_items":true},"empty-space":{},"bad":{"fluid":"missing"}},
        "offshore-pump": {"pump":{"pumping_speed":0.5}},
        "resource": {"ore-node":{"minable":{"mining_time":2,"result":"ore","count":2,"required_fluid":"water","fluid_amount":10}}},
        "recipe": {"ore":{"energy_required":2,"ingredients":[{"type":"item","name":"ore","amount":3}],"results":[{"type":"item","name":"red","amount":4,"probability":0.5}]}}
    })).unwrap()
}

#[test]
fn tile_metadata_and_detail_lookup_share_the_same_capabilities() {
    let store = store();
    let index = crate::app::catalog_index_from_store(&store, &std::collections::HashMap::new());
    let tiles: Vec<_> = index.iter().filter(|entry| entry.kind == "tile").collect();
    assert_eq!(
        tiles
            .iter()
            .filter(|entry| entry.tile.as_ref().unwrap().fluid.is_some())
            .count(),
        1
    );
    assert_eq!(
        tiles
            .iter()
            .filter(|entry| entry.tile.as_ref().unwrap().destroys_dropped_items)
            .count(),
        2
    );
    let state = crate::app::FactorioEditor::default();
    state
        .runtime
        .lock()
        .unwrap()
        .install_context("test".into(), store)
        .unwrap();
    for (name, fluid, destroy) in [
        ("water", Some("water"), false),
        ("land", None, false),
        ("lava", None, true),
        ("empty-space", None, true),
        ("bad", None, false),
    ] {
        let detail =
            crate::app::prototype_detail(&state, "test".into(), "tile".into(), name.into(), None)
                .unwrap()
                .unwrap();
        let entry = tiles.iter().find(|entry| entry.name == name).unwrap();
        for tile in [
            entry.tile.as_ref().unwrap(),
            detail.calculation.tile.as_ref().unwrap(),
        ] {
            assert_eq!(tile.fluid.as_deref(), fluid, "{name}");
            assert_eq!(tile.destroys_dropped_items, destroy, "{name}");
        }
    }
    let fluid =
        crate::app::prototype_detail(&state, "test".into(), "fluid".into(), "water".into(), None)
            .unwrap()
            .unwrap();
    assert_eq!(
        fluid
            .calculation
            .stats
            .iter()
            .find(|s| s.key == "heat-capacity")
            .unwrap()
            .value,
        1000.0
    );
    let pump = crate::app::prototype_detail(
        &state,
        "test".into(),
        "offshore-pump".into(),
        "pump".into(),
        None,
    )
    .unwrap()
    .unwrap();
    assert_eq!(
        pump.calculation
            .stats
            .iter()
            .find(|s| s.key == "pumping-rate")
            .unwrap()
            .value,
        30.0
    );
}
#[test]
fn recipe_rows_distinguish_expected_quantities_from_baseline_rates() {
    let state = crate::app::FactorioEditor::default();
    state
        .runtime
        .lock()
        .unwrap()
        .install_context("test".into(), store())
        .unwrap();
    let detail =
        crate::app::prototype_detail(&state, "test".into(), "recipe".into(), "ore".into(), None)
            .unwrap()
            .unwrap();
    assert_eq!(detail.ingredients[0].base_rate, Some(1.5));
    assert_eq!(detail.results[0].amount, 2.0);
    assert_eq!(detail.results[0].base_rate, Some(1.0));
    assert_eq!(detail.results[0].probability, 0.5);
    let resource = crate::app::prototype_detail(
        &state,
        "test".into(),
        "resource".into(),
        "ore-node".into(),
        None,
    )
    .unwrap()
    .unwrap();
    assert_eq!(resource.ingredients[0].name, "water");
    assert_eq!(resource.ingredients[0].amount, 1.0);
    assert_eq!(resource.ingredients[0].base_rate, Some(0.5));
    assert_eq!(resource.results[0].base_rate, Some(1.0));
    let tech = crate::app::prototype_detail(
        &state,
        "test".into(),
        "technology".into(),
        "test-tech".into(),
        None,
    )
    .unwrap()
    .unwrap()
    .calculation
    .research
    .unwrap();
    assert_eq!(tech.units, Some(10));
    assert_eq!(tech.ingredients[0].total, Some(20.0));
    let planet = crate::app::prototype_detail(
        &state,
        "test".into(),
        "planet".into(),
        "test-planet".into(),
        None,
    )
    .unwrap()
    .unwrap();
    assert_eq!(planet.calculation.surface_properties["gravity"], 10.0);
}
