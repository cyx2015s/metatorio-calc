use metatorio_core::{
    Temperature,
    context::{Context, GameState},
    dual_var::DualVar,
    energy::{FluidFuelSpec, FuelSpec, energy_source_as_flow},
};
use metatorio_data::{
    store::PrototypeStore,
    types::{Effect, EnergyAmount, EnergySource},
};
use serde_json::json;

#[test]
fn inlet_limits_keep_the_exact_closed_interval_on_both_sides_of_zero() {
    for bounds in [
        [15., 16.],
        [15f64.next_up(), 16.],
        [15., 16f64.next_down()],
        [15f64.next_up(), 16f64.next_down()],
        [-16.9, -15.5],
        [-15.9, -15.5],
        [-0.9, 0.9],
        [-0., 0.],
        [0f64.next_up(), 1f64.next_down()],
        [f64::from(i32::MAX) + 1., 1e20],
        [-1e20, f64::from(i32::MIN) - 1.],
    ] {
        assert_eq!(
            Temperature::range(bounds)
                .unwrap()
                .map(Temperature::degrees),
            bounds
        );
    }
    assert_eq!(Temperature::range([0., -1.]), None);
}

#[test]
fn unusable_explicit_fuel_never_yields_free_production() {
    let store = PrototypeStore::load(&json!({"fluid": {
        "water": {"default_temperature": 15},
        "oil": {"default_temperature": 15, "fuel_value":"1MJ"}
    }}))
    .unwrap();
    let game = GameState::default();
    let ctx = Context::new(&store, &game);
    let source: EnergySource = serde_json::from_value(json!({
        "type":"fluid", "burns_fluid":true, "scale_fluid_usage":true,
        "fluid_box":{"filter":"water"}
    }))
    .unwrap();
    for choice in ["water", "oil", "absent"] {
        let mut fulfillment = 1.;
        let flow = energy_source_as_flow(
            &ctx,
            &source,
            EnergyAmount { amount: 1000. },
            &Effect::default(),
            Some(&FuelSpec::Fluid(FluidFuelSpec {
                fuel: choice,
                temperature: Some(15.into()),
            })),
            false,
            &mut fulfillment,
        );
        assert_eq!(fulfillment, 0., "{choice}");
        assert!(flow.is_empty());
    }
}

#[test]
fn fluid_energy_sources_respect_input_limits_for_heat_and_fuel() {
    let store = PrototypeStore::load(&json!({"fluid": {"steam": {
        "default_temperature": 15, "max_temperature": 1000,
        "heat_capacity": "1kJ", "fuel_value": "1MJ"
    }}}))
    .unwrap();
    let game = GameState::default();
    let ctx = Context::new(&store, &game);
    for burns_fluid in [false, true] {
        let source: EnergySource = serde_json::from_value(json!({
            "type": "fluid", "burns_fluid": burns_fluid,
            "minimum_input_temperature": 100, "maximum_input_temperature": 500,
            "scale_fluid_usage": true
        }))
        .unwrap();
        for temperature in [99.0, 100.0, 500.0, 501.0] {
            let mut fulfillment = 1.0;
            let flow = energy_source_as_flow(
                &ctx,
                &source,
                EnergyAmount { amount: 1000.0 },
                &Effect::default(),
                Some(&FuelSpec::Fluid(FluidFuelSpec {
                    fuel: "steam",
                    temperature: Some(Temperature::new(temperature).unwrap()),
                })),
                false,
                &mut fulfillment,
            );
            if !(100.0..=500.0).contains(&temperature) {
                assert_eq!(fulfillment, 0.0);
                assert!(flow.is_empty());
            } else {
                assert_eq!(fulfillment, 1.0);
                let interval = Temperature::new(temperature).unwrap().point();
                assert!(
                    flow[&DualVar::Fluid {
                        name: "steam".into(),
                        temperature: interval
                    }] < 0.0
                );
            }
        }
    }
}

#[test]
fn explicit_fluid_pays_once_while_automatic_fuel_requires_an_energy_provider() {
    let store = PrototypeStore::load(&json!({"fluid": {
        "steam": {"default_temperature":15, "max_temperature":500,
                  "heat_capacity":"1kJ", "fuel_value":"1MJ"},
        "spent": {"default_temperature":25}
    }}))
    .unwrap();
    let game = GameState::default();
    let ctx = Context::new(&store, &game);
    let fuel = FuelSpec::Fluid(FluidFuelSpec {
        fuel: "steam",
        temperature: Some(115.into()),
    });
    let unpinned = FuelSpec::Fluid(FluidFuelSpec {
        fuel: "steam",
        temperature: None,
    });
    // 60 kW / 0.5 = 120 kW. At 100 kJ per unit the uncapped rate is
    // 1.2/s. A burner uses the fuel value (1 MJ) independently of T.
    for (burns, scale, limit, expected, load) in [
        (false, true, 0., 1.2, 1.),
        (false, true, 0.01, 0.6, 0.5),
        (false, false, 0.05, 3., 1.),
        (true, true, 0.01, 0.12, 1.),
    ] {
        let source = serde_json::from_value(json!({
            "type":"fluid", "effectivity":0.5, "burns_fluid":burns,
            "fluid_box":{"filter":"steam"}, "fluid_usage_per_tick":limit,
            "output_fluid_box":{"filter":"spent"},
            "scale_fluid_usage":scale, "spent_fluid":{"name":"spent","amount":0.25}
        }))
        .unwrap();
        let expand = |choice, fulfillment: &mut f64| {
            energy_source_as_flow(
                &ctx,
                &source,
                EnergyAmount { amount: 1000. },
                &Effect::default(),
                choice,
                false,
                fulfillment,
            )
        };
        let mut fulfillment = 1.;
        let direct = expand(Some(&fuel), &mut fulfillment);
        let input = DualVar::Fluid {
            name: "steam".into(),
            temperature: [115.into(); 2],
        };
        let spent = DualVar::Fluid {
            name: "spent".into(),
            temperature: [25.into(); 2],
        };
        assert_eq!(
            direct.len(),
            2,
            "only the input and spent fluid are materialized"
        );
        assert!((direct[&input] + expected).abs() < 1e-12);
        assert!((direct[&spent] - 0.25 * expected).abs() < 1e-12);
        assert!((fulfillment - load).abs() < 1e-12);

        let mut unpinned_load = 1.;
        let open = expand(Some(&unpinned), &mut unpinned_load);
        if burns {
            assert_eq!(open.len(), 2);
            let interval = DualVar::Fluid {
                name: "steam".into(),
                temperature: [15, 500].map(Into::into),
            };
            assert_eq!(open[&interval], direct[&input]);
            assert_eq!(open[&spent], direct[&spent]);
            assert_eq!(unpinned_load, fulfillment);
        } else {
            // At the default temperature this named fluid cannot yield
            // sensible heat. It is not the anonymous heat purchase below.
            assert_eq!(unpinned_load, 0.);
            assert!(open.is_empty());
        }

        let energy = if burns {
            DualVar::FluidFuel {
                filter: "steam".into(),
            }
        } else {
            DualVar::FluidHeat {
                filter: "steam".into(),
            }
        };
        let automatic = expand(None, &mut 1.);
        assert_eq!(automatic.len(), 1);
        assert_eq!(automatic[&energy], -120_000.);
    }
}
