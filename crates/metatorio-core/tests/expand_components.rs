//! Author rows from independent, borrowed slots. In particular these tests
//! can represent a stale or partial component set that no file enum can hold.
use metatorio_core::{
    Context, DualVar, GameState, ModuleConfig, Processes,
    expand::{
        RecipeTerms, expand_components, expand_one, instance_cost_components,
        mechanic_heating_components, port_flows_components, recipe_port_flows_components,
        solar_balance_components,
    },
    mechanic::{MechanicComponents as Row, MechanicKind as Kind},
};
use metatorio_data::store::PrototypeStore;
use serde_json::json;

// Dump power values round-trip through J/tick.
fn near(actual: f64, expected: f64) {
    assert!(
        (actual - expected).abs() <= 8. * f64::EPSILON * expected.abs().max(1.),
        "{actual} != {expected}"
    );
}

fn rejected(ctx: &Context, row: Row<'_>) {
    assert!(expand_one(0, row, ctx).is_none());
    assert!(expand_components([(0, row)], ctx).is_empty());
    assert!(port_flows_components(row, ctx).is_none());
    assert!(instance_cost_components(ctx.prototype, row).is_none());
    assert!(mechanic_heating_components(ctx, row).is_none());
    assert!(recipe_port_flows_components(row, ctx).is_none());
    assert!(RecipeTerms::from_components(row, ctx).is_none());
    assert!(solar_balance_components(ctx, row).is_none());
}

#[test]
fn recipe_with_automatic_fuel_includes_catalyst_ports_and_site_heat_once() {
    let store = PrototypeStore::load(&json!({
        "assembling-machine":{"press":{
            "crafting_speed":2,"energy_usage":"0J","energy_source":{"type":"void"},
            "collision_box":[[-1,-1],[1,1]],"heating_energy":"3kW"
        }},
        "recipe":{"stamp":{"energy_required":1,
            "ingredients":[{"type":"item","name":"die","amount":1}],
            "results":[{"type":"item","name":"die","amount":1},
                       {"type":"item","name":"foil","amount":3}]}}
    }))
    .unwrap();
    let game = GameState {
        entities_require_heating: true,
        ..Default::default()
    };
    let ctx = Context::new(&store, &game);
    let row = Row {
        kind: Kind::Recipe,
        recipe: Some(&"stamp".into()),
        machine: Some(&"press".into()),
        modules: Some(&ModuleConfig::default()),
        fuel: Some(&None),
        ..Default::default()
    };
    let missing = Row { fuel: None, ..row };
    let stale = Row {
        input: Some(&None),
        ..row
    };
    rejected(&ctx, missing);
    rejected(&ctx, stale);
    rejected(
        &ctx,
        Row {
            kind: Kind::Unsupported,
            ..row
        },
    );
    let expanded = expand_components([(9, row), (4, missing), (2, stale), (3, row)], &ctx);
    let [a, b] = expanded.variables.as_slice() else {
        panic!()
    };
    assert_eq!((a.config, b.config), (9, 3));
    assert_eq!(expand_one(9, row, &ctx).as_ref(), Some(a));
    assert_eq!(a.flow, b.flow);
    assert_eq!(a.cost, 4.);
    let die = DualVar::item("die".into());
    let foil = DualVar::item("foil".into());
    assert!(!a.flow.contains_key(&die));
    assert_eq!(a.flow[&foil], 6.);
    near(a.flow[&DualVar::heat()], -3000.);
    let (take, make) = recipe_port_flows_components(row, &ctx).unwrap();
    assert_eq!((take[&die], make[&die], make[&foil]), (-2., 2., 6.));
    near(take[&DualVar::heat()], -3000.);
    near(a.items_per_second, 10.);
    assert_eq!(port_flows_components(row, &ctx).unwrap(), [take, make]);
    assert_eq!(
        RecipeTerms::from_components(row, &ctx).unwrap().base_rate,
        2.
    );
}

