use metatorio_data::store::PrototypeStore;
use metatorio_runtime::ScopeAction;
#[cfg(feature = "highs")]
use metatorio_runtime::{SettingAction, settings::fields};
use metatorio_runtime::{
    document::AppDocument,
    id::{FactoryId, ProjectId},
    message::{AppMessage, RuntimeCommand},
    solve::Runtime,
    state::read::ReadScope,
};
use serde_json::{Value, json};

fn universe_rows(runtime: &Runtime) -> ReadScope<'_> {
    runtime
        .state()
        .read_scope(ProjectId(1), FactoryId(3))
        .unwrap()
}
fn setup(factory: Value, universe: Value) -> Runtime {
    setup_with(factory, universe, true)
}

fn setup_with(factory: Value, universe: Value, preserve: bool) -> Runtime {
    let doc:AppDocument=serde_json::from_value(json!({"projects":[{"id":1,"settings":{"all_accessible":true},"planning":{"preserve_existing_mechanics":preserve},"factories":[factory],"universes":[universe]}]})).unwrap();
    open(doc)
}

fn open(doc: AppDocument) -> Runtime {
    let mut r = Runtime::from_document(doc).unwrap();
    r.install_context("audit".into(),PrototypeStore::load(&json!({
  "item":{"ore":{"stack_size":100},"plate":{"stack_size":100}},
  "fluid":{"steam":{"default_temperature":15,"max_temperature":500,"heat_capacity":"200J"}},
  "planet":{"nauvis":{}},"quality":{"normal":{"level":0,"next":"rare"},"rare":{"level":2}},
  "recipe":{"smelt":{"category":"crafting","energy_required":1,"ingredients":[{"type":"item","name":"ore","amount":1}],"results":[{"type":"item","name":"plate","amount":1}]}},
  "assembling-machine":{"assembler":{"crafting_categories":["crafting"],"crafting_speed":1,
    "module_slots":2,"allowed_effects":["speed"],"energy_usage":"100W",
    "energy_source":{"type":"electric"},"collision_box":[[0,0],[1,1]]}}
 })).unwrap()).unwrap();
    r.set_active_context(Some("audit".into()));
    r
}
fn local() -> Value {
    json!({"type":"recipe","recipe":{"id":"smelt","quality":"normal"},"machine":{"id":"assembler","quality":"normal"}})
}
fn location() -> Value {
    json!({"kind":"planet","name":"nauvis"})
}
#[cfg(feature = "highs")]
#[test]
fn expression_conversion_parity() {
    let narrow = json!({"Fluid":{"name":"steam","temperature":[165,165]}});
    let broad = json!({"Fluid":{"name":"steam","temperature":[15,500]}});
    let factory = json!({"id":2,"strict_source":true,"external_inputs":[{"id":8,"flow":narrow,"penalty":0}],"target_expressions":[{"id":9,"constant":1,"terms":[{"id":10,"flow":broad,"coefficient":1}]}]});
    let universe = json!({"id":3,"strict_source":true,"external_inputs":[{"id":18,"flow":{"location":location(),"flow":narrow},"penalty":0}],"target_expressions":[{"id":19,"constant":1,"terms":[{"id":20,"flow":{"location":location(),"flow":broad},"coefficient":1}]}]});
    let mut r = setup(factory, universe);
    let a = r.solve(ProjectId(1), FactoryId(2)).unwrap();
    let b = r.solve(ProjectId(1), FactoryId(3)).unwrap();
    println!("EXPRESSION ordinary={:?} universe={:?}", a.status, b.status);
    assert!(matches!(
        a.status,
        metatorio_runtime::SolveStatus::Solved { .. }
    ));
    assert!(matches!(
        b.status,
        metatorio_runtime::SolveStatus::Solved { .. }
    ));
    assert!(matches!(
        r.auto_plan(ProjectId(1), FactoryId(2)).unwrap().status,
        metatorio_runtime::SolveStatus::Solved { .. }
    ));
    assert!(matches!(
        r.auto_plan(ProjectId(1), FactoryId(3)).unwrap().status,
        metatorio_runtime::SolveStatus::Solved { .. }
    ));
}

