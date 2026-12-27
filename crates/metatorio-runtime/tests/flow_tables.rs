//! Shared target, expression and external input edits retain their public messages and diagnostics.
use metatorio_core::{DualVar, LocatedDualVar, Location};
use metatorio_runtime::*;
use serde_json::json;

const P: ProjectId = ProjectId(1);
const F: FactoryId = FactoryId(2);
const U: UniverseId = UniverseId(3);

fn base() -> AppDocument {
    serde_json::from_value(json!({"projects":[{
        "id":P, "context_id":"game", "factories":[{"id":F}], "universes":[{"id":U}]
    }]}))
    .unwrap()
}

fn ordinary(action: FactoryAction) -> AppMessage {
    AppMessage::Factory {
        project: P,
        factory: F,
        action,
    }
}
fn expression(action: TargetExpressionAction) -> AppMessage {
    ordinary(FactoryAction::TargetExpression(action))
}
fn external(action: ExternalInputAction) -> AppMessage {
    ordinary(FactoryAction::ExternalInput(action))
}
fn located(action: UniverseAction) -> AppMessage {
    AppMessage::Universe {
        project: P,
        universe: U,
        action,
    }
}
fn space(flow: DualVar) -> LocatedDualVar {
    LocatedDualVar::new(Location::Space, flow)
}

#[test]
fn expression_import_reserves_explicit_ids_in_order_and_undoes_as_a_unit() {
    let mut state = RuntimeState::new(base()).unwrap();
    let term = |id| TargetTerm {
        id: TargetTermId(id),
        flow: DualVar::Heat,
        coefficient: -2.0,
    };
    let add = expression(TargetExpressionAction::Add {
        expression: TargetExpression {
            id: TargetExpressionId(7),
            constant: 0.0,
            terms: vec![term(0), term(8), term(8), term(F.0)],
        },
    });
    let before = state.document().clone();
    let receipt = state.dispatch(add.clone()).unwrap();
    let ids = &receipt.created.target_terms;
    assert_eq!(receipt.created.target_expressions, [TargetExpressionId(7)]);
    assert_eq!(ids[1], TargetTermId(8));
    assert_eq!(
        ids.iter().collect::<std::collections::HashSet<_>>().len(),
        4
    );
    assert!(ids.iter().all(|id| id.0 > U.0 && id.0 != 7));
    let rows = &state.document().projects[0].factories[0].target_expressions;
    assert_eq!(rows[0].terms.iter().map(|t| t.id).collect::<Vec<_>>(), *ids);
    let after = state.document().clone();
    assert_eq!(
        state.dispatch(add).unwrap_err(),
        RuntimeError::DuplicateId("目标表达式")
    );
    let duplicate = expression(TargetExpressionAction::AddTerm {
        expression: TargetExpressionId(7),
        term: term(8),
    });
    assert_eq!(
        state.dispatch(duplicate).unwrap_err(),
        RuntimeError::DuplicateId("目标项")
    );
    assert_eq!(state.document(), &after);
    state.undo().unwrap();
    assert_eq!(state.document(), &before);
    state.redo().unwrap();
    assert_eq!(state.document(), &after);
}

