//! Inlet, electrical outlet and exhaust are measured separately. The reference
//! rates below come from the isolated Factorio 2.1.28 generator probe.
use metatorio_core::{
    Context, DualVar, GameState, GeneratorMechanic, IdWithQuality, LocalActivity, expand::expand,
};
use metatorio_data::store::PrototypeStore;
use serde_json::{Value, json};

fn engine(burns: bool) -> Value {
    json!({
        "fluid":{
            "feed":{"default_temperature":25,"max_temperature":500,
                "fuel_value":"50kJ","heat_capacity":"1kJ","emissions_multiplier":2.5},
            "waste":{"default_temperature":15}
        },
        "quality":{"normal":{"level":0,"next":"rare"},"rare":{"level":2}},
        "generator":{"engine":{
            "fluid_box":{"filter":"feed"},"fluid_usage_per_tick":1,
            "effectivity":1,"scale_fluid_usage":true,"burns_fluid":burns,
            "maximum_temperature":125,"max_power_output":"2MW",
            "energy_source":{"type":"electric","usage_priority":"secondary-output",
                "emissions_per_minute":{"smog":60}},
            "output_fluid_box":{"filter":"waste"},"spent_fluid":{"name":"waste","amount":0.5},
            "collision_box":[[0,0],[1,1]]
        }}
    })
}

fn check(dump: &Value, temp: i32, [input, watts, wasted, emissions]: [f64; 4]) {
    let store = PrototypeStore::load(dump).unwrap();
    let game = GameState {
        qualities: store.quality_order().to_vec(),
        max_quality: 1,
        ..Default::default()
    };
    let ctx = Context::new(&store, &game);
    let fluid = |name: &str, t: i32| DualVar::Fluid {
        name: name.to_owned(),
        temperature: [t.into(); 2],
    };
    for (quality, scale) in [("normal", 1.), ("rare", 1.6)] {
        let row = LocalActivity::generator(GeneratorMechanic {
            generator: IdWithQuality::new("engine", quality),
            fluid: "feed".into(),
            temperature: Some(temp.into()),
        });
        let cols = expand([((), &row)], &ctx);
        let mut actual = cols
            .variables
            .into_iter()
            .next()
            .map(|v| v.flow)
            .unwrap_or_default();
        for (k, v) in [
            (fluid("feed", temp), -input),
            (DualVar::Electricity, watts),
            (fluid("waste", 15), wasted),
            (
                DualVar::Pollution {
                    name: "smog".into(),
                },
                emissions / 60.,
            ),
        ] {
            let observed = actual.shift_remove(&k).unwrap_or_default();
            let expected = v * scale;
            assert!(
                (expected - observed).abs() < 1e-9 * f64::max(1., expected.abs()),
                "{quality} {temp}°C {k:?} observed {observed}, expected {expected}"
            );
        }
        assert!(actual.is_empty(), "{actual:?}");
    }
}

#[test]
fn an_outlet_limit_throttles_the_rotor_after_the_power_cap() {
    for burns in [true, false] {
        let mut d = engine(burns);
        // At 75°C each unit has 50kJ in either mode. The natural 3 MW
        // exceeds the rated 2 MW. A 1 MW outlet halves the running time.
        check(&d, 75, [40., 2e6, 20., 150.]);
        d["generator"]["engine"]["energy_source"]["output_flow_limit"] = json!("1MW");
        check(&d, 75, [20., 1e6, 10., 75.]);
        d["generator"]["engine"]["scale_fluid_usage"] = json!(false);
        check(&d, 75, [30., 1e6, 15., 75.]);
        d["fluid"]["feed"]["fuel_value"] = json!("10kJ");
        check(&d, 35, [60., 600000., 30., 45.]);
        d["generator"]["engine"]["energy_source"]["output_flow_limit"] = json!("0W");
        check(&d, 35, [0.; 4]);
    }
}

#[test]
fn a_destroyed_inert_fluid_yields_no_power_spent_product_or_active_emissions() {
    for burns in [false, true] {
        let mut d = engine(burns);
        d["fluid"]["feed"]["fuel_value"] = json!("0J");
        check(&d, 25, [60., 0., 0., 0.]);
        d["generator"]["engine"]["destroy_non_fuel_fluid"] = json!(false);
        check(&d, 25, [0.; 4]);
    }
}

