//! Launch products spend a full batch of the selected *local* silo capacity.
//! The same offer must survive planning, World projection and a fresh solve.
#![cfg(feature = "highs")]

#[path = "support/planner.rs"]
mod planner;
use metatorio_runtime::SelectionEdit;
use planner::PlanMode;

use metatorio_core::LaunchChoice;
use metatorio_core::{
    Accessible, DualVar, IdWithQuality, LocalActivity, LocalLocatedMechanic, LocatedDualVar,
    LocatedMechanic, Location,
};
use metatorio_data::store::PrototypeStore;
use metatorio_runtime::{
    analysis::AnalysisScope,
    solve::{PlanMethod, factory_candidates},
    *,
};
use serde_json::{Value, json};

const P: ProjectId = ProjectId(1);
const F: FactoryId = FactoryId(2);
const U: UniverseId = UniverseId(3);
const MODES: [PlanMode; 2] = [PlanMode::Optimized, PlanMode::Physical];

fn weight(lift: u32) -> Value {
    json!({"launch_to_space_platforms":true, "lift_weight": lift,
           "surface_conditions":[{"property":"pressure","min":1}]})
}
fn slots(size: u32) -> Value {
    json!({"launch_to_space_platforms":false, "to_be_inserted_to_rocket_inventory_size":size,
           "surface_conditions":[{"property":"pressure","min":1}]})
}
fn store(silos: Value) -> PrototypeStore {
    PrototypeStore::load(&dump(silos)).unwrap()
}
fn dump(silos: Value) -> Value {
    json!({
        "quality":{"normal":{"level":0}},
        "planet":{"nauvis":{"surface_properties":{"pressure":1000}}},
        "surface":{"space-platform":{"surface_properties":{"pressure":0}}},
        "item":{
            "payload":{"stack_size":1,"weight":500,"rocket_launch_products":[{"name":"science","amount":2}]},
            "science":{"stack_size":1,"weight":500}
        },
        "rocket-silo":silos
    })
}

fn project(port: DualVar, unit_cost: f64) -> ProjectDocument {
    let item = |name| DualVar::Item(IdWithQuality::new(name, "normal"));
    let here = |k| LocatedDualVar::new(Location::planet("nauvis"), k);
    serde_json::from_value(json!({
        "id":P,"context_id":"launch",
        "settings":{"all_accessible":true,"solver":LpSolver::Highs},
        "planning":{"preserve_existing_mechanics":true, "ignore_surface_conditions":false},
        "factories":[{"id":F,"settings":{"planet":"nauvis"},"strict_source":true,
            "targets":[{"id":4,"flow":item("science"),"amount":4}],
            "external_inputs":[
                {"id":5,"flow":item("payload"),"penalty":3},
                {"id":6,"flow":port,"penalty":unit_cost}
            ]
        }],
        "universes":[{"id":U,"strict_source":true,
            "targets":[{"id":7,"flow":here(item("science")),"amount":4}],
            "external_inputs":[
                {"id":8,"flow":here(item("payload")),"penalty":3},
                {"id":9,"flow":here(port.clone()),"penalty":unit_cost}
            ]
        }]
    }))
    .unwrap()
}

fn row(project: &mut ProjectDocument, mode: bool, silo: Option<&str>, enabled: bool) {
    let mut launch =
        json!({"type":"item-launch","weight_mode":mode,"item":{"id":"payload","quality":"normal"}});
    if let Some(id) = silo {
        launch.as_object_mut().unwrap().remove("weight_mode");
        launch["launch"] = json!({"silo":id});
    }
    let mechanic: LocalActivity = serde_json::from_value(launch).unwrap();
    project.factories[0].mechanics.push(MechanicEntry {
        id: MechanicId(11),
        enabled,
        mechanic: mechanic.clone(),
    });
    project.universes[0].mechanics.push(UniverseMechanicEntry {
        id: MechanicId(12),
        enabled,
        mechanic: LocatedMechanic::Local(LocalLocatedMechanic {
            location: Location::planet("nauvis"),
            mechanic,
        }),
    });
}

