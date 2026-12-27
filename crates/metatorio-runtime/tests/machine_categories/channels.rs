//! A channel belongs to the actual receiver, not to a project-wide plan.
use super::*;
#[cfg(feature = "highs")]
use metatorio_core::LocatedMechanic;
use metatorio_core::{Accessibility, BeaconConfig, ModuleConfig};
use metatorio_data::profile;
use metatorio_runtime::analysis::AnalysisScope::{Factory, Universe};
use metatorio_runtime::beacon_strategy::resolve_auto_beacon_plan;

fn fixture(machine: &str, towers: Vec<BeaconConfig>) -> Runtime {
    let craft = |receives| {
        json!({
            "crafting_categories":["crafting"], "crafting_speed":1, "module_slots":1,
            "energy_source":{"type":"void"}, "allowed_effects":["speed"],
            "collision_box":[[-1.5,-1.5],[1.5,1.5]],
            "effect_receiver":{"uses_beacon_effects":receives}
        })
    };
    let tower = json!({
        "distribution_effectivity":1,"module_slots":1,"allowed_effects":["speed"],
        "energy_source":{"type":"void"},"energy_usage":"1W","supply_area_distance":3,
        "collision_box":[[-0.5,-0.5],[0.5,0.5]]
    });
    let mut hidden = tower.clone();
    hidden["hidden"] = json!(true);
    hidden["supply_area_distance"] = json!(0);
    let raw = serde_json::to_vec(&json!({
        "quality":{"normal":{"level":0,"next":"rare"},"rare":{"level":2}},
        "item":{"part":{},"stone":{}},
        "recipe":{"part":{"enabled":true,"energy_required":1,
            "results":[{"type":"item","name":"part","amount":1}]}},
        "assembling-machine":{"press":craft(true),"exempt":craft(true),"sealed":craft(false)},
        "resource":{"ore":{"minable":{"mining_time":1,"result":"stone"}}},
        "mining-drill":{"drill":{"resource_categories":["basic-solid"],"mining_speed":1,
            "energy_source":{"type":"void"}}},
        "module":{
            "speed":{"category":"speed","tier":1,"effect":{"speed":1}},
            "bonus":{"category":"speed","tier":1,"hidden":true,"effect":{"speed":0.5}}
        },
        "beacon":{"A":tower,"B":tower,"C":tower,"invisible":hidden}
    }))
    .unwrap();
    let rules = json!({
        "version":2,"base_context":profile::context_id(&raw),"save":"fixture","force":"one","revision":"1",
        "selections":[{"source":"test","choice":"upgrade",
            "reserved_modules":["bonus"],"reserved_beacons":["invisible"],
            "scripted_beacons":[{"machine":"press","beacon":"invisible","module":"bonus"}],
            "beacon_channels":{"channels":{"A":["AM1","FM1"],"B":["AM1","FM2"],"C":["AM2","FM2"]},
                "exempt":["exempt"]}
        }]
    });
    let mut row = if machine == "drill" {
        json!({"type":"mining","machine":IdWithQuality::from(machine),"resource":"ore"})
    } else {
        recipe(machine, "part")
    };
    row["module_config"] = json!(config(towers));
    let mut rt = Runtime::from_document(document(row, true)).unwrap();
    rt.install_context(
        "game".into(),
        profile::prepare(&raw, &rules.to_string()).unwrap().store,
    );
    rt
}

fn tower(id: &str, count: usize) -> BeaconConfig {
    BeaconConfig {
        beacon: id.into(),
        count,
        ..Default::default()
    }
}

fn config(beacons: Vec<BeaconConfig>) -> ModuleConfig {
    ModuleConfig {
        modules: vec![],
        beacons,
    }
}

