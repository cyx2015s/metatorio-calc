//! A visual move must not change a physical demand. Exercise dispatch,
//! cache versions and fresh LP solves as independent observations.
use metatorio_factorio_engine::SolveStatus;
use metatorio_factorio_model::{
    ExternalInputId, FactoryId, ProjectId, TargetExpressionId, TargetId, TargetTermId,
};
use metatorio_factorio_project::{
    AppMessage, DispatchResult, ExternalInputAction, HistoryAction, ProjectAction, RuntimeCommand,
    ScopeAction, SettingAction, TargetAction, TargetExpressionAction, settings,
};
use metatorio_runtime::*;
use serde_json::{Value, json};

const P: ProjectId = ProjectId(1);
const F: FactoryId = FactoryId(2);
const U: FactoryId = FactoryId(3);

#[derive(Clone, Copy, Debug)]
enum Case {
    TermOrder,
    Coefficient,
    Sum(f64),
    Amount,
    Tiny,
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
        Case::TermOrder | Case::Coefficient => {
            // 3 gear + 1 spare = 6. The cheaper gear costs 2 in total,
            // independent of order. Only editing its coefficient to 1
            // should raise the optimum to 6.
            let spare = flow(json!({"Custom":{"name":"spare"}}));
            scope["external_inputs"] = json!([
                {"id":id+4,"flow":key,"penalty":1},
                {"id":id+8,"flow":spare,"penalty":9}
            ]);
            scope["target_expressions"] = json!([{"id":id+5,"constant":6,"terms":[
                {"id":id+6,"flow":key,"coefficient":3},
                {"id":id+7,"flow":spare,"coefficient":1}
            ]}]);
        }
        Case::Sum(_) | Case::Amount | Case::Tiny => {
            // Moving -a to the end formerly changed 3 to 2 for a=1e16,
            // or dropped the entire demand when b was a small residual.
            let a = if let Case::Sum(x) = case { x } else { 1e16 };
            let (b, c) = if matches!(case, Case::Tiny) {
                (1. / 32768., 0.)
            } else {
                (1., 2.)
            };
            scope["targets"] = json!([
                {"id":id+5,"flow":key,"amount":a}, {"id":id+6,"flow":key,"amount":-a},
                {"id":id+7,"flow":key,"amount":b}, {"id":id+8,"flow":key,"amount":c}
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
    )
    .unwrap();
    r
}

fn edits(case: Case) -> [AppMessage; 2] {
    let (a, b) = match case {
        Case::TermOrder => (
            ScopeAction::TargetExpression(TargetExpressionAction::ReorderTerm {
                expression: TargetExpressionId(5),
                term: TargetTermId(7),
                position: 0,
            }),
            ScopeAction::TargetExpression(TargetExpressionAction::ReorderTerm {
                expression: TargetExpressionId(15),
                term: TargetTermId(17),
                position: 0,
            }),
        ),
        Case::Coefficient => (
            ScopeAction::TargetExpression(TargetExpressionAction::SetTermCoefficient {
                expression: TargetExpressionId(5),
                term: TargetTermId(6),
                coefficient: 1.,
            }),
            ScopeAction::TargetExpression(TargetExpressionAction::SetTermCoefficient {
                expression: TargetExpressionId(15),
                term: TargetTermId(16),
                coefficient: 1.,
            }),
        ),
        Case::Amount => (
            ScopeAction::Target(TargetAction::SetAmount {
                target: TargetId(7),
                amount: 4.,
            }),
            ScopeAction::Target(TargetAction::SetAmount {
                target: TargetId(17),
                amount: 4.,
            }),
        ),
        Case::Sum(_) | Case::Tiny => (
            ScopeAction::Target(TargetAction::Reorder {
                target: TargetId(6),
                position: 3,
            }),
            ScopeAction::Target(TargetAction::Reorder {
                target: TargetId(16),
                position: 3,
            }),
        ),
        Case::Prices => (
            ScopeAction::ExternalInput(ExternalInputAction::Reorder {
                input: ExternalInputId(5),
                position: 0,
            }),
            ScopeAction::ExternalInput(ExternalInputAction::Reorder {
                input: ExternalInputId(15),
                position: 0,
            }),
        ),
    };
    [AppMessage::edit(P, F, a), AppMessage::edit(P, U, b)]
}

fn generations(r: &Runtime) -> [u64; 2] {
    let versions = r.sync_document(None).solve_generations;
    let [(P, F, local), (P, U, remote)] = versions.as_slice() else {
        panic!("unexpected scope keys: {versions:?}")
    };
    [*local, *remote]
}

fn commands(result: &DispatchResult) -> [bool; 2] {
    [
        result.commands.contains(&RuntimeCommand::Recompute {
            project: P,
            target: F,
        }),
        result.commands.contains(&RuntimeCommand::Recompute {
            project: P,
            target: U,
        }),
    ]
}

#[test]
fn unchanged_effective_values_only_move_in_the_document() {
    for case in [
        Case::TermOrder,
        Case::Sum(10.0),
        Case::Sum(1e16),
        Case::Tiny,
        Case::Prices,
    ] {
        let mut r = runtime(case);
        let [factory, universe] = edits(case);
        for action in [
            factory,
            universe,
            AppMessage::History {
                project: None,
                action: HistoryAction::Undo,
            },
            AppMessage::History {
                project: None,
                action: HistoryAction::Undo,
            },
            AppMessage::History {
                project: None,
                action: HistoryAction::Redo,
            },
            AppMessage::History {
                project: None,
                action: HistoryAction::Redo,
            },
        ] {
            r.mark_saved(P);
            let result = r.dispatch(action).unwrap();
            assert!(result.changed);
            assert!(r.state().is_modified(P));
            if result.revision > 2 {
                let focus = result.history.focus.unwrap();
                assert_eq!(focus.project, P);
                if matches!(result.revision, 3 | 6) {
                    assert_eq!(focus.target, Some(U));
                } else {
                    assert_eq!(focus.target, Some(F));
                }
            }
            assert_eq!(commands(&result), [false, false], "{case:?}");
            assert_eq!(generations(&r), [0, 0], "{case:?}");
        }
    }
}

#[test]
fn undo_and_redo_project_inputs_recompute_even_when_scope_documents_match() {
    for message in [
        AppMessage::Settings {
            project: P,
            target: None,
            action: SettingAction::replace::<settings::fields::IgnoreSurfaceConditions>(true),
        },
        AppMessage::Project {
            project: P,
            action: ProjectAction::SetContext {
                context: Some("other-game".into()),
            },
        },
    ] {
        let mut r = runtime(Case::Sum(10.0));
        for message in [
            message,
            AppMessage::History {
                project: None,
                action: HistoryAction::Undo,
            },
            AppMessage::History {
                project: None,
                action: HistoryAction::Redo,
            },
        ] {
            let result = r.dispatch(message).unwrap();
            assert!(result.changed);
            assert_eq!(generations(&r), [result.revision; 2]);
            assert_eq!(commands(&result), [true, true]);
        }
    }
}

#[test]
fn a_coefficient_draft_follows_its_term_across_a_visual_move() {
    let mut r = runtime(Case::TermOrder);
    let guard = r.edit_guard(P).unwrap();
    for (reorder, edit) in edits(Case::TermOrder)
        .into_iter()
        .zip(edits(Case::Coefficient))
    {
        assert!(r.dispatch(reorder).unwrap().changed);
        assert!(r.dispatch_checked(&guard, edit.clone()).unwrap().changed);
        assert_eq!(r.check_edit(&guard, &edit).unwrap_err().code, "stale-edit");
    }
}

#[test]
fn changed_inputs_invalidate_only_the_affected_scope_even_after_an_unseen_undo() {
    for case in [Case::Coefficient, Case::Amount] {
        let mut r = runtime(case);
        let [factory, universe] = edits(case);
        let before = r.state().read_snapshot();
        for (action, scope, versions) in [
            (factory, 0, [1, 0]),
            (universe, 1, [1, 2]),
            (
                AppMessage::History {
                    project: None,
                    action: HistoryAction::Undo,
                },
                1,
                [1, 3],
            ),
            (
                AppMessage::History {
                    project: None,
                    action: HistoryAction::Undo,
                },
                0,
                [4, 3],
            ),
            (
                AppMessage::History {
                    project: None,
                    action: HistoryAction::Redo,
                },
                0,
                [5, 3],
            ),
            (
                AppMessage::History {
                    project: None,
                    action: HistoryAction::Redo,
                },
                1,
                [5, 6],
            ),
        ] {
            let result = r.dispatch(action).unwrap();
            assert!(result.changed);
            assert_eq!(commands(&result), [scope == 0, scope == 1], "{case:?}");
            assert_eq!(generations(&r), versions, "{case:?}");
            if result.revision == 4 {
                assert_eq!(
                    r.state().read_snapshot().export_document(),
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
        let SolveStatus::Solved { cost: f, .. } = r.solve(P, F).unwrap().status else {
            panic!("factory should solve")
        };
        let SolveStatus::Solved { cost: u, .. } = r.solve(P, U).unwrap().status else {
            panic!("universe should solve")
        };
        [f, u]
    }
    for (case, old, new) in [
        (Case::TermOrder, 2.0, 2.0),
        (Case::Coefficient, 2.0, 6.0),
        (Case::Sum(1e16), 3.0, 3.0),
        (Case::Tiny, 1. / 32768., 1. / 32768.),
        (Case::Amount, 3.0, 6.0),
    ] {
        let mut r = runtime(case);
        let [factory, universe] = edits(case);
        assert_eq!(costs(&mut r), [old, old]);
        r.dispatch(factory).unwrap();
        assert_eq!(costs(&mut r), [new, old]);
        r.dispatch(universe).unwrap();
        assert_eq!(costs(&mut r), [new, new]);
    }
}

#[cfg(feature = "highs")]
#[test]
fn moving_a_cancellation_cannot_make_an_unsupplied_flow_feasible() {
    use metatorio_solver::FailureReason;
    let mut r = runtime(Case::Tiny);
    r.dispatch(AppMessage::edit(
        P,
        F,
        ScopeAction::ExternalInput(ExternalInputAction::Remove {
            input: ExternalInputId(4),
        }),
    ))
    .unwrap();
    r.dispatch(AppMessage::edit(
        P,
        U,
        ScopeAction::ExternalInput(ExternalInputAction::Remove {
            input: ExternalInputId(14),
        }),
    ))
    .unwrap();

    let check = |r: &mut Runtime| {
        assert!(matches!(r.solve(P, F).unwrap().into_result().status,
            SolveStatus::NotSolved { reason: FailureReason::Infeasible, no_provider, .. }
                if no_provider.len() == 1));
        assert!(matches!(r.solve(P, U).unwrap().into_result().status,
            SolveStatus::NotSolved { reason: FailureReason::Infeasible, no_provider, .. }
                if no_provider.len() == 1));
    };
    check(&mut r);
    for action in edits(Case::Tiny) {
        assert_eq!(commands(&r.dispatch(action).unwrap()), [false; 2]);
    }
    check(&mut r);
}