fn installed(store: &PrototypeStore, project: ProjectDocument, mode: PlanMode) -> Runtime {
    let mut rt = Runtime::from_document(AppDocument {
        projects: vec![project],
        ..Default::default()
    })
    .unwrap();
    rt.install_context("launch".into(), store.clone()).unwrap();
    mode.install(&mut rt);
    rt
}

fn near(actual: f64, expected: f64) {
    assert!((actual - expected).abs() < 1e-7, "{actual} != {expected}");
}

fn replay(rt: &Runtime, expected: f64) {
    let f = rt.solve_factory(P, F).unwrap();
    let u = rt.solve_universe(P, U).unwrap();
    let SolveStatus::Solved { cost, .. } = f.status else {
        panic!("{f:?}")
    };
    near(cost, expected);
    let UniverseSolveStatus::Solved { cost, .. } = u.status else {
        panic!("{u:?}")
    };
    near(cost, expected);
}

fn check(store: &PrototypeStore, project: &ProjectDocument, site: &str, capacity: f64) {
    let price = project.factories[0].external_inputs[1].penalty;
    let port = &project.factories[0].external_inputs[1].flow;
    let by_weight = *port == DualVar::RocketWeightCapacity;
    let count = if by_weight {
        (capacity / 500.).floor()
    } else {
        capacity
    };
    // Four science packs require two payloads, each at 3. The physical
    // conversion costs 16 per launch even when supplied with free capacity.
    let times = 2. / count;
    let expected = 6. + times * (16. + price * capacity);
    for mode in MODES {
        let mut rt = installed(store, project.clone(), mode);
        let f = rt.auto_plan(P, F).unwrap();
        let u = rt.auto_plan_universe(P, U).unwrap();
        let SolveStatus::Solved { cost, .. } = f.status else {
            panic!("{f:?}")
        };
        near(cost, expected);
        let UniverseSolveStatus::Solved { cost, .. } = u.status else {
            panic!("{u:?}")
        };
        near(cost, expected);
        for (target, report) in [
            (AnalysisScope::Factory(F), f.report),
            (AnalysisScope::Universe(U), u.report),
        ] {
            let plan = report.plan.as_ref().unwrap();
            match mode {
                PlanMode::Optimized => {
                    assert!(matches!(plan.method, PlanMethod::ColumnGeneration { .. }))
                }
                PlanMode::Physical => assert_eq!(plan.method, PlanMethod::Enumerated),
            }
            near(plan.objective, expected);
            assert_eq!(
                report
                    .planning_notices
                    .iter()
                    .filter(|s| s.contains("发射井") && s.contains("近似"))
                    .count(),
                0,
                "{report:?}"
            );
            let paid = report
                .supplies
                .iter()
                .find(|t| t.resource.flow == *port)
                .unwrap();
            near(paid.amount, times * capacity);
            let scope = rt.state().read_scope(P, target).unwrap();
            let mut active = scope.rows().filter(|r| r.enabled);
            let chosen = active.next().unwrap();
            assert!(active.next().is_none());
            let json =
                serde_json::to_value(chosen.local().unwrap().to_activity().unwrap()).unwrap();
            assert_eq!(json["type"], "item-launch");
            assert_eq!(json["launch"], json!({"silo":site}));
            assert!(json.get("weight_mode").is_none());
        }
        replay(&rt, expected);
    }
}

#[test]
fn the_supported_weight_launch_is_not_a_slot_launch() {
    let catalog = store(json!({"heavy":weight(1200)}));
    let project = project(DualVar::RocketWeightCapacity, 0.01);
    let mut manual = project.clone();
    row(&mut manual, true, None, true);
    replay(&installed(&catalog, manual, PlanMode::Physical), 34.);
    check(&catalog, &project, "heavy", 1200.);
}

