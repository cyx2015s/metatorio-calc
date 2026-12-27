//! A visual move may change a repeated key's effective value. Exercise
//! dispatch, cache versions and fresh LP solves as independent observations.
use metatorio_runtime::*;
use serde_json::{Value, json};

const P: ProjectId = ProjectId(1);
const F: FactoryId = FactoryId(2);
const U: UniverseId = UniverseId(3);

#[derive(Clone, Copy, Debug)]
enum Case {
    Coefficient(i32),
    Sum(f64),
    Prices,
}

fn scope(case: Case, located: bool) -> Value {
    let id = if located { 10 } else { 0 };
    let flow = |f: Value| {
        if located {
            json!({"flow":f,"location":{"kind":"space"}})
        } else {
            f
        }
    };
    let key = flow(json!({"Custom":{"name":"gear"}}));
    let mut scope = json!({
        "id":if located { U.0 } else { F.0 },
        "strict_source":true,
        "external_inputs":[{"id":id+4,"flow":key,"penalty":1}]
    });
    match case {
        Case::Coefficient(factor) => {
            scope["target_expressions"] = json!([{"id":id+5,"constant":6,"terms":[
                {"id":id+6,"flow":key,"coefficient":1},
                {"id":id+7,"flow":key,"coefficient":factor}
            ]}]);
        }
        Case::Sum(a) => {
            // Existing documents sum demands in list order. Moving the
            // cancellation to the end changes 3 to 2 for a=1e16.
            scope["targets"] = json!([
                {"id":id+5,"flow":key,"amount":a}, {"id":id+6,"flow":key,"amount":-a},
                {"id":id+7,"flow":key,"amount":1}, {"id":id+8,"flow":key,"amount":2}
            ]);
        }
        Case::Prices => {
            scope["external_inputs"] = json!([
                {"id":id+4,"flow":key,"penalty":1},
                {"id":id+5,"flow":flow(json!("Heat")),"penalty":2}
            ]);
        }
    }
    scope
}

fn runtime(case: Case) -> Runtime {
    let doc = serde_json::from_value(json!({"projects":[{
        "id":P, "context_id":"game", "settings":{"all_accessible":true},
        "factories":[scope(case,false)], "universes":[scope(case,true)]
    }]}))
    .unwrap();
    let mut r = Runtime::from_document(doc).unwrap();
    r.install_context(
        "game".into(),
        metatorio_data::store::PrototypeStore::load(&json!({})).unwrap(),
    );
    r
}

fn moves(case: Case) -> [AppMessage; 2] {
    let (a, b) = match case {
        Case::Coefficient(_) => (
            FactoryAction::TargetExpression(TargetExpressionAction::ReorderTerm {
                expression: TargetExpressionId(5),
                term: TargetTermId(7),
                position: 0,
            }),
            UniverseAction::TargetExpression(TargetExpressionAction::ReorderTerm {
                expression: TargetExpressionId(15),
                term: TargetTermId(17),
                position: 0,
            }),
        ),
        Case::Sum(_) => (
            FactoryAction::Target(TargetAction::Reorder {
                target: TargetId(6),
                position: 3,
            }),
            UniverseAction::Target(TargetAction::Reorder {
                target: TargetId(16),
                position: 3,
            }),
        ),
        Case::Prices => (
            FactoryAction::ExternalInput(ExternalInputAction::Reorder {
                input: ExternalInputId(5),
                position: 0,
            }),
            UniverseAction::ExternalInput(ExternalInputAction::Reorder {
                input: ExternalInputId(15),
                position: 0,
            }),
        ),
    };
    [
        AppMessage::Factory {
            project: P,
            factory: F,
            action: a,
        },
        AppMessage::Universe {
            project: P,
            universe: U,
            action: b,
        },
    ]
}

fn generations(r: &Runtime) -> [u64; 2] {
    let v = r.sync_document(None).solve_generations;
    [v.factories[0].2, v.universes[0].2]
}

fn commands(result: &DispatchResult) -> [bool; 2] {
    [
        result.commands.contains(&RuntimeCommand::Recompute {
            project: P,
            factory: F,
        }),
        result
            .commands
            .contains(&RuntimeCommand::RecomputeUniverse {
                project: P,
                universe: U,
            }),
    ]
}

