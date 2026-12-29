use metatorio_core::{
    Context, DualVar, FluidFuelMechanic, FluidHeatMechanic, GameState, GeneratorMechanic,
    IdWithQuality, LocalActivity, Temperature,
    energy::{FluidFuelSpec, FuelSpec, energy_source_as_flow},
    expand::expand,
};
use metatorio_data::{
    store::PrototypeStore,
    types::{Effect, EnergyAmount, EnergySource},
};
use serde_json::{Value, json};

fn fluid(name: &str, temperature: impl Into<Temperature>) -> DualVar {
    DualVar::Fluid {
        name: name.into(),
        temperature: [temperature.into(); 2],
    }
}

fn devices(
    outlet: bool,
    inherited: bool,
    specified: Option<Value>,
) -> (PrototypeStore, EnergySource) {
    let mut input = json!({
        "default_temperature":15, "max_temperature":500,
        "heat_capacity":"1kJ", "fuel_value":"100kJ"
    });
    if inherited {
        input["spent_fluid"] = json!({"name":"water","temperature":78});
    }
    let mut source = json!({
        "type":"fluid", "fluid_box":{"filter":"steam"},
        "scale_fluid_usage":true, "fluid_usage_per_tick":0.025
    });
    if outlet {
        source["output_fluid_box"] = json!({"production_type":"output"});
    }
    if let Some(spent) = specified {
        source["spent_fluid"] = spent;
    }
    let mut engine = source.clone();
    engine["type"] = json!("generator");
    engine["maximum_temperature"] = json!(115);
    engine["energy_source"] = json!({});
    let store = PrototypeStore::load(&json!({
        "fluid":{
            "steam":input,
            "water":{"default_temperature":15, "max_temperature":100},
            "coolant":{"default_temperature":-50, "max_temperature":50}
        },
        "generator":{"engine":engine}
    }))
    .unwrap();
    (store, serde_json::from_value(source).unwrap())
}

#[test]
fn generator_and_explicit_fuel_obey_the_same_outlet_and_override_rules() {
    let cold = json!({"name":"coolant","amount":0.25,"temperature":-15});
    let fractional = Temperature::new(-0.125).unwrap();
    for (outlet, inherited, specified, expected) in [
        (false, false, Some(cold.clone()), None),
        (false, true, None, None),
        (false, true, Some(cold.clone()), None),
        (true, false, None, None),
        (true, true, None, Some((fluid("water", 78), 1.5))),
        (true, true, Some(cold), Some((fluid("coolant", -15), 0.375))),
        (
            true,
            true,
            Some(json!({"name":"coolant","amount":0.25,"temperature":-0.125})),
            Some((fluid("coolant", fractional), 0.375)),
        ),
        (
            true,
            true,
            Some(json!({"name":"water"})),
            Some((fluid("water", 15), 1.5)),
        ),
        (
            true,
            true,
            Some(json!({"name":"coolant"})),
            Some((fluid("coolant", 0), 1.5)),
        ),
        (
            true,
            true,
            Some(json!({"name":"coolant","temperature":0})),
            Some((fluid("coolant", 0), 1.5)),
        ),
        (
            true,
            true,
            Some(json!({"name":"coolant","temperature":-81})),
            Some((fluid("coolant", -50), 1.5)),
        ),
        (
            true,
            true,
            Some(json!({"name":"coolant","temperature":78})),
            Some((fluid("coolant", 50), 1.5)),
        ),
        (true, true, Some(json!({"name":"coolant","amount":0})), None),
    ] {
        let (store, source) = devices(outlet, inherited, specified);
        let game = GameState::default();
        let ctx = Context::new(&store, &game);
        // 1.5 steam/s * 100 kJ per unit = 150 kW, or 2500 J/tick.
        let mut direct = energy_source_as_flow(
            &ctx,
            &source,
            EnergyAmount { amount: 2500. },
            &Effect::default(),
            Some(&FuelSpec::Fluid(FluidFuelSpec {
                fuel: "steam",
                temperature: Some(115.into()),
            })),
            false,
            &mut 1.,
        );
        let generator = LocalActivity::generator(GeneratorMechanic {
            generator: IdWithQuality::new("engine", "normal"),
            fluid: "steam".into(),
            temperature: Some(115.into()),
        });
        let mut produced = expand([(0, &generator)], &ctx)
            .variables
            .pop()
            .unwrap()
            .flow;
        assert_eq!(produced.shift_remove(&DualVar::Electricity), Some(150_000.));
        assert_eq!(direct, produced);
        assert_eq!(direct.shift_remove(&fluid("steam", 115)), Some(-1.5));
        assert_eq!(direct.len(), usize::from(expected.is_some()));
        // A downstream heat user must be able to choose the exact grade.
        // An absent outlet or override must not leave phantom breakpoints.
        let table = store.fluid_temperatures();
        assert_eq!(
            table["water"].contains(&78.into()),
            direct.contains_key(&fluid("water", 78))
        );
        assert_eq!(
            table["coolant"].contains(&(-15).into()),
            direct.contains_key(&fluid("coolant", -15))
        );
        assert_eq!(
            table["coolant"].contains(&fractional),
            direct.contains_key(&fluid("coolant", fractional))
        );
        assert_eq!(
            table["coolant"].contains(&0.into()),
            direct.contains_key(&fluid("coolant", 0))
        );
        assert!(
            !table["coolant"].contains(&(-81).into()) && !table["coolant"].contains(&78.into())
        );
        if let Some((key, rate)) = expected {
            assert_eq!(direct.get(&key), Some(&rate));
        }
    }
}