#[test]
fn add_shortcuts_and_located_terms_preserve_created_ids_recompute_and_noop() {
    let mut state = RuntimeState::new(base()).unwrap();
    let receipt = state
        .dispatch(ordinary(FactoryAction::Flow(FlowAction::AddToTarget {
            flow: DualVar::Electricity,
            amount: -1.0,
        })))
        .unwrap();
    let target = receipt.created.targets[0];
    assert!(receipt.commands.iter().any(|c| matches!(
        c,
        RuntimeCommand::Recompute {
            project: P,
            factory: F
        }
    )));
    let duplicate = ordinary(FactoryAction::Target(TargetAction::Add {
        target: FlowTarget {
            id: target,
            flow: DualVar::Heat,
            amount: 0.0,
        },
    }));
    assert_eq!(
        state.dispatch(duplicate).unwrap_err(),
        RuntimeError::DuplicateId("目标")
    );
    let expression = state
        .dispatch(located(UniverseAction::AddTargetExpression))
        .unwrap()
        .created
        .target_expressions[0];
    let receipt = state
        .dispatch(located(UniverseAction::AddTargetExpressionTerm {
            expression,
            flow: space(DualVar::Heat),
        }))
        .unwrap();
    assert!(receipt.commands.iter().any(|c| matches!(
        c,
        RuntimeCommand::RecomputeUniverse {
            project: P,
            universe: U
        }
    )));
    let term = receipt.created.target_terms[0];
    let set = |coefficient| {
        located(UniverseAction::SetTargetExpressionTermCoefficient {
            expression,
            term,
            coefficient,
        })
    };
    let noop = state.dispatch(set(1.0)).unwrap();
    assert!(!noop.changed && noop.commands.is_empty() && noop.revision == receipt.revision);
    let before = state.document().clone();
    state.dispatch(set(-2.0)).unwrap();
    let project = &state.document().projects[0];
    assert_eq!(project.factories[0].targets[0].id, target);
    let item = &project.universes[0].target_expressions[0];
    assert_eq!(item.constant, 1.0);
    assert_eq!(item.terms[0].coefficient, -2.0);
    state.undo().unwrap();
    assert_eq!(state.document(), &before);
    let remove = located(UniverseAction::RemoveTargetExpressionTerm { expression, term });
    state.dispatch(remove.clone()).unwrap();
    assert_eq!(
        state.dispatch(remove).unwrap_err(),
        RuntimeError::InvalidValue("目标表达式项不存在".into())
    );
}

#[test]
fn duplicate_flow_precedes_duplicate_id_and_missing_row_errors_keep_their_order() {
    let mut state = RuntimeState::new(base()).unwrap();
    let add = |id, flow| {
        external(ExternalInputAction::Add {
            input: ExternalInput {
                id: ExternalInputId(id),
                flow,
                penalty: 3.0,
            },
        })
    };
    state.dispatch(add(10, DualVar::Electricity)).unwrap();
    state.dispatch(add(11, DualVar::Heat)).unwrap();
    state
        .dispatch(located(UniverseAction::AddExternalInput {
            flow: space(DualVar::Heat),
            penalty: 0.0,
        }))
        .unwrap();
    let before = state.document().clone();
    let alias = state.dispatch(add(10, DualVar::HeatSupply)).unwrap();
    assert_eq!(
        alias.existing_external_input.unwrap().id,
        ExternalInputId(11)
    );
    assert_eq!(
        state
            .dispatch(add(10, DualVar::heat_at(165.0)))
            .unwrap_err(),
        RuntimeError::DuplicateId("外部输入")
    );
    let input = ExternalInputId(9999);
    let missing = external(ExternalInputAction::SetFlow {
        input,
        flow: DualVar::Heat,
    });
    assert!(
        matches!(state.dispatch(missing),Err(RuntimeError::InvalidValue(s)) if s.contains("#11"))
    );
    let missing = located(UniverseAction::SetExternalInputFlow {
        input,
        flow: space(DualVar::Heat),
    });
    assert_eq!(
        state.dispatch(missing).unwrap_err(),
        RuntimeError::InvalidOperation("找不到物品")
    );
    assert_eq!(state.document(), &before);
}

#[test]
fn every_insertion_path_rejects_nonfinite_values_without_publishing() {
    let mut state = RuntimeState::new(base()).unwrap();
    let id = state
        .dispatch(expression(TargetExpressionAction::Add {
            expression: TargetExpression::default(),
        }))
        .unwrap()
        .created
        .target_expressions[0];
    let before = state.document().clone();
    let term = TargetTerm {
        flow: DualVar::Heat,
        coefficient: f64::NEG_INFINITY,
        ..Default::default()
    };
    for message in [
        ordinary(FactoryAction::Target(TargetAction::Add {
            target: FlowTarget {
                flow: DualVar::Heat,
                amount: f64::NAN,
                ..Default::default()
            },
        })),
        ordinary(FactoryAction::Flow(FlowAction::AddToTarget {
            flow: DualVar::Heat,
            amount: f64::INFINITY,
        })),
        located(UniverseAction::AddTarget {
            flow: space(DualVar::Heat),
            amount: f64::NAN,
        }),
        expression(TargetExpressionAction::Add {
            expression: TargetExpression {
                constant: f64::NAN,
                ..Default::default()
            },
        }),
        expression(TargetExpressionAction::Add {
            expression: TargetExpression {
                terms: vec![term.clone()],
                ..Default::default()
            },
        }),
        expression(TargetExpressionAction::AddTerm {
            expression: id,
            term,
        }),
    ] {
        assert!(matches!(
            state.dispatch(message),
            Err(RuntimeError::InvalidValue(_))
        ));
        assert_eq!(state.revision, 1);
        assert_eq!(state.document(), &before);
    }
    state.undo().unwrap();
    assert_eq!(state.document(), &base());
}

