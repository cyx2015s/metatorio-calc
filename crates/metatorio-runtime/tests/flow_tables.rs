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
