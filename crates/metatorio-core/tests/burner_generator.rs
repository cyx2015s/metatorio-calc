//! Full-load generator flows. Fuel is bought by energy, but only the item
//! conversion knows the name and quality of its spent product.
use metatorio_core::{
    Context, DualVar, GameState, GeneratorMechanic, IdWithQuality, ItemFuelMechanic, LocalActivity,
    energy::{burner_item, validate_burner_generator},
    expand::expand,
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
        category: ["chemical"].into(),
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
        let row = LocalActivity::generator(generator(quality));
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
        row.temperature = temp.map(Into::into);
        assert!(
            expand([(0, &LocalActivity::generator(row))], &ctx)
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
        assert!(validate_burner_generator(component(&store)).is_err());
        let row = LocalActivity::generator(generator("normal"));
        assert!(expand([(0, &row)], &ctx).variables.is_empty());
    }
}

#[test]
fn catalog_multipliers_preserve_generator_load_and_the_actual_spent_item() {
    for (ash_slot, coal, emitted) in [
        (false, true, 60.),
        (true, true, 60.),
        (true, false, 60.),
        (true, false, 0.),
    ] {
        let mut d = data();
        if !coal {
            d["item"].as_object_mut().unwrap().remove("coal");
        }
        let burner = &mut d["burner-generator"]["unit"]["burner"];
        burner["fuel_categories"] = json!(["chemical", "biomass"]);
        burner["burnt_inventory_size"] = json!(u32::from(ash_slot));
        burner["emissions_per_minute"]["pollution"] = json!(emitted);
        let store = PrototypeStore::load(&d).unwrap();
        let source = &component(&store).burner;
        assert_eq!(burner_item(&store, source, "dirty-cell").is_ok(), ash_slot);
        assert!(burner_item(&store, source, "other").is_err());

        let game = GameState {
            qualities: store.quality_order().to_vec(),
            max_quality: 1,
            ..Default::default()
        };
        let rare = |id| DualVar::Item(IdWithQuality::new(id, "rare"));
        let cell = LocalActivity::item_fuel(ItemFuelMechanic {
            item: IdWithQuality::new("dirty-cell", "rare"),
        });
        let unit = LocalActivity::generator(generator("rare"));
        let expansion = expand([(0, &unit), (1, &cell)], &Context::new(&store, &game));
        assert_eq!(expansion.variables.len(), 2);
        let load = &expansion.variables[0].flow;
        let supply = &expansion.variables[1].flow;
        // No fuel has been assigned yet. Even the sole available item cannot
        // alter nominal emissions: an abstract import is still possible.
        assert!((load[&DualVar::Electricity] - 192_000.).abs() < 1e-8);
        let demand = DualVar::ItemFuel {
            category: ["biomass", "chemical"].into(),
            has_burnt_result: ash_slot,
        };
        assert!((load[&demand] + 96_000.).abs() < 1e-8);
        let air = DualVar::Pollution {
            name: "pollution".into(),
        };
        assert!((load.get(&air).copied().unwrap_or_default() - emitted * 1.6 / 60.).abs() < 1e-12);
        assert!(!supply.contains_key(&air));
        assert_eq!(supply[&rare("dirty-cell")], -1.);
        assert_eq!(supply[&rare("spent")], 1.);
        let energy = DualVar::ItemFuelSupply {
            category: ["chemical"].into(),
            has_burnt_result: true,
        };
        assert_eq!(supply[&energy], 1_200_000.);
        assert_eq!(energy.supplies_burner(&demand), ash_slot);
    }
}
