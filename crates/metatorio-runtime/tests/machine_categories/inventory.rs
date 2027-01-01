//! The oracle is a private Factorio factory, not a copy of slot allocation.
use super::*;
use metatorio_core::LocalActivity;
use metatorio_factorio_engine::SolveStatus;
use std::{collections::BTreeMap, fs, path::PathBuf};

#[test]
#[ignore = "python tests/factorio/inventory.py --factorio <path-to-factorio>"]
fn completed_crafts() {
    #[derive(serde::Deserialize)]
    struct Observation {
        machine: String,
        recipe: String,
        finished: u32,
    }
    let root = PathBuf::from(std::env::var_os("METATORIO_INVENTORY").unwrap());
    let captures: Vec<Observation> =
        serde_json::from_slice(&fs::read(root.join("readings.json")).unwrap()).unwrap();
    let store = metatorio_data::dump::parse(&fs::read(root.join("data-raw-dump.json")).unwrap())
        .unwrap()
        .store;
    let state = GameState::default();
    let ctx = Context::new(&store, &state);
    let mut expected = BTreeMap::<String, BTreeMap<String, bool>>::new();
    for obs in captures {
        assert!(
            expected
                .entry(obs.recipe)
                .or_default()
                .insert(obs.machine, obs.finished > 0)
                .is_none()
        );
    }
    let mut differences = Vec::new();
    assert_eq!(expected.len(), 12);
    for (name, group) in expected {
        assert_eq!(group.len(), 7, "{name}");
        assert!(
            group.values().any(|&ok| ok),
            "{name} has no working control"
        );
        let row: LocalActivity = serde_json::from_value(recipe("", &name)).unwrap();
        let picker = metatorio_factorio_model::validate::category::allowed_machines(
            &store,
            row.components(),
        )
        .unwrap();
        for (machine, ran) in group {
            let row: LocalActivity = serde_json::from_value(recipe(&machine, &name)).unwrap();
            let physical = expand_components([((), row.components())], &ctx);
            let offered = picker.contains(&machine);
            let expanded = !physical.variables.is_empty();
            if (offered, expanded) != (ran, ran) {
                differences.push(format!(
                    "{machine} ran {ran}, offered {offered}, expanded {expanded}"
                ));
            }
        }
    }
    assert!(
        differences.is_empty(),
        "{} mismatches:\n{}",
        differences.len(),
        differences.join("\n")
    );
}

// A fast press lacks the second input, another lacks the second output.
// Neither may win even though both products collapse to a single LP row.
#[test]
#[cfg(feature = "highs")]
fn buying_two_batches_cannot_substitute_for_a_missing_slot() {
    use super::planner::PlanMode;

    use metatorio_core::DualVar;
    let press = |speed, inputs, outputs| {
        json!({
            "crafting_categories":["crafting"],"crafting_speed":speed,"energy_source":{"type":"void"},
            "ingredient_count":inputs, "max_item_product_count":outputs
        })
    };
    let item = json!({"stack_size":100,"weight":1000});
    let catalog = PrototypeStore::load(&json!({
       "quality":{"normal":{"level":0}},"planet":{"nauvis":{}},
       "item":{"ore":item,"carbon":item,"sheet":item},
       "recipe":{"press":{"energy_required":1,
          "ingredients":[{"type":"item","name":"ore","amount":1},{"type":"item","name":"carbon","amount":2}],
          "results":[{"type":"item","name":"sheet","amount":1},
                     {"type":"item","name":"sheet","amount":1,"independent_probability":0.5}]}},
       "assembling-machine":{"feed-limited":press(20,1,2),"tray-limited":press(30,2,1),"wide":press(1,2,2)}
    })).unwrap();
    let ore = DualVar::item("ore".into());
    let carbon = DualVar::item("carbon".into());
    let mut job = order::project(
        "press",
        [([4, 5].map(TargetId), DualVar::item("sheet".into()), 3.)],
        [
            ([6, 7].map(ExternalInputId), ore.clone(), 1.),
            ([8, 9].map(ExternalInputId), carbon.clone(), 1.),
        ],
    );
    job.planning.machine_preferences =
        vec!["feed-limited".into(), "tray-limited".into(), "wide".into()];
    for mode in [PlanMode::Physical, PlanMode::Optimized] {
        let mut rt = order::install_store(catalog.clone(), job.clone());
        mode.install(&mut rt);
        rt.auto_plan(P, F).unwrap();
        rt.auto_plan(P, U).unwrap();
        let f = rt.solve(P, F).unwrap().into_result();
        let u = rt.solve(P, U).unwrap().into_result();
        let SolveStatus::Solved {
            mechanics: local, ..
        } = f.status
        else {
            panic!("{f:?}")
        };
        let SolveStatus::Solved {
            mechanics: located, ..
        } = u.status
        else {
            panic!("{u:?}")
        };
        let [local] = local.as_slice() else {
            panic!("{local:?}")
        };
        let [located] = located.as_slice() else {
            panic!("{located:?}")
        };
        assert_eq!(
            located.location,
            Some(metatorio_core::Location::planet("nauvis"))
        );
        for (target, report, load) in [(F, f.report, local), (U, u.report, located)] {
            let view = rt.state().read_scope(P, target).unwrap();
            let mut active = view.rows().filter(|r| r.enabled);
            let line = active.next().unwrap();
            assert!(active.next().is_none());
            assert_eq!(line.content.machine.unwrap().id, "wide");
            assert_eq!(load.mechanic, line.id);
            assert!((load.amount - 2.).abs() < 1e-8);
            assert!((order::purchased(target, &report, &ore) - 2.).abs() < 1e-8);
            assert!((order::purchased(target, &report, &carbon) - 4.).abs() < 1e-8);
        }
    }
}