#[test]
fn unchanged_effective_values_only_move_in_the_document() {
    for case in [Case::Coefficient(1), Case::Sum(10.0), Case::Prices] {
        let mut r = runtime(case);
        let [factory, universe] = moves(case);
        for action in [
            factory,
            universe,
            AppMessage::History(HistoryAction::Undo),
            AppMessage::History(HistoryAction::Undo),
            AppMessage::History(HistoryAction::Redo),
            AppMessage::History(HistoryAction::Redo),
        ] {
            r.state.dirty_projects.clear();
            let result = r.dispatch(action).unwrap();
            assert!(result.changed);
            assert!(r.state.dirty_projects.contains(&P));
            assert!(result.commands.contains(&RuntimeCommand::Persist {
                project: P,
                path: None
            }));
            if result.revision > 2 {
                let focus = result.history.focus.unwrap();
                assert_eq!(focus.project, Some(P));
                if matches!(result.revision, 3 | 6) {
                    assert_eq!(focus.universe, Some(U));
                } else {
                    assert_eq!(focus.factory, Some(F));
                }
            }
            assert_eq!(commands(&result), [false, false], "{case:?}");
            assert_eq!(generations(&r), [0, 0], "{case:?}");
        }
    }
}

#[test]
fn undo_and_redo_project_inputs_recompute_even_when_scope_documents_match() {
    for action in [
        ProjectAction::Planning(PlanningAction::SetIgnoreSurfaceConditions { ignore: true }),
        ProjectAction::SetContext {
            context: Some("other-game".into()),
        },
    ] {
        let mut r = runtime(Case::Sum(10.0));
        for message in [
            AppMessage::Project { project: P, action },
            AppMessage::History(HistoryAction::Undo),
            AppMessage::History(HistoryAction::Redo),
        ] {
            let result = r.dispatch(message).unwrap();
            assert!(result.changed);
            assert_eq!(generations(&r), [result.revision; 2]);
            assert_eq!(commands(&result), [true, true]);
        }
    }
}

#[test]
fn repeated_inputs_invalidate_only_the_affected_scope_even_after_an_unseen_undo() {
    for case in [Case::Coefficient(3), Case::Sum(1e16)] {
        let mut r = runtime(case);
        let [factory, universe] = moves(case);
        let before = r.state.read_snapshot();
        for (action, scope, versions) in [
            (factory, 0, [1, 0]),
            (universe, 1, [1, 2]),
            (AppMessage::History(HistoryAction::Undo), 1, [1, 3]),
            (AppMessage::History(HistoryAction::Undo), 0, [4, 3]),
            (AppMessage::History(HistoryAction::Redo), 0, [5, 3]),
            (AppMessage::History(HistoryAction::Redo), 1, [5, 6]),
        ] {
            let result = r.dispatch(action).unwrap();
            assert!(result.changed);
            assert_eq!(commands(&result), [scope == 0, scope == 1], "{case:?}");
            assert_eq!(generations(&r), versions, "{case:?}");
            if result.revision == 4 {
                assert_eq!(
                    r.state.read_snapshot().export_document(),
                    before.export_document()
                );
            }
        }
    }
}

#[test]
#[cfg(feature = "highs")]
fn actual_replays_see_the_new_equation_or_demand() {
    fn costs(r: &mut Runtime) -> [f64; 2] {
        let SolveStatus::Solved { cost: f, .. } = r.solve_factory(P, F).unwrap().status else {
            panic!("factory should solve")
        };
        let UniverseSolveStatus::Solved { cost: u, .. } = r.solve_universe(P, U).unwrap().status
        else {
            panic!("universe should solve")
        };
        [f, u]
    }
    for (case, old, new) in [
        (Case::Coefficient(3), 2.0, 6.0),
        (Case::Sum(1e16), 3.0, 2.0),
    ] {
        let mut r = runtime(case);
        let [factory, universe] = moves(case);
        assert_eq!(costs(&mut r), [old, old]);
        r.dispatch(factory).unwrap();
        assert_eq!(costs(&mut r), [new, old]);
        r.dispatch(universe).unwrap();
        assert_eq!(costs(&mut r), [new, new]);
    }
}