#[test]
fn explicit_and_derived_ratings_set_the_emissions_reference() {
    let mut d = engine(false);
    d["generator"]["engine"]["max_power_output"] = json!("9MW");
    // 225°C is above the temperature used to derive the *default* rating.
    check(&d, 225, [45., 9e6, 22.5, 150.]);
    d["generator"]["engine"]
        .as_object_mut()
        .unwrap()
        .remove("max_power_output");
    check(&d, 225, [30., 6e6, 15., 150.]);
    check(&d, 75, [60., 3e6, 30., 75.]);
    d["generator"]["engine"]["maximum_temperature"] = json!(225);
    d["fluid"]["feed"]["max_temperature"] = json!(125);
    check(&d, 35, [60., 600000., 30., 15.]);

    let mut d = engine(true);
    d["generator"]["engine"]["effectivity"] = json!(0.5);
    check(&d, 25, [60., 1.5e6, 30., 112.5]);
    d["generator"]["engine"]
        .as_object_mut()
        .unwrap()
        .remove("max_power_output");
    check(&d, 25, [60., 1.5e6, 30., 150.]);
}

/// Cross-check the actual game dump against the same meters as generator.py.
/// The energy source emits while working. Passive cloud pulses that occur
/// even at rest are checked separately by the game harness.
#[test]
#[ignore = "run tests/factorio/generator.py and set METATORIO_GENERATOR_RUN"]
fn expanded_columns_match_the_game_meters() {
    use std::{env, fs, path::PathBuf};
    let root = PathBuf::from(env::var_os("METATORIO_GENERATOR_RUN").unwrap())
        .join("write-data/script-output");
    let read = |name: &str| -> Value {
        serde_json::from_slice(&fs::read(root.join(name)).unwrap()).unwrap()
    };
    let run = read("generator.json");
    let store = PrototypeStore::load(&read("data-raw-dump.json")).unwrap();
    let game = GameState {
        qualities: store.quality_order().to_vec(),
        max_quality: store.quality_order().len() - 1,
        ..Default::default()
    };
    let ctx = Context::new(&store, &game);
    let seconds = run["ticks"].as_f64().unwrap() / 60.;
    let rows = run["rows"].as_object().unwrap();
    assert_eq!(rows.len(), 116);
    for (label, r) in rows {
        let (id, quality) = label.rsplit_once('-').unwrap();
        let name = r["first"]["fluid"].as_str().unwrap();
        let t =
            metatorio_core::Temperature::new(r["first"]["temperature"].as_f64().unwrap()).unwrap();
        let mechanic = LocalActivity::generator(GeneratorMechanic {
            generator: IdWithQuality::new(id, quality),
            fluid: name.into(),
            temperature: Some(t),
        });
        let output = expand([((), &mechanic)], &ctx);
        let [column] = output.variables.as_slice() else {
            panic!("{label}")
        };
        let rate = |key: &str| {
            (r["last"][key].as_f64().unwrap() - r["first"][key].as_f64().unwrap()) / seconds
        };
        let mut actual = column.flow.clone();
        if rate("output") > 0. {
            let name = r["last"]["outlet"].as_str().unwrap();
            let grade =
                metatorio_core::Temperature::new(r["last"]["spent_temperature"].as_f64().unwrap())
                    .unwrap();
            assert!(
                store.fluid_temperatures()[name].contains(&grade),
                "{label} {grade}"
            );
            let key = DualVar::Fluid {
                name: name.to_owned(),
                temperature: grade.point(),
            };
            let value = actual.shift_remove(&key).unwrap_or_default();
            let expected = rate("output");
            assert!(
                (value - expected).abs() <= 1e-8 + 1e-6 * expected.abs(),
                "{label} {key:?} Rust {value} vs meter {expected}"
            );
        }
        for (key, expected) in [
            (
                DualVar::Fluid {
                    name: name.into(),
                    temperature: t.point(),
                },
                rate("remaining") - rate("fed"),
            ),
            (DualVar::Electricity, rate("delivered") + rate("buffer")),
            (
                DualVar::Pollution {
                    name: "pollution".into(),
                },
                rate("pollution"),
            ),
        ] {
            let measured = actual.shift_remove(&key).unwrap_or_default();
            assert!(
                (measured - expected).abs() <= 1e-8 + 1e-6 * expected.abs(),
                "{label} {key:?} Rust {measured} vs meter {expected}"
            );
        }
        assert!(actual.is_empty(), "{label} {actual:?}");
    }
}