#[cfg(feature = "highs")]
#[test]
fn equivalent_replacement_plan_preserves_original_ids_without_history_noise() {
    let item = json!({"Item":{"id":"plate","quality":"normal"}});
    let mut runtime = setup_with(
        json!({"id":2}),
        json!({"id":3,"strict_source":true,"mechanics":[{"id":20,"mechanic":{"type":"local","location":location(),"mechanic":local()}}],"targets":[{"id":21,"flow":{"location":location(),"flow":item},"amount":1}],"external_inputs":[{"id":22,"flow":{"location":location(),"flow":{"Item":{"id":"ore","quality":"normal"}}},"penalty":0},{"id":23,"flow":{"location":location(),"flow":"Electricity"},"penalty":0}]}),
        false,
    );
    let before = runtime.state().read_snapshot();
    runtime.auto_plan(ProjectId(1), FactoryId(3)).unwrap();
    assert_eq!(
        runtime.state().read_snapshot().export_document(),
        before.export_document()
    );
    assert_eq!(runtime.state().revision(), 0);
    assert!(runtime.state().history_status().workspace.undo.is_none());
}
#[test]
fn edit_side_effects_parity() {
    // Changing the machine must repair the loadout before either receipt is published.
    let mut blank = local();
    blank["machine"]["id"] = json!("");
    blank["module_config"] =
        json!({"modules":vec![json!({"id":"legacy-module","quality":"normal"}); 3]});
    let mut r = setup(
        json!({"id":2,"mechanics":[{"id":10,"mechanic":blank}]}),
        json!({"id":3,"mechanics":[{"id":20,"mechanic":{"type":"local","location":location(),"mechanic":blank}}]}),
    );
    let action = json!({"select":{"role":"machine","value":{"id":"assembler","quality":"normal"}}});
    let a=r.dispatch(serde_json::from_value::<AppMessage>(json!({"scope":"edit","action":{"project":1,"target": 2,"action":{"mechanic":{"mechanic":10,"action":action}}}})).unwrap()).unwrap();
    let b=r.dispatch(serde_json::from_value::<AppMessage>(json!({"scope":"edit","action":{"project":1,"target": 3,"action":{"mechanic":{"mechanic":20,"action":action}}}})).unwrap()).unwrap();
    let project = ProjectId(1);
    let factory = FactoryId(2);
    let universe = FactoryId(3);
    let persist = RuntimeCommand::Persist {
        project,
        path: None,
    };
    assert_eq!(
        a.commands,
        [
            persist.clone(),
            RuntimeCommand::Recompute {
                project,
                target: factory
            }
        ]
    );
    assert_eq!(
        b.commands,
        [
            persist,
            RuntimeCommand::Recompute {
                project,
                target: universe.into()
            }
        ]
    );
    let ordinary = r.state().read_scope(project, factory).unwrap();
    for scope in [ordinary, universe_rows(&r)] {
        let row = scope.row(0).content;
        assert_eq!(row.machine.unwrap().id, "assembler");
        assert_eq!(row.modules.unwrap().modules.len(), 2);
    }
}
#[cfg(feature = "highs")]
#[test]
fn auto_plan_commit_parity() {
    let item = json!({"Item":{"id":"plate","quality":"normal"}});
    let universe = json!({"id":3,"strict_source":false,"mechanics":[{"id":20,"enabled":false,"mechanic":{"type":"local","location":location(),"mechanic":local()}}],"targets":[{"id":30,"flow":{"location":location(),"flow":item},"amount":1}],"external_inputs":[{"id":31,"flow":{"location":location(),"flow":{"Item":{"id":"ore","quality":"normal"}}},"penalty":0},{"id":32,"flow":{"location":location(),"flow":"Electricity"},"penalty":0}]});
    // A preserved disabled row blocks that precise configuration. Other
    // qualities remain eligible and the draft keeps its own identity.
    let mut blocked = setup(json!({"id":2}), universe.clone());
    let original = blocked.state().read_snapshot();
    assert!(blocked.auto_plan(ProjectId(1), FactoryId(3)).is_err());
    assert!(original.is_current(blocked.state()));
    let mut other = universe;
    other["mechanics"][0]["mechanic"]["mechanic"]["machine"]["quality"] = json!("rare");
    let mut r = setup(json!({"id":2}), other);
    let rev = r.state().revision();
    let before = r.state().history_status();
    let result = r.auto_plan(ProjectId(1), FactoryId(3)).unwrap();
    let after = r.state().read_snapshot();
    let u = universe_rows(&r);
    let original_disabled = u.rows().any(|row| row.id.0 == 20 && !row.enabled);
    println!(
        "AUTO revision {} -> {}; dirty={:?}; undo {} -> {}; strict={}; original_disabled_preserved={}; report_candidates={}; status={:?}",
        rev,
        r.state().revision(),
        r.state().dirty_projects(),
        before.workspace.undo.is_some(),
        r.state().history_status().workspace.undo.is_some(),
        u.strict_source(),
        original_disabled,
        result.report.plan.as_ref().unwrap().candidates,
        result.status
    );
    assert!(!u.is_empty());
    assert!(r.state().revision() > rev);
    assert!(r.state().dirty_projects().contains(&ProjectId(1)));
    assert!(r.state().history_status().workspace.undo.is_some());
    assert!(u.strict_source());
    assert!(original_disabled);
    let rev = r.state().revision();
    r.auto_plan(ProjectId(1), FactoryId(3)).unwrap();
    assert_eq!(r.state().revision(), rev);
    assert!(after.is_current(r.state()));
    assert_eq!(
        r.state().read_snapshot().export_document(),
        after.export_document()
    );
    let undone = r
        .dispatch(
            serde_json::from_value(
                json!({"scope":"history","action":{"project":null,"action":"undo"}}),
            )
            .unwrap(),
        )
        .unwrap();
    assert_eq!(undone.history.focus.unwrap().target, Some(FactoryId(3)));
    let rows = universe_rows(&r);
    assert_eq!(rows.len(), 1);
    assert!(!rows.strict_source());
}
#[test]
fn invalid_location_parity() {
    let mut r = setup(
        json!({"id":2}),
        json!({"id":3,"mechanics":[{"id":20,"mechanic":{"type":"local","location":location(),"mechanic":local()}}]}),
    );
    use metatorio_runtime::{FactoryContextAction, MechanicId};
    let project = ProjectId(1);
    let bad_planet = "not-a-planet";
    let a = AppMessage::edit(
        project,
        FactoryId(2),
        ScopeAction::Context(FactoryContextAction::SetPlanet {
            planet: Some(bad_planet.into()),
        }),
    );
    let b = AppMessage::edit(
        project,
        FactoryId(3),
        ScopeAction::SetMechanicLocation {
            mechanic: MechanicId(20),
            location: Some(metatorio_core::Location::planet(bad_planet)),
        },
    );
    for message in [a, b] {
        assert!(r.dispatch(message).is_err());
    }
}

