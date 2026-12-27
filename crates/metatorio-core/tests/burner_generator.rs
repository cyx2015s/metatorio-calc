//! Full-load generator flows. Fuel is bought by energy, but only the item
//! conversion knows the name and quality of its spent product.
use metatorio_core::{
    Context, DualVar, GameState, GeneratorMechanic, IdWithQuality, Mechanic,
    energy::validate_burner_generator, expand::expand,
};
use metatorio_data::{BurnerGeneratorComponent, store::PrototypeStore};
use serde_json::{Value, json};

fn data() -> Value {
    json!({
        // The selectable chain is linked by next. Position 1 has native
        // level 2 here, so its multiplier is 1.6 rather than 1.3.
        "quality":{"normal":{"level":0,"next":"rare"},"rare":{"level":2}},
        "item":{
            "coal":{"fuel_categories":["chemical"],"fuel_value":"1.2MJ"},
            "spent":{},
            "dirty-cell":{"fuel_categories":["chemical"],"fuel_value":"1.2MJ",
                "fuel_emissions_multiplier":3,"burnt_result":"spent"},
            "other":{"fuel_categories":["other"],"fuel_value":"1.2MJ","fuel_emissions_multiplier":2}
        },
        "burner-generator":{"unit":{
            "max_power_output":"120kW", "collision_box":[[0,0],[2,3]],
            "burner":{"type":"burner","fuel_inventory_size":1,"effectivity":2,
                "emissions_per_minute":{"pollution":60}},
            "energy_source":{"type":"electric","usage_priority":"secondary-output",
                "emissions_per_minute":{"ignored":999}}
        }}
    })
}

fn generator(quality: &str) -> GeneratorMechanic {
    GeneratorMechanic {
        generator: IdWithQuality::new("unit", quality),
        ..Default::default()
    }
}

fn component(store: &PrototypeStore) -> &BurnerGeneratorComponent {
    store.entity("unit").unwrap().component().unwrap()
}

#[test]
fn generator_matches_the_sixty_second_factorio_probe() {
    let demand = DualVar::ItemFuel {
        category: vec!["chemical".into()],
        has_burnt_result: false,
    };
    // In tests/factorio/burner the ordinary and rare machines consume 3
    // and 4.8 cells at full power, half that at a 60 kW outlet limit.
    for (quality, limit, electricity, input, emitted) in [
        ("normal", None, 7_200_000., 3_600_000., 60.),
        ("rare", None, 11_520_000., 5_760_000., 96.),
        ("normal", Some("60kW"), 3_600_000., 1_800_000., 30.),
        ("rare", Some("60kW"), 5_760_000., 2_880_000., 48.),
        // A larger outlet cannot raise the rated power.
        ("normal", Some("1MW"), 7_200_000., 3_600_000., 60.),
    ] {
        let mut d = data();
        if let Some(limit) = limit {
            d["burner-generator"]["unit"]["energy_source"]["output_flow_limit"] = json!(limit);
        }
        let store = PrototypeStore::load(&d).unwrap();
        assert_eq!(store.quality_order(), ["normal", "rare"]);
        let game = GameState {
            qualities: store.quality_order().to_vec(),
            max_quality: 1,
            ..Default::default()
        };
        let ctx = Context::new(&store, &game);
        let row = Mechanic::Generator(generator(quality));
        let columns = expand([(0, &row)], &ctx);
        let column = &columns.variables[0];
        assert_eq!(column.cost, 6.);
        assert_eq!(column.flow.len(), 3);
        for (key, expected) in [
            (DualVar::Electricity, electricity),
            (demand.clone(), -input),
            (
                DualVar::Pollution {
                    name: "pollution".into(),
                },
                emitted,
            ),
        ] {
            let observed = column.flow[&key] * 60.;
            assert!(
                (observed - expected).abs() <= expected.abs() * 4. * f64::EPSILON,
                "{quality} {limit:?} {key:?} {observed} vs {expected}"
            );
        }
    }
}

#[test]
fn conflicting_fluid_state_and_invalid_burners_never_generate_free_power() {
    let game = GameState::default();
    let store = PrototypeStore::load(&data()).unwrap();
    let ctx = Context::new(&store, &game);
    for (fluid, temp) in [("steam", None), ("", Some(15))] {
        let mut row = generator("normal");
        row.fluid = fluid.into();
        row.temperature = temp;
        assert!(
            expand([(0, &Mechanic::Generator(row))], &ctx)
                .variables
                .is_empty()
        );
    }
    for (path, value) in [
        ("/max_power_output", json!("0W")),
        ("/burner/effectivity", json!(0)),
        ("/burner/fuel_inventory_size", json!(0)),
    ] {
        let mut d = data();
        *d["burner-generator"]["unit"].pointer_mut(path).unwrap() = value;
        let store = PrototypeStore::load(&d).unwrap();
        let ctx = Context::new(&store, &game);
        assert!(validate_burner_generator(&store, component(&store)).is_err());
        let row = Mechanic::Generator(generator("normal"));
        assert!(expand([(0, &row)], &ctx).variables.is_empty());
    }
}

#[test]
fn only_matching_fuels_on_polluting_burners_require_an_emissions_choice() {
    let mut d = data();
    // Initially the dirty cell is incompatible because it leaves a residue.
    let store = PrototypeStore::load(&d).unwrap();
    validate_burner_generator(&store, component(&store)).unwrap();
    d["burner-generator"]["unit"]["burner"]["burnt_inventory_size"] = json!(1);
    let store = PrototypeStore::load(&d).unwrap();
    let err = validate_burner_generator(&store, component(&store)).unwrap_err();
    assert!(err.contains("排放倍率"));
    // No anonymous energy source is guaranteed to use the cell, even if
    // it is the only concrete fuel left.
    d["item"].as_object_mut().unwrap().remove("coal");
    let store = PrototypeStore::load(&d).unwrap();
    assert!(validate_burner_generator(&store, component(&store)).is_err());
    d["burner-generator"]["unit"]["burner"]["emissions_per_minute"]["pollution"] = json!(0);
    let store = PrototypeStore::load(&d).unwrap();
    validate_burner_generator(&store, component(&store)).unwrap();
}