#[test]
fn saved_empty_towers_stop_production_preview_review_and_writeback() {
    for machine in ["press", "drill"] {
        let mut rt = fixture(machine, vec![tower("A", 1), tower("B", 1)]);
        let before = rt.state.clone();
        assert!(!expanded(&rt));
        for scope in [Factory(F), Universe(U)] {
            let review = rt
                .machine_review_snapshot(P, scope)
                .unwrap()
                .inspect()
                .unwrap();
            assert_eq!(review.issues.len(), 1);
            assert!(review.issues[0].diagnostic.message.contains("AM1"));
        }
        let p = &before.document().projects[0];
        let preview = universe::preview_universe(
            &rt.context_arc(P).unwrap(),
            p,
            &p.universes[0],
            &Accessibility::default(),
        );
        let entry = &preview.mechanics[0];
        assert!(entry.flows.is_empty());
        assert!(entry.error.as_deref().unwrap().contains("AM1"));
        let f = rt.solve_snapshot_inputs(P, F).unwrap();
        let u = rt.universe_snapshot_inputs(P, U).unwrap();
        for err in [
            rt.solve_factory(P, F).unwrap_err(),
            rt.solve_universe(P, U).unwrap_err(),
            rt.publish_plan(&f, vec![p.factories[0].mechanics[0].mechanic.clone()])
                .unwrap_err(),
            rt.publish_universe_plan(&u, vec![p.universes[0].mechanics[0].mechanic.clone()])
                .unwrap_err(),
        ] {
            let message = err.to_string();
            assert!(
                message.contains(machine) && message.contains("AM1"),
                "{message}"
            );
        }
        assert_eq!(rt.state, before);
    }
}

#[test]
fn physical_counts_ignore_shares_zero_rows_and_non_receivers() {
    let mut two = tower("A", 2);
    two.share = 100.;
    assert!(!expanded(&fixture("press", vec![two.clone()])));
    for machine in ["exempt", "sealed"] {
        let mut rt = fixture(machine, vec![two.clone(), tower("B", 1)]);
        assert!(expanded(&rt));
        assert!(matches!(
            rt.solve_factory(P, F).unwrap().status,
            SolveStatus::Solved { .. }
        ));
    }
    assert!(expanded(&fixture(
        "press",
        vec![tower("A", 1), tower("B", 0)]
    )));
}

fn edit(drill: bool, action: ModuleAction) -> AppMessage {
    if drill {
        AppMessage::Universe {
            project: P,
            universe: U,
            action: UniverseAction::Mechanic {
                mechanic: MechanicId(5),
                action: MechanicAction::Mining(MiningMechanicAction::Module(action)),
            },
        }
    } else {
        AppMessage::Factory {
            project: P,
            factory: F,
            action: FactoryAction::Mechanic {
                mechanic: MechanicId(4),
                action: MechanicAction::Recipe(RecipeMechanicAction::Module(action)),
            },
        }
    }
}

#[test]
fn staged_repairs_preserve_undo_but_new_conflicts_never_commit() {
    use ModuleAction::*;
    for (machine, scope) in [("press", Factory(F)), ("drill", Universe(U))] {
        let mut rt = fixture(machine, vec![tower("A", 3), tower("B", 1)]);
        let msg = |action| edit(machine == "drill", action);
        let repair = [
            SetBeaconCount {
                beacon: 0,
                count: 2,
            },
            SetBeacon {
                beacon: 1,
                value: "C".into(),
            },
            SetBeaconCount {
                beacon: 0,
                count: 1,
            },
        ];
        let clean = |rt: &Runtime| {
            rt.machine_review_snapshot(P, scope)
                .unwrap()
                .inspect()
                .unwrap()
                .issues
                .is_empty()
        };
        for (i, action) in repair.into_iter().enumerate() {
            assert!(rt.dispatch(msg(action)).unwrap().changed);
            assert_eq!(clean(&rt), i == 2);
        }
        rt.state.undo().unwrap();
        assert!(!clean(&rt));
        rt.state.redo().unwrap();
        assert!(clean(&rt));
        let before = rt.state.clone();
        for action in [
            AddBeacon { beacon: "B".into() },
            AddBeacon {
                beacon: IdWithQuality::new("A", "rare"),
            },
            SetBeaconCount {
                beacon: 1,
                count: 2,
            },
            SetBeacon {
                beacon: 0,
                value: "B".into(),
            },
            ReplaceConfig {
                config: config(vec![tower("B", 1), tower("C", 1)]).into(),
            },
        ] {
            let err = rt.dispatch(msg(action)).unwrap_err().to_string();
            assert!(err.contains("频道"), "{err}");
            assert_eq!(rt.state, before);
        }
    }
}