#[test]
fn capacity_price_changes_the_best_launch_batch_in_both_scopes() {
    let catalog = store(json!({"full":weight(1000),"large":weight(1600),"slots":slots(2)}));
    // Each batch remains a live LP choice. Neither maximum lift nor
    // maximum utilization wins for all supply prices.
    check(
        &catalog,
        &project(DualVar::RocketWeightCapacity, 0.),
        "large",
        1600.,
    );
    check(
        &catalog,
        &project(DualVar::RocketWeightCapacity, 1.),
        "full",
        1000.,
    );
    check(
        &catalog,
        &project(DualVar::RocketSlotCapacity, 1.),
        "slots",
        2.,
    );
}

#[test]
fn a_different_mode_cannot_unlock_a_foreign_silo() {
    let mut foreign = slots(7);
    foreign["surface_conditions"] = json!([{"property":"pressure","max":0}]);
    let catalog = store(json!({"orbital":foreign,"local":weight(1200)}));
    for mode in MODES {
        let mut rt = installed(&catalog, project(DualVar::RocketSlotCapacity, 1.), mode);
        let before = rt.state().revision();
        assert!(rt.auto_plan(P, F).is_err());
        assert!(rt.auto_plan_universe(P, U).is_err());
        assert_eq!(rt.state().revision(), before);
    }
}

#[test]
fn no_catalog_first_shortcut_for_legacy_rows_or_new_offers() {
    let mut foreign = slots(7);
    foreign["surface_conditions"] = json!([{"property":"pressure","max":0}]);
    let catalog = store(json!({"a-orbital":foreign,"b-locked":slots(8),"c-local":slots(2)}));
    let mut project = project(DualVar::RocketSlotCapacity, 1.);
    project.settings.all_accessible = false;
    project.settings.milestones = vec![
        Milestone {
            node: Accessible::Entity("a-orbital".into()),
            unlocked: true,
        },
        Milestone {
            node: Accessible::Entity("b-locked".into()),
            unlocked: false,
        },
        Milestone {
            node: Accessible::Entity("c-local".into()),
            unlocked: true,
        },
        Milestone {
            node: Accessible::Planet("nauvis".into()),
            unlocked: true,
        },
    ];
    let mut manual = project.clone();
    row(&mut manual, false, None, true);
    replay(&installed(&catalog, manual, PlanMode::Physical), 24.);
    check(&catalog, &project, "c-local", 2.);
}

#[test]
fn exclusions_precede_alias_selection_and_legacy_rows_block_the_whole_mode() {
    let catalog = store(json!({"a":slots(2),"b":slots(2),"weight":weight(1000)}));
    let mut by_name = project(DualVar::RocketSlotCapacity, 1.);
    let rt = installed(&catalog, by_name.clone(), PlanMode::Physical);
    let rows = factory_candidates(&rt.solve_snapshot_inputs(P, F).unwrap()).unwrap();
    assert_eq!(
        rows.iter()
            .filter(|m| m.kind() == MechanicKind::ItemLaunch)
            .count(),
        3
    );
    row(&mut by_name, false, Some("a"), false);
    check(&catalog, &by_name, "b", 2.);
    let mut legacy = project(DualVar::RocketSlotCapacity, 1.);
    row(&mut legacy, false, None, false);
    for mode in MODES {
        let mut rt = installed(&catalog, legacy.clone(), mode);
        assert!(rt.auto_plan(P, F).is_err());
        assert!(rt.auto_plan_universe(P, U).is_err());
    }
    let mut other_mode = project(DualVar::RocketWeightCapacity, 0.);
    row(&mut other_mode, false, None, false);
    check(&catalog, &other_mode, "weight", 1000.);
}