#[test]
fn generator_spent_rate_uses_consumed_volume_after_power_limiting() {
    let (store, _) = devices(true, true, None);
    let game = GameState::default();
    let ctx = Context::new(&store, &game);
    // Twice the available heat per unit of steam at the same power cap.
    let engine = LocalActivity::generator(GeneratorMechanic {
        generator: IdWithQuality::new("engine", "normal"),
        fluid: "steam".into(),
        temperature: Some(215.into()),
    });
    let flow = expand([(0, &engine)], &ctx).variables.pop().unwrap().flow;
    assert_eq!(flow[&DualVar::Electricity], 150_000.);
    assert_eq!(flow[&fluid("steam", 215)], -0.75);
    assert_eq!(flow[&fluid("water", 78)], 0.75);
}

#[test]
fn source_only_temperature_index_obeys_input_filter_outlet_and_override() {
    let base = json!({
        "fluid":{
            "water":{"default_temperature":15,"max_temperature":100},
            "steam":{"default_temperature":15, "max_temperature":500,
                     "spent_fluid":{"name":"water","temperature":64}},
            "brine":{"default_temperature":15, "max_temperature":500,
                     "spent_fluid":{"name":"water","temperature":42}}
        },
        "assembling-machine":{"washed":{
            "energy_source":{"type":"fluid","fluid_box":{},"scale_fluid_usage":true}
        }}
    });
    for (outlet, filter, specified, expected) in [
        (false, None, None, vec![15, 100]),
        (false, Some("steam"), Some(90), vec![15, 100]),
        (true, None, None, vec![15, 42, 64, 100]),
        (true, Some("steam"), None, vec![15, 64, 100]),
        (true, Some("brine"), Some(90), vec![15, 90, 100]),
        (true, None, Some(90), vec![15, 90, 100]),
    ] {
        let mut dump = base.clone();
        let source = &mut dump["assembling-machine"]["washed"]["energy_source"];
        if outlet {
            source["output_fluid_box"] = json!({"production_type":"output"});
        }
        if let Some(filter) = filter {
            source["fluid_box"]["filter"] = json!(filter);
        }
        if let Some(temp) = specified {
            source["spent_fluid"] = json!({"name":"water","temperature":temp});
        }
        let store = PrototypeStore::load(&dump).unwrap();
        assert_eq!(
            store.fluid_temperatures()["water"],
            expected
                .into_iter()
                .map(metatorio_core::Temperature::from)
                .collect::<Vec<_>>(),
            "{dump}"
        );
    }
}

#[test]
fn unassigned_fuel_and_shared_energy_conversions_do_not_mint_spent_fluid() {
    let (store, mut source) = devices(true, true, None);
    let game = GameState::default();
    let ctx = Context::new(&store, &game);
    for burn in [true, false] {
        let EnergySource::Fluid(device) = &mut source else {
            unreachable!()
        };
        device.burns_fluid = Some(burn);
        let automatic = energy_source_as_flow(
            &ctx,
            &source,
            EnergyAmount { amount: 2500. },
            &Effect::default(),
            None,
            false,
            &mut 1.,
        );
        let (key, provider) = if burn {
            (
                DualVar::FluidFuel {
                    filter: "steam".into(),
                },
                LocalActivity::fluid_fuel(FluidFuelMechanic {
                    fluid: "steam".into(),
                }),
            )
        } else {
            (
                DualVar::FluidHeat {
                    filter: "steam".into(),
                },
                LocalActivity::fluid_heat(FluidHeatMechanic {
                    fluid: "steam".into(),
                    temperature: Some(115.into()),
                }),
            )
        };
        assert_eq!(automatic.len(), 1);
        assert_eq!(automatic[&key], -150_000.);
        let provision = expand([(0, &provider)], &ctx).variables.pop().unwrap().flow;
        assert_eq!(provision.len(), 2);
        assert_eq!(provision[&key], 100_000.);
        assert!(!provision.contains_key(&fluid("water", 78)));
    }
}