#[cfg(feature = "highs")]
#[test]
fn rare_transfer_candidate_parity() {
    let plate = json!({"Item":{"id":"plate","quality":"rare"}});
    let universe = json!({"id":3,"strict_source":true,"mechanics":[{"id":20,"mechanic":{"type":"rocket-export","location":location(),"item":{"id":"plate","quality":"rare"}}}],"targets":[{"id":30,"flow":{"location":{"kind":"space"},"flow":plate},"amount":1}],"external_inputs":[{"id":31,"flow":{"location":location(),"flow":plate},"penalty":0},{"id":32,"flow":{"location":location(),"flow":"RocketWeightCapacity"},"penalty":0}]});
    let mut r = setup(json!({"id":2}), universe);
    let before = r.solve(ProjectId(1), FactoryId(3)).unwrap();
    r.dispatch(AppMessage::Settings {
        project: ProjectId(1),
        target: None,
        action: SettingAction::replace::<fields::PreserveExistingMechanics>(false),
    })
    .unwrap();
    r.dispatch(AppMessage::edit(
        ProjectId(1),
        FactoryId(3),
        ScopeAction::MechanicList(metatorio_runtime::MechanicListAction::Remove {
            mechanic: metatorio_runtime::MechanicId(20),
        }),
    ))
    .unwrap();
    let after = r.auto_plan(ProjectId(1), FactoryId(3)).unwrap();
    let replay = r.solve(ProjectId(1), FactoryId(3)).unwrap();
    let shipment = universe_rows(&r)
        .rows()
        .find(|row| {
            row.content.process == Some(&metatorio_core::process::orbital_export())
                && row.content.item == Some(&metatorio_core::IdWithQuality::new("plate", "rare"))
                && row.content.peer == Some(&metatorio_core::Location::space())
                && row.location == Some(&metatorio_core::Location::planet("nauvis"))
        })
        .unwrap();
    let cost = |status: &metatorio_runtime::SolveStatus, id| {
        let metatorio_runtime::SolveStatus::Solved {
            cost, mechanics, ..
        } = status
        else {
            panic!("{status:?}")
        };
        let row = mechanics.iter().find(|row| row.mechanic == id).unwrap();
        assert!((row.amount - 1.).abs() < 1e-9);
        *cost
    };
    let manual = cost(&before.status, metatorio_runtime::MechanicId(20));
    assert!(manual > 0.);
    for result in [&after.status, &replay.status] {
        assert!((cost(result, shipment.id) - manual).abs() < 1e-8);
    }
}

