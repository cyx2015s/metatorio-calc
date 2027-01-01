//! A tile is evidence for terrain, not a source of fluid. The technology
//! closure and production candidates must agree on the installed machinery.
use metatorio_core::{AccessibilityOptions, Accessible, Processes, build_graph};
use metatorio_data::store::PrototypeStore;
use serde_json::{Value, json};

fn fixture() -> Value {
    json!({
        "tile": {"lake": {"fluid": "water"}},
        "planet": {
            "nauvis": {
                "surface_properties": {"pressure": 10},
                "map_gen_settings": {"autoplace_settings":{"tile":{"settings":{"lake":{}}}}}
            },
            "remote": {
                "surface_properties": {"pressure": 90},
                "map_gen_settings": {"autoplace_settings":{"tile":{"settings":{"lake":{}}}}}
            }
        },
        "fluid": {"water": {"default_temperature": 15}},
        "item": {"pump-kit": {"place_result":"pump"}, "wet": {}},
        "offshore-pump":{"pump": {"pumping_speed":1,"energy_source":{"type":"void"}}},
        "recipe": {
            "kit": {"enabled":true, "results":[{"type":"item","name":"pump-kit","amount":1}]},
            "research": {"enabled":true, "ingredients":[{"type":"fluid","name":"water","amount":1}],
                "results":[{"type":"item","name":"wet","amount":1}]}
        }
    })
}

fn assert_water(store: &PrototypeStore, options: &AccessibilityOptions, expected: bool) {
    let result = build_graph(store).compute(options);
    assert_eq!(
        result.is_accessible(&Accessible::fluid("water".into())),
        expected,
        "{options:?}"
    );
    assert_eq!(result.is_item_accessible("wet"), expected);
}

#[test]
fn uninstalling_the_provider_removes_the_supply_not_the_tile() {
    let raw = fixture();
    let stock = PrototypeStore::load(&raw).unwrap();
    let empty =
        PrototypeStore::load_with(&raw, |builder| Processes::default().publish(builder)).unwrap();
    assert_eq!(Processes::choices(&stock).count(), 1);
    assert_eq!(Processes::choices(&empty).count(), 0);
    for ignore_surface_conditions in [false, true] {
        let mut options = AccessibilityOptions {
            ignore_surface_conditions,
            ..Default::default()
        };
        assert_water(&stock, &options, true);
        assert_water(&empty, &options, false);
        options
            .forced_accessible
            .insert(Accessible::fluid("water".into()));
        assert_water(&empty, &options, true);
    }
}

#[test]
fn relaxing_terrain_never_bypasses_the_device_or_its_recipe() {
    let mut raw = fixture();
    let stock = PrototypeStore::load(&raw).unwrap();
    raw["offshore-pump"]["pump"]["energy_source"] = json!({"type":"burner"});
    let unsupported = PrototypeStore::load(&raw).unwrap();
    assert_eq!(Processes::choices(&unsupported).count(), 0);
    for ignore_surface_conditions in [false, true] {
        let mut options = AccessibilityOptions {
            ignore_surface_conditions,
            ..Default::default()
        };
        assert_water(&unsupported, &options, false);
        options
            .forced_inaccessible
            .insert(Accessible::recipe("kit".into()));
        assert_water(&stock, &options, false);
        options
            .forced_accessible
            .insert(Accessible::entity("pump".into()));
        assert_water(&stock, &options, true);
    }
}

#[test]
fn one_reachable_site_must_match_both_the_device_and_its_tile() {
    let mut raw = fixture();
    raw["offshore-pump"]["pump"]["surface_conditions"] = json!([{"property":"pressure","min":50}]);
    let stock = PrototypeStore::load(&raw).unwrap();
    let mut options = AccessibilityOptions::default();
    assert_water(&stock, &options, false);
    options.ignore_surface_conditions = true;
    assert_water(&stock, &options, true);
    options.ignore_surface_conditions = false;
    assert_water(&stock, &options, false);
    options
        .forced_accessible
        .insert(Accessible::planet("remote".into()));
    assert_water(&stock, &options, true);
    raw["planet"]["remote"]["map_gen_settings"] = json!({});
    assert_water(&PrototypeStore::load(&raw).unwrap(), &options, false);
}