#[test]
fn adding_an_individual_term_checks_the_flow_when_a_catalog_is_installed() {
    let mut runtime = Runtime::from_document(base()).unwrap();
    runtime.install_context(
        "game".into(),
        metatorio_data::store::PrototypeStore::load(&json!({})).unwrap(),
    );
    let id = runtime
        .dispatch(expression(TargetExpressionAction::Add {
            expression: TargetExpression::default(),
        }))
        .unwrap()
        .created
        .target_expressions[0];
    let add = |flow| {
        expression(TargetExpressionAction::AddTerm {
            expression: id,
            term: TargetTerm {
                flow,
                coefficient: 0.0,
                ..Default::default()
            },
        })
    };
    let before = runtime.state.document().clone();
    for flow in [
        DualVar::Unknown,
        DualVar::Item(metatorio_core::IdWithQuality::new(
            "not-installed",
            "normal",
        )),
    ] {
        assert!(
            matches!(runtime.dispatch(add(flow)), Err(RuntimeError::Diagnostic(d)) if d.code=="invalid-flow")
        );
        assert_eq!(runtime.state.document(), &before);
    }
    assert!(
        runtime
            .dispatch(add(DualVar::Custom {
                name: "extension".into()
            }))
            .unwrap()
            .changed
    );
}

#[test]
fn duplicate_expression_moves_keep_attachments_and_cannot_redirect_term_edits() {
    #[derive(Clone, PartialEq, Debug)]
    struct Tag;
    impl state::SessionComponent for Tag {}

    // A legacy DTO can name two expressions and their terms identically.
    // The first occurrence owns the address, not the other row's attachments.
    let expression_id = TargetExpressionId(10);
    let term = TargetTermId(11);
    let draft = || {
        expression(TargetExpressionAction::SetTermCoefficient {
            expression: expression_id,
            term,
            coefficient: 7.,
        })
    };
    for action in [
        TargetExpressionAction::Reorder {
            expression: expression_id,
            position: 1,
        },
        TargetExpressionAction::Remove {
            expression: expression_id,
        },
    ] {
        let mut doc = base();
        doc.projects[0].factories[0].target_expressions = [1., 2.]
            .map(|constant| TargetExpression {
                id: expression_id,
                constant,
                terms: vec![TargetTerm {
                    id: term,
                    flow: DualVar::Electricity,
                    coefficient: 1.,
                }],
            })
            .to_vec();
        let mut runtime = Runtime::from_document(doc).unwrap();
        let scope = runtime
            .state
            .scope_entity(P, analysis::AnalysisScope::Factory(F))
            .unwrap();
        let current = |s: &RuntimeState| {
            let expr = s.child_entity(scope, expression_id).unwrap();
            s.child_entity(expr, term).unwrap()
        };
        let first = current(&runtime.state);
        runtime
            .state
            .edit_components(&runtime.state.read_snapshot(), "标注", |e| {
                e.set(first, Tag)
            })
            .unwrap();
        let old = runtime.edit_guard(P).unwrap();
        runtime.dispatch(expression(action)).unwrap();
        assert!(runtime.dispatch_checked(&old, draft()).is_err());
        let second = current(&runtime.state);
        assert_ne!(first, second);
        assert_eq!(runtime.state.world().get::<Tag>(second), None);
        let next = runtime.edit_guard(P).unwrap();
        runtime.state.undo().unwrap();
        assert!(runtime.dispatch_checked(&next, draft()).is_err());
        assert_eq!(
            runtime.state.world().get::<Tag>(current(&runtime.state)),
            Some(&Tag)
        );
        let restored = runtime.edit_guard(P).unwrap();
        runtime.state.redo().unwrap();
        assert!(runtime.dispatch_checked(&restored, draft()).is_err());
        assert_eq!(current(&runtime.state), second);
    }
}