#[test]
fn unfinished_card_tolerance_parity() {
    let factory = json!({"id":2,"strict_source":true,"mechanics":[{"id":10,"mechanic":{"type":"recipe"}}],"external_inputs":[{"id":11,"flow":"Electricity","penalty":0}],"targets":[{"id":12,"flow":"Electricity","amount":1}]});
    let universe = json!({"id":3,"strict_source":true,"mechanics":[{"id":20,"mechanic":{"type":"local","location":location(),"mechanic":{"type":"recipe"}}}],"external_inputs":[{"id":21,"flow":{"location":location(),"flow":"Electricity"},"penalty":0}],"targets":[{"id":22,"flow":{"location":location(),"flow":"Electricity"},"amount":1}]});
    let r = setup(factory, universe);
    let a = r.solve(ProjectId(1), FactoryId(2)).unwrap();
    let b = r.solve(ProjectId(1), FactoryId(3));
    println!("UNFINISHED ordinary={:?} universe={:?}", a.status, b);
    assert!(matches!(
        a.status,
        metatorio_runtime::SolveStatus::Solved { .. }
    ));
    assert!(matches!(
        b.unwrap().status,
        metatorio_runtime::SolveStatus::Solved { .. }
    ));
}

#[test]
fn stale_universe_snapshot_rejects_writeback_but_ignores_unrelated_factory_changes() {
    let mut runtime = setup(json!({"id":2}), json!({"id":3}));
    let snapshot = runtime
        .solve_snapshot_inputs(ProjectId(1), FactoryId(3))
        .unwrap();
    runtime.dispatch(serde_json::from_value(json!({"scope":"edit","action":{"project":1,"target": 2,"action":{"set-name":{"name":"other"}}}})).unwrap()).unwrap();
    assert!(snapshot.current(&runtime));
    runtime.dispatch(serde_json::from_value(json!({"scope":"edit","action":{"project":1,"target": 3,"action":{"set-strict-source":{"strict":true}}}})).unwrap()).unwrap();
    assert!(!snapshot.current(&runtime));
}

#[test]
fn universe_cleanup_is_one_undoable_commit_with_the_solved_machine() {
    let source = json!({"type":"local","location":location(),"mechanic":local()});
    let mut runtime = setup(
        json!({"id":2}),
        json!({
            "id":3, "strict_source":true,
            "mechanics":[{"id":20,"mechanic":source},{"id":21,"enabled":false,"mechanic":source}],
            "targets":[{"id":22,"flow":{"location":location(),"flow":{"Item":{"id":"plate","quality":"normal"}}},"amount":1}],
            "external_inputs":[
                {"id":23,"flow":{"location":location(),"flow":{"Item":{"id":"ore","quality":"normal"}}},"penalty":0},
                {"id":24,"flow":{"location":location(),"flow":"Electricity"},"penalty":0}
            ]
        }),
    );
    let before = runtime.state().read_snapshot();
    let revision = runtime.state().revision();
    let plan = runtime
        .analysis_snapshot(ProjectId(1), FactoryId(3))
        .unwrap()
        .prepare_cleanup(metatorio_runtime::message::CleanupAction::RemoveUnused)
        .unwrap();
    let (result, witnesses) = plan.apply(&mut runtime).unwrap();
    assert!(result.changed);
    assert_eq!(witnesses, None);
    assert!(result.commands.contains(&RuntimeCommand::Recompute {
        project: ProjectId(1),
        target: FactoryId(3),
    }));
    assert_eq!(runtime.state().revision(), revision + 1);
    let rows = universe_rows(&runtime);
    assert_eq!(rows.len(), 1);
    assert_eq!(rows.row_id(0), Some(metatorio_runtime::MechanicId(20)));
    runtime
        .dispatch(
            serde_json::from_value(
                json!({"scope":"history","action":{"project":null,"action":"undo"}}),
            )
            .unwrap(),
        )
        .unwrap();
    assert_eq!(
        runtime.state().read_snapshot().export_document(),
        before.export_document()
    );
}