#[test]
fn automatic_templates_are_checked_after_geometry_for_the_specific_receiver() {
    use BeaconLayoutStrategy::*;
    let rt = fixture("press", vec![]);
    let store = rt.context_arc(P).unwrap();
    let resolve = |machine, strategy, count| {
        let plan = AutoBeaconPlan {
            strategy,
            module_config: config(vec![tower("A", count)]),
        };
        resolve_auto_beacon_plan(&store, &plan, machine, None)
    };
    for dense in [DualColumnSandwich, SingleColumnDense] {
        assert!(resolve("press", dense, 1).is_none());
        assert!(resolve("exempt", dense, 1).unwrap()[0].count > 1);
    }
    assert_eq!(
        resolve("press", SparseBeaconsDenseMachines, 8).unwrap()[0].count,
        1
    );
}

#[cfg(feature = "highs")]
#[test]
fn only_a_compatible_pair_can_join_the_scripted_bonus_in_either_planner() {
    let mut rt = fixture("press", vec![]);
    let boosted = |id, count| BeaconConfig {
        modules: vec![("speed".into(), count)],
        ..tower(id, count)
    };
    let pair = vec![boosted("A", 1), boosted("C", 1)];
    let mut doc = rt.state.document().clone();
    let p = &mut doc.projects[0];
    #[cfg(feature = "highs")]
    {
        p.settings.solver = LpSolver::Highs;
    }
    p.settings.quality_limit = Some("normal".into());
    p.planning.alternative_count = 1;
    p.planning.machine_preferences = vec!["press".into()];
    p.planning.enumerate_modules = vec!["speed".into()];
    p.planning.enumerate_beacons = [
        vec![boosted("A", 5)],
        vec![boosted("A", 1), boosted("B", 1)],
        pair.clone(),
    ]
    .map(|beacons| AutoBeaconPlan {
        module_config: config(beacons),
        ..Default::default()
    })
    .into();
    // 1 base + 0.5 hidden + 1 machine slot + 2 legal physical towers.
    // A same-channel row of five would be cheaper at 14 / 7.5 per part.
    p.factories[0].targets[0].amount = 4.5;
    p.universes[0].targets[0].amount = 4.5;
    rt.state = RuntimeState::new(doc).unwrap();
    let candidates = solve::factory_candidates(&rt.solve_snapshot_inputs(P, F).unwrap()).unwrap();
    let rows = candidates
        .iter()
        .filter_map(|m| match m {
            Mechanic::Recipe(r) => Some(&r.module_config.beacons),
            _ => None,
        })
        .collect::<Vec<_>>();
    assert_eq!(rows.len(), 4); // empty or filled machine socket, bare or legal pair
    assert!(rows.into_iter().all(|b| b.is_empty() || b == &pair));
    let SolveStatus::Solved { cost, .. } = rt.auto_plan(P, F).unwrap().status else {
        panic!()
    };
    assert!((cost - 11.).abs() < 1e-9, "{cost}");
    let UniverseSolveStatus::Solved { cost, .. } = rt.auto_plan_universe(P, U).unwrap().status
    else {
        panic!()
    };
    assert!((cost - 11.).abs() < 1e-9, "{cost}");
    let p = &rt.state.document().projects[0];
    let LocatedMechanic::Local(local) = &p.universes[0].mechanics[0].mechanic else {
        panic!()
    };
    for row in [&p.factories[0].mechanics[0].mechanic, &local.mechanic] {
        let installed = row.references().modules.unwrap();
        assert_eq!(installed.beacons, pair);
        assert_eq!(installed.modules, [IdWithQuality::from("speed")]);
    }
}