#[test]
fn mode_changes_unbind_only_the_selected_row_and_undo_restores_it() {
    let catalog = store(json!({"slot":slots(2),"heavy":weight(1200)}));
    let mut project = project(DualVar::RocketWeightCapacity, 0.01);
    row(&mut project, true, Some("heavy"), true);
    let mut rt = installed(&catalog, project, PlanMode::Physical);
    for (scope, mechanic) in [
        (AnalysisScope::Factory(F), MechanicId(11)),
        (AnalysisScope::Universe(U), MechanicId(12)),
    ] {
        let edit = |value| {
            AppMessage::edit(
                P,
                scope,
                ScopeAction::Mechanic {
                    mechanic,
                    action: MechanicAction::SetLaunch(value),
                },
            )
        };
        let selected = |rt: &Runtime| {
            let saved = rt
                .state()
                .read_scope(P, scope)
                .unwrap()
                .row(0)
                .local()
                .unwrap();
            assert_eq!(saved.kind, MechanicKind::ItemLaunch);
            saved.launch.unwrap().clone()
        };
        assert!(
            !rt.dispatch(edit(LaunchChoice::Silo("heavy".into())))
                .unwrap()
                .changed
        );
        assert_eq!(selected(&rt), LaunchChoice::Silo("heavy".into()));
        assert!(rt.dispatch(edit(LaunchChoice::Slots)).unwrap().changed);
        assert_eq!(selected(&rt), LaunchChoice::Slots);
        rt.undo().unwrap();
        assert_eq!(selected(&rt), LaunchChoice::Silo("heavy".into()));
        replay(&rt, 34.);
        rt.redo().unwrap();
        assert_eq!(selected(&rt), LaunchChoice::Slots);
        rt.undo().unwrap();
    }
}

#[test]
fn a_rocket_cannot_lift_half_an_item_or_rebind_an_incompatible_pin() {
    let catalog = store(json!({"slot":slots(2),"too-small":weight(499)}));
    let p = project(DualVar::RocketWeightCapacity, 0.);
    for mode in MODES {
        let mut rt = installed(&catalog, p.clone(), mode);
        let offers = factory_candidates(&rt.solve_snapshot_inputs(P, F).unwrap()).unwrap();
        assert!(
            !offers
                .iter()
                .any(|m| m.components().launch.and_then(LaunchChoice::silo) == Some("too-small"))
        );
        assert!(rt.auto_plan(P, F).is_err());
        assert!(rt.auto_plan_universe(P, U).is_err());
    }
    // Test the physical boundary independently: the slot silo must not
    // rescue a missing or undersized, explicitly named silo.
    let game = metatorio_core::GameState::default();
    let ctx = metatorio_core::Context::new(&catalog, &game);
    for id in ["missing", "too-small"] {
        let m = LocalActivity::item_launch(metatorio_core::ItemLaunchMechanic {
            item: "payload".into(),
            launch: LaunchChoice::Silo(id.into()),
        });
        assert!(metatorio_core::expand::expand([((), &m)], &ctx).is_empty());
    }
}

