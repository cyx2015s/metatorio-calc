//! Physical inlet and product temperatures apply independently of heat-network grades.
use metatorio_core::{
    BoilerMechanic, Context, DualVar, GameState, IdWithQuality, LocalActivity, Temperature,
    expand::expand,
};
use metatorio_data::store::PrototypeStore;
use serde_json::{Value, json};

fn key(name: &str, t: impl Into<Temperature>) -> DualVar {
    DualVar::Fluid {
        name: name.into(),
        temperature: t.into().point(),
    }
}
fn boiler(id: &str, name: &str, start: impl Into<Temperature>, end: Option<i32>) -> BoilerMechanic {
    BoilerMechanic {
        boiler: id.into(),
        fluid: name.into(),
        temperature: Some(start.into()),
        output_temperature: end.map(Into::into),
        ..Default::default()
    }
}
fn data() -> Value {
    json!({
        "fluid":{"water":{"default_temperature":15,"max_temperature":150,"heat_capacity":"1kJ"},
                 "steam":{"default_temperature":15,"max_temperature":500,"heat_capacity":"500J"}},
        "boiler":{
            "heater":{"mode":"heat-fluid-inside","maximum_input_temperature":60,
                "fluid_box":{"filter":"water"},"energy_consumption":"100kW","energy_source":{"type":"void"}},
            "boiler":{"mode":"output-to-separate-pipe","target_temperature":250,
                "fluid_box":{},"output_fluid_box":{},"energy_consumption":"100kW","energy_source":{"type":"void"}}
        }
    })
}

#[test]
fn inside_heating_stops_at_the_lower_of_the_fluid_and_working_limits() {
    for (limit, ceiling) in [(60, 60), (300, 150)] {
        let mut d = data();
        d["boiler"]["heater"]["maximum_input_temperature"] = json!(limit);
        let store = PrototypeStore::load(&d).unwrap();
        let game = GameState::default();
        let ctx = Context::new(&store, &game);
        for end in [None, Some(ceiling)] {
            let m = LocalActivity::boiler(boiler("heater", "water", 50, end));
            let e = expand([((), &m)], &ctx);
            let [v] = e.variables.as_slice() else {
                panic!("{end:?}")
            };
            let rate = 100. / f64::from(ceiling - 50);
            assert_eq!(v.flow[&key("water", ceiling)], rate);
            assert_eq!(v.flow[&key("water", 50)], -rate);
        }
        for (start, end) in [(14, Some(50)), (ceiling, None), (50, Some(ceiling + 1))] {
            let m = LocalActivity::boiler(boiler("heater", "water", start, end));
            assert!(
                expand([((), &m)], &ctx).variables.is_empty(),
                "{start} {end:?}"
            );
        }
    }
}

#[test]
fn separate_pipe_uses_the_actual_outlet_limits_and_heat_capacity() {
    let game = GameState::default();
    for (fixed_input, fixed_output) in [
        (false, None),
        (false, Some("steam")),
        (true, Some("steam")),
        (false, Some("water")),
        (true, None),
    ] {
        let mut d = data();
        let b = &mut d["boiler"]["boiler"];
        b["maximum_input_temperature"] = json!(130);
        if fixed_input {
            b["fluid_box"]["filter"] = json!("water");
        }
        if let Some(name) = fixed_output {
            b["output_fluid_box"]["filter"] = json!(name);
        }
        let store = PrototypeStore::load(&d).unwrap();
        let ctx = Context::new(&store, &game);
        let m = LocalActivity::boiler(boiler("boiler", "water", 125, None));
        let e = expand([((), &m)], &ctx);
        if fixed_output == Some("steam") {
            // 100 kW / 125 K / 1 kJ = 0.8 in, twice as much out.
            assert_eq!(e.variables[0].flow[&key("water", 125)], -0.8);
            assert_eq!(e.variables[0].flow[&key("steam", 250)], 1.6);
        } else if fixed_input || fixed_output.is_some() {
            // A known output fluid that cannot reach the target is an invalid prototype.
            assert!(e.variables.is_empty());
        } else {
            // Dynamic same-fluid device is limited to 150, not 250 or 130.
            assert_eq!(e.variables[0].flow[&key("water", 125)], -4.);
            assert_eq!(e.variables[0].flow[&key("water", 150)], 4.);
        }
    }
}

#[test]
#[ignore = "run tests/factorio/boiler.py and set METATORIO_BOILER_RUN"]
fn verify_inlets_and_outputs_against_the_factorio_meters() {
    use std::{env, fs, path::PathBuf};
    let root = PathBuf::from(env::var_os("METATORIO_BOILER_RUN").unwrap())
        .join("main/write-data/script-output");
    let read = |file: &str| -> Value {
        serde_json::from_slice(&fs::read(root.join(file)).unwrap()).unwrap()
    };
    let store = PrototypeStore::load(&read("data-raw-dump.json")).unwrap();
    let game = GameState {
        qualities: store.quality_order().to_vec(),
        max_quality: store.quality_order().len() - 1,
        ..Default::default()
    };
    let ctx = Context::new(&store, &game);
    let cases = read("boiler.json");
    let rows = cases.as_array().unwrap();
    assert_eq!(rows.len(), 37);
    for r in rows {
        let id = format!("lab-{}", r["name"].as_str().unwrap());
        let name = format!("lab-{}", r["fluid"].as_str().unwrap());
        let quality = r["quality"].as_str().unwrap();
        let t = Temperature::new(r["start"].as_f64().unwrap()).unwrap();
        let mut m = boiler(&id, &name, t, None);
        m.boiler = IdWithQuality::new(&id, quality);
        let out = expand([((), &LocalActivity::boiler(m))], &ctx);
        let first = &r["steps"][0];
        let last = r["steps"].as_array().unwrap().last().unwrap();
        let inside = r["inside"] == true;
        let working = if inside {
            last["tin"].as_f64().unwrap() > f64::from(t)
        } else {
            last["produced"].as_f64().unwrap() > 0.
        };
        if !working {
            assert!(out.variables.is_empty(), "{id} {quality} {name} {t}");
            continue;
        }
        let [v] = out.variables.as_slice() else {
            panic!("{id} {quality} {name} {t}")
        };
        let check = |actual: f64, expected: f64| {
            assert!(
                (actual - expected).abs() <= 0.001 + 2e-6 * expected.abs(),
                "{id} {quality} {name} {t} Rust {actual} vs meter {expected}"
            )
        };
        if inside {
            // A fixed inventory is heated in place. Compare the final clamp
            // and the first tick's temperature rise, not a pipe throughput.
            let end = last["tin"].as_f64().unwrap();
            let rate = v.flow[&key(&name, Temperature::new(end).unwrap())];
            check(-v.flow[&key(&name, t)], rate);
            let start = f64::from(t);
            check(
                (start + rate * (end - start) / (60. * first["amount"].as_f64().unwrap())).min(end),
                first["tin"].as_f64().unwrap(),
            );
        } else {
            let output = key(
                last["product"].as_str().unwrap(),
                Temperature::new(last["tout"].as_f64().unwrap()).unwrap(),
            );
            check(v.flow[&output], 60. * last["produced"].as_f64().unwrap());
            check(
                v.flow[&key(&name, t)],
                60. * (last["amount"].as_f64().unwrap() - 100.),
            );
        }
    }
}
