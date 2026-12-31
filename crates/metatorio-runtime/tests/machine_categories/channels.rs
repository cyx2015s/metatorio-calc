//! A channel belongs to the actual receiver, not to a project-wide plan.
use super::*;
use metatorio_core::{BeaconConfig, ModuleConfig};
use metatorio_data::profile;
use metatorio_runtime::analysis::AnalysisScope::{Factory, Universe};
use metatorio_runtime::beacon_strategy::resolve_auto_beacon_plan;

fn fixture(machine: &str, towers: Vec<BeaconConfig>) -> Runtime {
    configured(machine, config(towers), |_| {})
}

fn configured(
    machine: &str,
    loadout: ModuleConfig,
    configure: impl FnOnce(&mut ProjectDocument),
) -> Runtime {
    let craft = |modules, beacons| {
        json!({
            "crafting_categories":["crafting"], "crafting_speed":1, "module_slots":1,
            "energy_source":{"type":"void"}, "allowed_effects":["speed"],
            "collision_box":[[-1.5,-1.5],[1.5,1.5]],
            "effect_receiver":{"uses_beacon_effects":beacons,"uses_module_effects":modules}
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
        "assembling-machine":{"press":craft(true,true),"exempt":craft(true,true),
            "sealed":craft(true,false),"external":craft(false,true),"bare":craft(false,false)},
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
    row["module_config"] = json!(loadout);
    let mut doc = document(row, true);
    configure(&mut doc.projects[0]);
    let mut rt = Runtime::from_document(doc).unwrap();
    rt.install_context(
        "game".into(),
        profile::prepare(&raw, &rules.to_string()).unwrap().store,
    )
    .unwrap();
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
        let before = rt.state().checkpoint();
        assert!(!expanded(&rt));
        for scope in [Factory(F), Universe(U)] {
            let review = rt
                .machine_review_snapshot(P, scope)
                .unwrap()
                .inspect()
                .unwrap();
            assert_eq!(review.issues.len(), 1);
            assert!(review.issues[0].diagnostic.message.contains("AM1"));
            let source = rt.analysis_snapshot(P, scope).unwrap();
            let rejected = match &source {
                analysis::AnalysisSnapshot::Factory(f) => source.publish(
                    &mut rt,
                    std::slice::from_ref(&f.frame().mechanics[0].mechanic),
                ),
                analysis::AnalysisSnapshot::Universe(u) => {
                    let preview = u.preview();
                    let entry = &preview.mechanics[0];
                    assert!(entry.expansion.flows.is_none());
                    assert!(entry.expansion.error.as_deref().unwrap().contains("AM1"));
                    source.publish(
                        &mut rt,
                        std::slice::from_ref(&u.frame().mechanics[0].mechanic),
                    )
                }
            };
            for err in [rt.solve(P, scope).unwrap_err(), rejected.unwrap_err()] {
                let message = err.to_string();
                assert!(
                    message.contains(machine) && message.contains("AM1"),
                    "{message}"
                );
            }
        }
        assert_eq!(rt.state().checkpoint(), before);
    }
}

#[test]
fn picker_counts_channels_across_groups_and_can_repair_a_receiver_change() {
    use validate::beacon_options;
    for (drill, scope) in [(false, Factory(F)), (true, Universe(U))] {
        let host = if drill { "drill" } else { "press" };
        let options = |rt: &Runtime, at: Option<usize>| {
            let row = rt.state().read_scope(P, scope).unwrap().row(0);
            beacon_options(rt.context_store(P).unwrap(), row.local().unwrap(), at).unwrap()
        };
        let rt = fixture(host, vec![tower("A", 1)]);
        // A occupies AM1 and FM1 across grades. The script-only tower
        // cannot be selected by hand. C conflicts with neither channel.
        assert_eq!(
            options(&rt, None),
            [
                IdWithQuality::new("C", "normal"),
                IdWithQuality::new("C", "rare")
            ]
        );
        assert!(options(&fixture("sealed", vec![]), None).is_empty());
        let unrestricted = fixture("exempt", vec![tower("A", 1)]);
        assert!(options(&unrestricted, None).contains(&"A".into()));
        let mut stale = fixture(host, vec![tower("A", 1), tower("B", 1)]);
        assert!(options(&stale, Some(1)).contains(&"C".into()));
        assert!(!options(&stale, Some(1)).contains(&"A".into()));
        let action = |value| edit(drill, ModuleAction::SetBeacon { beacon: 1, value });
        assert!(
            stale
                .dispatch(action("A".into()))
                .unwrap_err()
                .to_string()
                .contains("频道")
        );
        stale.dispatch(action("C".into())).unwrap();
        assert!(
            stale
                .machine_review_snapshot(P, scope)
                .unwrap()
                .inspect()
                .unwrap()
                .issues
                .is_empty()
        );
        stale.undo().unwrap();
        assert!(
            !stale
                .machine_review_snapshot(P, scope)
                .unwrap()
                .inspect()
                .unwrap()
                .issues
                .is_empty()
        );
    }
}

#[test]
fn physical_counts_ignore_shares_zero_rows_and_non_receivers() {
    let mut two = tower("A", 2);
    two.share = 100.;
    assert!(!expanded(&fixture("press", vec![two.clone()])));
    for machine in ["exempt", "sealed"] {
        let rt = fixture(machine, vec![two.clone(), tower("B", 1)]);
        assert!(expanded(&rt));
        assert!(matches!(
            rt.solve(P, F).unwrap().status,
            SolveStatus::Solved { .. }
        ));
    }
    assert!(expanded(&fixture(
        "press",
        vec![tower("A", 1), tower("B", 0)]
    )));
}

#[test]
fn dormant_channels_stay_editable_but_do_not_supply_speed_or_occupy_space() {
    use analysis::{AnalysisQuery, AnalysisResult, Indicator};
    use metatorio_core::modules::ModuleReception;

    let loadout = ModuleConfig {
        modules: vec!["speed".into()],
        beacons: vec![BeaconConfig {
            modules: vec![("speed".into(), 1)],
            ..tower("A", 1)
        }],
    };
    let query = AnalysisQuery::Frontier {
        x: Indicator::Machines,
        y: Indicator::Cost,
        budgets: vec![],
        budget: 4,
        tolerance: 1e-6,
    };
    // The same one part/s order. The machine occupies nine tiles. A
    // placed tower adds one tile. Each active channel doubles base speed.
    for (device, modules, beacons, load, area) in [
        ("sealed", true, false, 0.5, 4.5),
        ("external", false, true, 0.5, 5.),
        ("bare", false, false, 1., 9.),
    ] {
        let rt = configured(device, loadout.clone(), |_| {});
        let active = Some(ModuleReception { modules, beacons });
        let snapshot = rt.solve_snapshot_inputs(P, F).unwrap();
        let local = editor::PreviewRows::new(
            &snapshot.store,
            &snapshot.game_state(),
            &snapshot.selected.settings.orbital_transport_costs,
        )
        .row(rt.state().read_scope(P, Factory(F)).unwrap().row(0));
        let universe = rt.universe_snapshot_inputs(P, U).unwrap().preview();
        for (scope, row) in [(Factory(F), &local), (Universe(U), &universe.mechanics[0])] {
            assert_eq!(row.expansion.reception, active);
            let result = rt
                .analysis_snapshot(P, scope)
                .unwrap()
                .analyze(false, &query, |_, _| {})
                .unwrap();
            let AnalysisResult::Frontier(frontier) = result.result else {
                panic!()
            };
            let point = &frontier.points[0];
            assert!((point.cost - area).abs() < 1e-9, "{device}: {point:?}");
            let [usage] = point.mechanics.as_slice() else {
                panic!()
            };
            assert_eq!(usage.reception, active);
            assert!((usage.amount - load).abs() < 1e-9);
            assert_eq!(usage.column.local().unwrap().modules, Some(&loadout));
            assert_eq!(
                rt.state()
                    .read_scope(P, scope)
                    .unwrap()
                    .row(0)
                    .local()
                    .unwrap()
                    .modules,
                Some(&loadout)
            );
        }
    }
}

fn edit(drill: bool, action: ModuleAction) -> AppMessage {
    if drill {
        AppMessage::edit(
            P,
            U,
            ScopeAction::Mechanic {
                mechanic: MechanicId(5),
                action: MechanicAction::Module(action),
            },
        )
    } else {
        AppMessage::edit(
            P,
            F,
            ScopeAction::Mechanic {
                mechanic: MechanicId(4),
                action: MechanicAction::Module(action),
            },
        )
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
        rt.undo().unwrap();
        assert!(!clean(&rt));
        rt.redo().unwrap();
        assert!(clean(&rt));
        let before = rt.state().checkpoint();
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
            assert_eq!(rt.state().checkpoint(), before);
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
    let boosted = |id, count| BeaconConfig {
        modules: vec![("speed".into(), count)],
        ..tower(id, count)
    };
    let pair = vec![boosted("A", 1), boosted("C", 1)];
    let mut rt = configured("press", ModuleConfig::default(), |p| {
        p.settings.solver = LpSolver::Highs;
        p.settings.quality_limit = Some("normal".into());
        p.planning.alternative_count = Some(1);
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
        let (factory, universe) = crate::planner::paired(p);
        factory.targets[0].amount = 4.5;
        universe.targets[0].amount = 4.5;
    });
    let candidates = solve::factory_candidates(&rt.solve_snapshot_inputs(P, F).unwrap()).unwrap();
    let rows = candidates
        .iter()
        .filter(|m| m.kind() == MechanicKind::Recipe)
        .map(|m| &m.components().modules.unwrap().beacons)
        .collect::<Vec<_>>();
    assert_eq!(rows.len(), 4); // empty or filled machine socket, bare or legal pair
    assert!(rows.into_iter().all(|b| b.is_empty() || b == &pair));
    let SolveStatus::Solved { cost, .. } = rt.auto_plan(P, F).unwrap().status else {
        panic!()
    };
    assert!((cost - 11.).abs() < 1e-9, "{cost}");
    let SolveStatus::Solved { cost, .. } = rt.auto_plan(P, U).unwrap().status else {
        panic!()
    };
    assert!((cost - 11.).abs() < 1e-9, "{cost}");
    for scope in [Factory(F), Universe(U)] {
        let row = rt.state().read_scope(P, scope).unwrap().row(0);
        let installed = row.local().unwrap().references().modules.unwrap();
        assert_eq!(installed.beacons, pair);
        assert_eq!(installed.modules, [IdWithQuality::from("speed")]);
    }
}