#[test]
fn missing_temperature_role_never_means_automatic() {
    let store = PrototypeStore::load(&json!({
        "fluid":{"water":{"default_temperature":15,"max_temperature":150,"heat_capacity":"1kJ"}},
        "boiler":{"heater":{"mode":"heat-fluid-inside","maximum_input_temperature":65,
            "fluid_box":{"filter":"water"},"energy_consumption":"100kW","energy_source":{"type":"void"}}}
    })).unwrap();
    let game = GameState::default();
    let ctx = Context::new(&store, &game);
    let row = Row {
        kind: Kind::Boiler,
        machine: Some(&"heater".into()),
        fluid: Some(&"water".into()),
        input: Some(&None),
        output: Some(&None),
        heat: Some(&None),
        fuel: Some(&None),
        ..Default::default()
    };
    let water = |t: i32| DualVar::fluid("water".into(), [t.into(); 2]);
    let flow = &expand_components([((), row)], &ctx).variables[0].flow;
    near(flow[&water(15)], -2.);
    near(flow[&water(65)], 2.);
    for invalid in [
        Row { input: None, ..row },
        Row {
            output: None,
            ..row
        },
        Row { heat: None, ..row },
        Row { fuel: None, ..row },
    ] {
        rejected(&ctx, invalid);
    }
}

#[test]
fn accumulator_cost_and_heat_use_the_same_fraction_of_a_cell() {
    let store = PrototypeStore::load(&json!({
        "solar-panel":{"panel":{"production":"60kW","performance_at_day":1,"performance_at_night":0,
            "collision_box":[[-1.5,-1.5],[1.5,1.5]],"heating_energy":"1kW"}},
        "accumulator":{"cell":{"energy_source":{"type":"electric","buffer_capacity":"5MJ"},
            "collision_box":[[-1,-1],[1,1]],"heating_energy":"2kW"}}
    }))
    .unwrap();
    let row = Row {
        kind: Kind::Solar,
        machine: Some(&"panel".into()),
        accumulator: Some(&"cell".into()),
        ..Default::default()
    };
    assert_eq!(instance_cost_components(&store, row), Some(9.));
    for (continuous, cells, power) in [(true, 0., 60000.), (false, 0.84672, 42000.)] {
        let game = GameState {
            entities_require_heating: true,
            solar_continuous_daylight: continuous,
            ..Default::default()
        };
        let ctx = Context::new(&store, &game);
        let balance = solar_balance_components(&ctx, row).unwrap();
        let expanded = expand_components([((), row)], &ctx);
        let v = &expanded.variables[0];
        let heat = 1000. + cells * 2000.;
        near(balance.recommended_accumulators, cells);
        near(v.flow[&DualVar::electricity()], power);
        near(v.cost, 9. + cells * 4.);
        near(v.flow[&DualVar::heat()], -heat);
        assert_eq!(
            mechanic_heating_components(&ctx, row),
            Some(-v.flow[&DualVar::heat()])
        );
        rejected(
            &ctx,
            Row {
                accumulator: None,
                ..row
            },
        );
    }
}