#[test]
fn each_planet_has_its_own_batch_and_legacy_exclusion() {
    let mut east = slots(4);
    east["surface_conditions"] = json!([{"property":"pressure","min":200,"max":300}]);
    let mut west = slots(2);
    west["surface_conditions"] = json!([{"property":"pressure","min":800}]);
    let mut data = dump(json!({"west":west,"east":east}));
    data["planet"]["distant"] = json!({"surface_properties":{"pressure":250}});
    let catalog = PrototypeStore::load(&data).unwrap();
    let distant = Location::planet("distant");
    let mut p = project(DualVar::RocketSlotCapacity, 1.);
    let u = &mut p.universes[0];
    let mut order = u.targets[0].clone();
    order.id = TargetId(24);
    order.flow.location = distant.clone();
    u.targets.push(order);
    for i in 0..2 {
        let mut src = u.external_inputs[i].clone();
        src.id = ExternalInputId(25 + i as u64);
        src.flow.location = distant.clone();
        u.external_inputs.push(src);
    }
    for mode in MODES {
        let mut rt = installed(&catalog, p.clone(), mode);
        let solved = rt.auto_plan_universe(P, U).unwrap();
        assert!(
            !solved
                .report
                .planning_notices
                .iter()
                .any(|s| s.contains("发射井"))
        );
        let UniverseSolveStatus::Solved {
            cost, mechanics, ..
        } = solved.status
        else {
            panic!("{solved:?}")
        };
        near(cost, 24. + 16.);
        assert_eq!(mechanics.len(), 2);
        for m in &mechanics {
            near(m.amount, if m.location == distant { 0.5 } else { 1. });
        }
        let mut local = p.clone();
        local.universes[0].targets.remove(0);
        row(&mut local, false, None, false);
        let mut rt = installed(&catalog, local, mode);
        let solved = rt.auto_plan_universe(P, U).unwrap();
        let UniverseSolveStatus::Solved {
            cost, mechanics, ..
        } = solved.status
        else {
            panic!("{solved:?}")
        };
        near(cost, 16.);
        assert_eq!(mechanics.len(), 1);
        assert_eq!(mechanics[0].location, distant);
    }
}

#[test]
fn an_item_field_only_checks_the_launch_role_when_installed() {
    use metatorio_core::OrbitalCargoMechanic;
    use metatorio_runtime::validate::{MechanicOptions, MechanicPicker};
    let mut data = dump(json!({"too-small":weight(499),"fits":weight(500),"slot":slots(1)}));
    data["item"]["huge"] = json!({"stack_size":1,"weight":600,"rocket_launch_products":[{"name":"science","amount":1}]});
    let catalog = PrototypeStore::load(&data).unwrap();
    let mut p = project(DualVar::RocketWeightCapacity, 0.);
    row(&mut p, true, Some("fits"), true);
    p.universes[0].mechanics.push(UniverseMechanicEntry {
        id: MechanicId(13),
        enabled: true,
        mechanic: LocatedMechanic::Cargo(OrbitalCargoMechanic {
            transport: metatorio_core::Transport::OrbitalDrop,
            location: Location::planet("nauvis"),
            item: "payload".into(),
        }),
    });
    let mut rt = installed(&catalog, p, PlanMode::Optimized);
    let edit = |scope, id, action| {
        AppMessage::edit(
            P,
            scope,
            ScopeAction::Mechanic {
                mechanic: MechanicId(id),
                action,
            },
        )
    };
    // Cargo carries an item role but has no Local MechanicKind.
    let update = edit(
        AnalysisScope::Universe(U),
        13,
        MechanicAction::Select(SelectionEdit::Item("science".into())),
    );
    assert!(rt.dispatch(update).unwrap().changed);
    let before = rt.state().read_snapshot();
    for (scope, id) in [
        (AnalysisScope::Factory(F), 11),
        (AnalysisScope::Universe(U), 12),
    ] {
        let local = before.scope(P, scope).unwrap().row(0).local().unwrap();
        assert_eq!(
            MechanicPicker::LaunchSilo.options(&catalog, local).unwrap(),
            Some(MechanicOptions::LaunchSilo {
                names: vec!["fits".into(), "slot".into()]
            })
        );
        assert_eq!(
            MechanicPicker::Prototype(metatorio_runtime::PrototypeRole::Item)
                .options(&catalog, local)
                .unwrap(),
            Some(MechanicOptions::Prototype {
                role: metatorio_runtime::PrototypeRole::Item,
                inherited_name: None,
                names: vec!["payload".into()]
            })
        );
        for action in [
            MechanicAction::Select(SelectionEdit::Item("huge".into())),
            MechanicAction::SetLaunch(LaunchChoice::Silo("missing".into())),
            MechanicAction::SetLaunch(LaunchChoice::Silo("too-small".into())),
        ] {
            assert!(rt.dispatch(edit(scope, id, action)).is_err());
            assert!(before.is_current(rt.state()));
        }
    }
}