#[cfg(feature = "highs")]
#[test]
fn cancelled_universe_planning_never_mutates_document() {
    let runtime = setup(json!({"id":2}), json!({"id":3}));
    let snapshot = runtime
        .analysis_snapshot(ProjectId(1), FactoryId(3))
        .unwrap();
    let cancellation = metatorio_tasks::CancellationToken::default();
    cancellation.cancel();
    let result = cancellation.scope(|| snapshot.plan(|_| panic!("cancelled work must not start")));
    assert!(matches!(
        result,
        Err(metatorio_runtime::RuntimeError::SolveCancelled)
    ));
    assert!(runtime.state().history_status().workspace.undo.is_none());
}

#[test]
fn headless_cleanup_executes_the_universe_command() {
    let mut runtime = setup(
        json!({"id":2}),
        json!({"id":3,"strict_source":true,"mechanics":[{"id":20,"mechanic":{"type":"local","location":location(),"mechanic":local()}},{"id":21,"mechanic":{"type":"local","location":location(),"mechanic":local()}}],"targets":[{"id":22,"flow":{"location":location(),"flow":{"Item":{"id":"plate","quality":"normal"}}},"amount":1}],"external_inputs":[{"id":23,"flow":{"location":location(),"flow":{"Item":{"id":"ore","quality":"normal"}}},"penalty":0},{"id":24,"flow":{"location":location(),"flow":"Electricity"},"penalty":0}]}),
    );
    let before = runtime.state().read_snapshot();
    let effect = runtime
        .run_command(&metatorio_runtime::RuntimeCommand::Cleanup {
            project: ProjectId(1),
            target: FactoryId(3),
            action: metatorio_runtime::message::CleanupAction::RemoveUnused,
        })
        .unwrap();
    let metatorio_runtime::solve::CommandEffect::Solve(solved) = effect else {
        panic!("missing universe result after cleanup")
    };
    assert_eq!(solved.scope_key(), (ProjectId(1), FactoryId(3)));
    assert_eq!(solved.revision, runtime.state().revision());
    assert!(matches!(
        solved.status,
        metatorio_runtime::SolveStatus::Solved { .. }
    ));
    assert_eq!(universe_rows(&runtime).len(), 1);
    runtime
        .dispatch(
            serde_json::from_value(
                json!({"scope":"history","action":{"project":null,"action":"undo"}}),
            )
            .unwrap(),
        )
        .unwrap();
    assert_eq!(
        runtime.state().read_snapshot().export_document(),
        before.export_document()
    );
}

#[cfg(feature = "highs")]
#[test]
#[cfg(not(feature = "clarabel"))]
fn unsupported_backend_is_not_relabelled_as_infeasible() {
    let mut runtime = setup(
        json!({"id":2}),
        json!({"id":3,"targets":[{"id":20,"flow":{"location":location(),"flow":{"Item":{"id":"plate","quality":"normal"}}},"amount":1}]}),
    );
    let before = runtime.state().read_snapshot();
    let refused = runtime
        .dispatch(AppMessage::Settings {
            project: ProjectId(1),
            target: None,
            action: SettingAction::replace::<fields::Solver>(metatorio_solver::LpSolver::Clarabel),
        })
        .unwrap_err();
    assert!(refused.to_string().contains("unavailable"));
    assert_eq!(
        runtime.state().read_snapshot().export_document(),
        before.export_document()
    );
    // A document created on another build can still request this solver.
    // Exercise the planning diagnostic independently of the edit validator.
    let mut doc = before.export_document();
    doc.projects[0].settings.solver = metatorio_solver::LpSolver::Clarabel;
    let mut runtime = open(doc);
    let error = runtime.auto_plan(ProjectId(1), FactoryId(3)).unwrap_err();
    let metatorio_runtime::RuntimeError::Diagnostic(diagnostic) = error else {
        panic!("expected structured diagnostic")
    };
    assert!(diagnostic.message.contains("unavailable") || diagnostic.message.contains("不支持"));
    assert!(!diagnostic.message.contains("候选集合无可行解"));
}
