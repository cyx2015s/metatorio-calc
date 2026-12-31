//! Cross-check the exact prototypes from the offline game harness. Independent
//! network isolation, idle load and every metered tick are checked by power.py.
use metatorio_core::{
    Context, DualVar, GameState, IdWithQuality, LocalActivity, MiningMechanic, ModuleConfig,
    RecipeMechanic,
    expand::{RecipeTerms, expand},
};
use metatorio_data::store::PrototypeStore;
use serde_json::Value;
use std::{env, fs, path::PathBuf};

#[test]
#[ignore = "run tests/factorio/power.py and set METATORIO_POWER_RUN to its private directory"]
fn expanded_work_per_second_and_electricity_match_the_same_game_run() {
    let path =
        PathBuf::from(env::var_os("METATORIO_POWER_RUN").unwrap()).join("write-data/script-output");
    let read = |name: &str| -> Value {
        serde_json::from_slice(&fs::read(path.join(name)).unwrap()).unwrap()
    };
    let run = read("readings.json");
    let store = PrototypeStore::load(&read("data-raw-dump.json")).unwrap();
    let game = GameState {
        qualities: store.quality_order().to_vec(),
        max_quality: store.quality_order().len().saturating_sub(1),
        ..Default::default()
    };
    let ctx = Context::new(&store, &game);
    let mut samples = 0;
    for row in run["records"].as_array().unwrap() {
        if row["working"] != true {
            continue;
        }
        let phase = row["phase"].as_str().unwrap();
        let name = row["label"].as_str().unwrap();
        let quality = row["first"]["quality"].as_str().unwrap();
        let machine = IdWithQuality::new(name, quality);
        let module_config = ModuleConfig {
            modules: match phase {
                "stock" | "restored" => vec![],
                other => vec![IdWithQuality::new(other, "normal")],
            },
            ..Default::default()
        };
        let (mechanic, material, units) = if matches!(name, "electric-mining-drill" | "melec-miner")
        {
            (
                LocalActivity::mining(MiningMechanic {
                    resource: "iron-ore".into(),
                    machine,
                    module_config,
                    fuel: None,
                }),
                "iron-ore",
                1.,
            )
        } else {
            let (id, material, units) = match name {
                "rocket-silo" => ("rocket-part", "processing-unit", -10.),
                "electric-furnace" => ("iron-plate", "iron-plate", 1.),
                _ => ("iron-gear-wheel", "iron-gear-wheel", 1.),
            };
            let recipe = RecipeMechanic {
                recipe: IdWithQuality::new(id, "normal"),
                machine,
                module_config,
                fuel: None,
            };
            let terms = RecipeTerms::new(&recipe, &ctx).unwrap_or_else(|| panic!("{name}/{phase}"));
            let idle = row["first"]["prototype_drain"].as_f64().unwrap() * 60.;
            assert!(
                (terms.fixed_watts - idle).abs() < 1e-7,
                "{name}/{phase} idle"
            );
            (LocalActivity::recipe(recipe), material, units)
        };
        let expanded = expand([(0, &mechanic)], &ctx);
        let flow = &expanded.variables[0].flow;
        let watts = -flow[&DualVar::electricity()];
        let measured = row["watts"].as_f64().unwrap();
        let per_second = flow[&DualVar::item(IdWithQuality::new(material, "normal"))] / units;
        let completed = row["units"].as_f64().unwrap() * 60. / run["ticks"].as_f64().unwrap();
        assert!(
            (watts - measured).abs() < 1e-5,
            "{name}/{phase}: {watts} W vs {measured}"
        );
        assert!(
            (per_second - completed).abs() < 1e-9,
            "{name}/{phase}: {per_second} vs {completed}"
        );
        samples += 1;
    }
    assert_eq!(
        samples,
        if run["mods"]["quality"].is_string() {
            65
        } else {
            25
        }
    );
}
