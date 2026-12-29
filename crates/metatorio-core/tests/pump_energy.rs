//! Tile fluid, full-load electricity and surface heating are independent.
//! The SE example is the normal-quality pump's real size, rate and power.
use metatorio_core::{Context, DualVar, GameState, IdWithQuality, LocalActivity, expand::expand};
use metatorio_data::store::PrototypeStore;
use serde_json::{Value, json};

fn data() -> Value {
    json!({
        "quality":{"normal":{"level":0,"next":"rare"},"rare":{"level":2}},
        "tile":{"deepwater":{"fluid":"water"},"sludge":{"fluid":"brine"},"soil":{}},
        "fluid":{"water":{"default_temperature":15},"brine":{"default_temperature":42}},
        "offshore-pump":{"pump":{
            "pumping_speed":20,"collision_box":[[-0.6,-1.05],[0.6,0.3]],
            "energy_usage":"50kW","energy_source":{"type":"electric","usage_priority":"secondary-input"}
        }}
    })
}

fn row(tile: &str, quality: &str) -> LocalActivity {
    LocalActivity::from(metatorio_core::process::offshore::Choice {
        tile: tile.into(),
        machine: IdWithQuality::new("pump", quality),
    })
}

fn fluid(name: &str, t: i32) -> DualVar {
    DualVar::Fluid {
        name: name.into(),
        temperature: [t.into(); 2],
    }
}
fn pollutant(name: &str) -> DualVar {
    DualVar::Pollution { name: name.into() }
}

fn close(actual: f64, expected: f64) {
    assert!(
        (actual - expected).abs() < expected.abs().max(1.) * 1e-12,
        "{actual} vs {expected}"
    );
}

#[test]
fn electric_and_void_pumps_draw_different_power_on_the_same_tile() {
    for (source, watts) in [
        (
            data()["offshore-pump"]["pump"]["energy_source"].clone(),
            50_000.,
        ),
        (json!({"type":"electric","drain":"0W"}), 50_000.),
        (json!({"type":"electric","drain":"1kW"}), 51_000.),
        // Vanilla declares 60 kW even though this machine has a void energy source.
        (json!({"type":"void"}), 0.),
    ] {
        let mut raw = data();
        if watts == 0. {
            raw["offshore-pump"]["pump"]["energy_usage"] = json!("60kW");
        }
        raw["offshore-pump"]["pump"]["energy_source"] = source;
        let store = PrototypeStore::load(&raw).unwrap();
        let game = GameState::default();
        let ctx = Context::new(&store, &game);
        let pump = row("deepwater", "normal");
        let dry = row("soil", "normal");
        let out = expand([(1, &pump), (2, &dry)], &ctx);
        assert_eq!(out.variables.len(), 1);
        let v = &out.variables[0];
        assert_eq!(v.config, 1);
        assert_eq!(v.cost, 4.);
        assert_eq!(v.flow.len(), 1 + usize::from(watts > 0.));
        assert_eq!(v.flow[&fluid("water", 15)], 1_200.);
        close(
            -v.flow.get(&DualVar::Electricity).copied().unwrap_or(0.),
            watts,
        );
    }
}

#[test]
fn pump_quality_changes_rate_but_not_heat_demand_or_fluid_identity() {
    let mut raw = data();
    let pump = &mut raw["offshore-pump"]["pump"];
    pump["heating_energy"] = json!("300kW");
    pump["energy_source"]["emissions_per_minute"] = json!({"pollution":30,"spores":-6});
    let store = PrototypeStore::load(&raw).unwrap();
    let game = GameState {
        qualities: store.quality_order().to_vec(),
        max_quality: 1,
        entities_require_heating: true,
        ..Default::default()
    };
    let ctx = Context::new(&store, &game);
    for (quality, rate) in [("normal", 1200.), ("rare", 1920.)] {
        let extract = row("sludge", quality);
        let out = expand([(1, &extract)], &ctx);
        let flow = &out.variables[0].flow;
        close(flow[&fluid("brine", 42)], rate);
        close(flow[&DualVar::Heat], -300_000.);
        close(flow[&DualVar::Electricity], -50_000.);
        close(flow[&pollutant("pollution")], 0.5);
        close(flow[&pollutant("spores")], -0.1);
    }
}

#[test]
fn an_invalid_pump_never_produces_a_free_column() {
    for (source, usage) in [
        (json!({"type":"electric"}), "0W"),
        (json!({"type":"electric","input_flow_limit":"0W"}), "50kW"),
        (json!({"type":"burner"}), "1kW"),
        (json!({"type":"fluid"}), "2kW"),
        (json!({"type":"heat"}), "3kW"),
    ] {
        let mut raw = data();
        let pump = &mut raw["offshore-pump"]["pump"];
        pump["energy_source"] = source;
        pump["energy_usage"] = json!(usage);
        let store = PrototypeStore::load(&raw).unwrap();
        let game = GameState::default();
        let ctx = Context::new(&store, &game);
        let extract = row("deepwater", "normal");
        assert!(expand([(1, &extract)], &ctx).variables.is_empty(), "{raw}");
    }
}

// 2.1.28 steady-state observations. One minute running emits 6 units at
// the full work rate. The 7 kW drain is billed only up to the available
// connection power, independently of the work fraction.
#[test]
fn input_power_and_pumping_speed_each_receive_the_quality_multiplier() {
    for (quality, limit, drain, rate, watts, emitted) in [
        ("normal", "25kW", "0W", 600., 25_000., 3.),
        ("rare", "25kW", "0W", 1536., 40_000., 4.8),
        ("normal", "50kW", "7kW", 1200., 50_000., 6.),
        ("rare", "50kW", "7kW", 1920., 57_000., 6.),
        ("normal", "52kW", "7kW", 1200., 52_000., 6.),
        ("normal", "5kW", "20kW", 120., 5_000., 0.6),
    ] {
        let mut raw = data();
        raw["offshore-pump"]["pump"]["energy_source"] = json!({
            "type":"electric","drain":drain,"input_flow_limit":limit,"emissions_per_minute":{"pollution":6}
        });
        let store = PrototypeStore::load(&raw).unwrap();
        let game = GameState {
            qualities: store.quality_order().to_vec(),
            max_quality: 1,
            ..Default::default()
        };
        let ctx = Context::new(&store, &game);
        let extract = row("deepwater", quality);
        let out = expand([(1, &extract)], &ctx);
        let flow = &out.variables[0].flow;
        close(flow[&fluid("water", 15)], rate);
        close(flow[&DualVar::Electricity], -watts);
        close(flow[&pollutant("pollution")] * 60., emitted);
    }
}