#[test]
fn each_rebound_leaf_invalidates_drafts_even_if_the_numbers_match() {
    let mut doc = base();
    let u = &mut doc.projects[0].universes[0];
    let target = TargetId(10);
    let input = ExternalInputId(10);
    let expression = TargetExpressionId(10);
    let term = TargetTermId(10);
    let mut terms = Vec::new();
    for flow in [space(DualVar::Heat), space(DualVar::Electricity)] {
        u.targets.push(FlowTarget {
            id: target,
            flow: flow.clone(),
            amount: 1.,
        });
        u.external_inputs.push(LocatedExternalInput {
            id: input,
            flow: flow.clone(),
            penalty: 1.,
        });
        terms.push(TargetTerm {
            id: term,
            flow,
            coefficient: 1.,
        });
    }
    u.target_expressions.push(TargetExpression {
        id: expression,
        constant: 1.,
        terms,
    });
    use UniverseAction as A;
    for (reorder, remove, draft) in [
        (
            A::ReorderTarget {
                target,
                position: 1,
            },
            A::RemoveTarget { target },
            A::SetTargetAmount { target, amount: 5. },
        ),
        (
            A::ReorderExternalInput { input, position: 1 },
            A::RemoveExternalInput { input },
            A::SetExternalInputPenalty { input, penalty: 5. },
        ),
        (
            A::ReorderTargetExpressionTerm {
                expression,
                term,
                position: 1,
            },
            A::RemoveTargetExpressionTerm { expression, term },
            A::SetTargetExpressionTermCoefficient {
                expression,
                term,
                coefficient: 5.,
            },
        ),
    ] {
        for change in [reorder, remove] {
            let mut runtime = Runtime::from_document(doc.clone()).unwrap();
            for step in [
                located(change),
                AppMessage::History(HistoryAction::Undo),
                AppMessage::History(HistoryAction::Redo),
            ] {
                let guard = runtime.edit_guard(P).unwrap();
                let result = runtime.dispatch(step).unwrap();
                assert!(result.changed);
                assert_eq!(
                    runtime
                        .state
                        .generations()
                        .solve(P, analysis::AnalysisScope::Universe(U)),
                    Some(result.revision)
                );
                assert!(
                    runtime
                        .dispatch_checked(&guard, located(draft.clone()))
                        .is_err()
                );
            }
        }
    }
}

#[test]
fn renaming_and_editing_a_constant_and_a_term_keep_independent_guards() {
    let expr = TargetExpressionId(10);
    let term = TargetTermId(11);
    let mut doc = base();
    doc.projects[0].factories[0]
        .target_expressions
        .push(TargetExpression {
            id: expr,
            constant: 1.,
            terms: vec![TargetTerm {
                id: term,
                flow: DualVar::Electricity,
                coefficient: 1.,
            }],
        });
    let mut runtime = Runtime::from_document(doc).unwrap();
    for (i, reverse) in [(2., false), (3., true)] {
        let old = runtime.edit_guard(P).unwrap();
        assert!(
            runtime
                .dispatch_checked(
                    &old,
                    ordinary(FactoryAction::SetName {
                        name: format!("工厂 {i}")
                    })
                )
                .unwrap()
                .changed
        );
        let mut edits = [
            expression(TargetExpressionAction::SetConstant {
                expression: expr,
                constant: i,
            }),
            expression(TargetExpressionAction::SetTermCoefficient {
                expression: expr,
                term,
                coefficient: i,
            }),
        ];
        if reverse {
            edits.reverse();
        }
        for msg in edits {
            assert!(runtime.dispatch_checked(&old, msg.clone()).unwrap().changed);
            assert!(runtime.dispatch_checked(&old, msg).is_err());
        }
    }
}