#[test]
fn process_key_cannot_borrow_another_device() {
    let store = PrototypeStore::load(&json!({
        "tile":{"sea":{"fluid":"water"}},"fluid":{"water":{"default_temperature":15}},
        "offshore-pump":{"pump":{"pumping_speed":10,"energy_source":{"type":"void"},
            "heating_energy":"1kW","collision_box":[[-1,-1],[1,1]]}}
    }))
    .unwrap();
    let game = GameState {
        entities_require_heating: true,
        ..Default::default()
    };
    let ctx = Context::new(&store, &game);
    let (key, mode) = Processes::modes(&store)
        .find(|(_, mode)| mode.needs_tile())
        .unwrap();
    let row = Row {
        kind: Kind::Process,
        machine: mode.machine(),
        process: Some(key),
        tile: Some(&"sea".into()),
        ..Default::default()
    };
    for invalid in [
        Row {
            machine: Some(&"different".into()),
            ..row
        },
        Row { tile: None, ..row },
        Row {
            tile: Some(&"unknown".into()),
            ..row
        },
    ] {
        assert!(expand_components([((), invalid)], &ctx).is_empty());
        assert!(port_flows_components(invalid, &ctx).is_none());
    }
    rejected(
        &ctx,
        Row {
            process: None,
            ..row
        },
    );
    let ports = port_flows_components(row, &ctx).unwrap();
    let fluid = DualVar::fluid("water".into(), [15.into(); 2]);
    near(ports[0][&DualVar::heat()], -1000.);
    assert_eq!(ports[1][&fluid], 600.);
    let v = &expand_components([((), row)], &ctx).variables[0];
    assert_eq!(v.flow[&DualVar::heat()], ports[0][&DualVar::heat()]);
    assert_eq!(v.flow[&fluid], 600.);
}

#[test]
fn returned_seed_does_not_disappear_from_plant_ports_or_handling() {
    let store = PrototypeStore::load(&json!({
        "item":{"seed":{"plant_result":"tree"},"fruit":{}},
        "plant":{"tree":{"growth_ticks":120,"minable":{"results":[
            {"type":"item","name":"seed","amount":1},
            {"type":"item","name":"fruit","amount":3}
        ]}}}
    }))
    .unwrap();
    let game = GameState::default();
    let ctx = Context::new(&store, &game);
    let row = Row {
        kind: Kind::Plant,
        item: Some(&"seed".into()),
        ..Default::default()
    };
    let v = expand_one((), row, &ctx).unwrap();
    let [take, make] = port_flows_components(row, &ctx).unwrap();
    let seed = DualVar::item("seed".into());
    assert!(!v.flow.contains_key(&seed));
    near(take[&seed], -0.5);
    near(make[&seed], 0.5);
    near(make[&DualVar::item("fruit".into())], 1.5);
    near(v.items_per_second, 2.5);
}

#[test]
fn explicit_and_metered_burning_charge_the_same_physical_items() {
    use metatorio_core::Fuel;
    // A reusable fuel cell with the same burnt result cancels before
    // merging with the recipe if energy is first reduced to a net map.
    let store = PrototypeStore::load(&json!({
        "item":{"cell":{"fuel_category":"chemical","fuel_value":"600J","burnt_result":"cell"},"foil":{}},
        "assembling-machine":{"kiln":{"crafting_speed":1,"energy_usage":"600W",
            "energy_source":{"type":"burner","effectivity":1,"burnt_inventory_size":1}}},
        "recipe":{"stamp":{"energy_required":1,"results":[{"type":"item","name":"foil","amount":1}]}}
    })).unwrap();
    let game = GameState::default();
    let ctx = Context::new(&store, &game);
    let cell = DualVar::item("cell".into());
    let burner = Row {
        kind: Kind::Recipe,
        recipe: Some(&"stamp".into()),
        machine: Some(&"kiln".into()),
        modules: Some(&ModuleConfig::default()),
        fuel: Some(&None),
        ..Default::default()
    };
    let explicit = Row {
        fuel: Some(&Some(Fuel::Item {
            item: "cell".into(),
        })),
        ..burner
    };
    let source = Row {
        kind: Kind::ItemFuel,
        item: Some(&"cell".into()),
        ..Default::default()
    };

    for row in [explicit, source] {
        let v = expand_one((), row, &ctx).unwrap();
        assert!(!v.flow.contains_key(&cell));
        let [take, make] = port_flows_components(row, &ctx).unwrap();
        near(take[&cell], -1.);
        near(make[&cell], 1.);
    }
    let handling = |row| expand_one((), row, &ctx).unwrap().items_per_second;
    near(handling(explicit), 3.);
    near(handling(burner), 1.);
    near(handling(source), 2.);
}
