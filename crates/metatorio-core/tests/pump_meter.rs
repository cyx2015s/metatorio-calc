//! Compare the expanded LP column with the independent game harness.
//! The host checks idle draw and the disconnected stock pump in pump.py.
use metatorio_core::{
    Context, DualVar, GameState, IdWithQuality, Mechanic, TileExtractMechanic, expand::expand,
};
use metatorio_data::store::PrototypeStore;
use serde_json::Value;
use std::{env, fs, path::PathBuf};

#[test]
#[ignore = "run tests/factorio/pump.py and set METATORIO_PUMP_RUN to its private directory"]
fn offshore_pump_columns_fit_measured_energy_water_and_emissions() {
    let path =
        PathBuf::from(env::var_os("METATORIO_PUMP_RUN").unwrap()).join("write-data/script-output");
    let read = |name: &str| -> Value {
        serde_json::from_slice(&fs::read(path.join(name)).unwrap()).unwrap()
    };
    let run = read("pump.json");
    let store = PrototypeStore::load(&read("data-raw-dump.json")).unwrap();
    let game = GameState {
        qualities: store.quality_order().to_vec(),
        max_quality: store.quality_order().len().saturating_sub(1),
        ..Default::default()
    };
    let ctx = Context::new(&store, &game);
    let seconds = run["ticks"].as_f64().unwrap() / 60.;
    let mut counts = [0, 0];
    for (label, row) in run["rows"].as_object().unwrap() {
        if row["working"] != true {
            continue;
        }
        let name = row["name"].as_str().unwrap();
        let machine = IdWithQuality::new(name, row["quality"].as_str().unwrap());
        let tile = row["first"]["tile"].as_str().unwrap().into();
        let m = Mechanic::TileExtract(TileExtractMechanic { machine, tile });
        let table = expand([(0, &m)], &ctx);
        let slope = |key: &str| {
            (row["last"][key].as_f64().unwrap() - row["first"][key].as_f64().unwrap()) / seconds
        };
        let units = slope("units");
        if units == 0. {
            // A zero input limit cannot create a productive LP column.
            assert!(
                matches!(name, "test-open" | "test-stop") && table.variables.is_empty(),
                "{label}"
            );
            counts[0] += 1;
            continue;
        }
        assert_eq!(table.variables.len(), 1, "{label}");
        let flow = &table.variables[0].flow;
        for (var, expected) in [
            (
                DualVar::Fluid {
                    name: "water".into(),
                    temperature: [15.into(); 2],
                },
                units,
            ),
            (DualVar::Electricity, slope("source") + slope("load")),
            (
                DualVar::Pollution {
                    name: "pollution".into(),
                },
                slope("pollution"),
            ),
        ] {
            let actual = flow.get(&var).copied().unwrap_or(0.);
            // The game stores quality and fluid amounts with float precision.
            assert!(
                (actual - expected).abs() <= 1e-8 + 1e-7 * expected.abs(),
                "{label} {var:?}: {actual} vs {expected}"
            );
        }
        counts[1] += 1;
    }
    assert_eq!(counts, [4, 22]);
}
