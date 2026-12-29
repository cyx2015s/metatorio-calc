//! Target, expression and external input edits share actions across both scopes.
use metatorio_core::{DualVar, LocatedDualVar, Location};
use metatorio_runtime::*;
use serde_json::json;

const P: ProjectId = ProjectId(1);
const F: FactoryId = FactoryId(2);
const U: UniverseId = UniverseId(3);

fn base() -> AppDocument {
    serde_json::from_value(
        json!({"schema_version":{"game":"factorio","requires":[]},"projects":[{
            "id":P, "context_id":"game", "factories":[{"id":F}], "universes":[{"id":U}]
        }]}),
    )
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
    ordinary(FactoryAction::Table(TableAction::TargetExpression(action)))
}
fn external(action: ExternalInputAction) -> AppMessage {
    ordinary(FactoryAction::Table(TableAction::ExternalInput(action)))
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

const FACTORY: analysis::AnalysisScope = analysis::AnalysisScope::Factory(F);
const UNIVERSE: analysis::AnalysisScope = analysis::AnalysisScope::Universe(U);

#[test]
fn expression_import_reserves_explicit_ids_in_order_and_undoes_as_a_unit() {
    let mut state = RuntimeState::new(base()).unwrap();
    let term = |id, flow| ExpressionTerm {
        id: Some(TargetTermId(id)),
        flow,
        coefficient: -2.0,
    };
    let add = expression(TargetExpressionAction::Add {
        id: Some(TargetExpressionId(7)),
        constant: 0.0,
        terms: vec![
            term(0, DualVar::Heat),
            term(8, DualVar::Electricity),
            term(8, DualVar::HeatSupply),
            term(F.0, DualVar::heat_at(165.)),
        ],
    });
    assert_eq!(state.read_scope(P, FACTORY).unwrap().expression_count(), 0);
    let receipt = state.dispatch(add.clone()).unwrap();
    let ids = &receipt.created.target_terms;
    assert_eq!(receipt.created.target_expressions, [TargetExpressionId(7)]);
    assert_eq!(ids[1], TargetTermId(8));
    assert_eq!(
        ids.iter().collect::<std::collections::HashSet<_>>().len(),
        4
    );
    assert!(ids.iter().all(|id| id.0 > U.0 && id.0 != 7));
    let after = state.read_snapshot();
    let saved = after.scope(P, FACTORY).unwrap();
    assert_eq!(saved.expression_id(0), Some(TargetExpressionId(7)));
    assert_eq!(saved.expression_constant(0), Some(0.));
    assert_eq!(saved.term_count(0), Some(ids.len()));
    assert_eq!(saved.term_count(1), None);
    for (i, &term) in ids.iter().enumerate() {
        assert_eq!(saved.term_id(0, i), Some(term));
    }
    assert_eq!(
        state.dispatch(add).unwrap_err(),
        RuntimeError::DuplicateId("目标表达式")
    );
    let duplicate = expression(TargetExpressionAction::AddTerm {
        expression: TargetExpressionId(7),
        id: Some(TargetTermId(8)),
        flow: DualVar::Heat,
        coefficient: -2.,
    });
    assert_eq!(
        state.dispatch(duplicate).unwrap_err(),
        RuntimeError::DuplicateId("目标项")
    );
    assert!(after.is_current(&state));
    assert_eq!(
        state.read_scope(P, FACTORY).unwrap().term_count(0),
        Some(ids.len())
    );
    state.undo().unwrap();
    assert_eq!(state.read_scope(P, FACTORY).unwrap().expression_count(), 0);
    assert_eq!(state.read_snapshot().export_document(), base());
    state.redo().unwrap();
    assert_eq!(
        state.read_snapshot().export_document(),
        after.export_document()
    );
}

#[test]
fn expression_flows_are_unique_per_equation_even_offline() {
    fn check<T: Clone>(
        scope: analysis::AnalysisScope,
        message: impl Fn(TargetExpressionAction<T>) -> AppMessage,
        flows: &[T],
    ) {
        use TargetExpressionAction::*;
        let mut state = RuntimeState::new(base()).unwrap();
        let add = |flows: &[T]| {
            message(Add {
                id: None,
                constant: 1.,
                terms: flows
                    .iter()
                    .cloned()
                    .map(|flow| ExpressionTerm {
                        id: None,
                        flow,
                        coefficient: 1.,
                    })
                    .collect(),
            })
        };
        let reject = |state: &mut RuntimeState, edit| {
            let before = state.checkpoint();
            assert_eq!(
                state.dispatch(edit).unwrap_err(),
                RuntimeError::DuplicateExpressionFlow
            );
            assert_eq!(state.checkpoint(), before);
        };
        let mut duplicates = flows.to_vec();
        duplicates.push(flows[0].clone());
        reject(&mut state, add(&duplicates));
        let created = state.dispatch(add(flows)).unwrap().created;
        let expression = created.target_expressions[0];
        let term = created.target_terms[0];
        let view = state.read_scope(P, scope).unwrap();
        assert_eq!(view.term_count(0), Some(flows.len()));

        // The same resource may occur in a different equation. A rejected
        // insertion or an idempotent selection must preserve that redo.
        state.dispatch(add(&flows[..1])).unwrap();
        state.undo().unwrap();
        let before = state.read_snapshot();
        let change = |flow| {
            message(SetTermFlow {
                expression,
                term,
                flow,
            })
        };
        assert!(!state.dispatch(change(flows[0].clone())).unwrap().changed);
        reject(&mut state, change(flows[1].clone()));
        reject(
            &mut state,
            message(AddTerm {
                expression,
                id: None,
                flow: flows[0].clone(),
                coefficient: 0.,
            }),
        );
        assert!(before.is_current(&state));
        assert!(state.redo().unwrap().changed);
        assert_eq!(state.read_scope(P, scope).unwrap().expression_count(), 2);
    }
    let water = |temperature: [i32; 2]| DualVar::Fluid {
        name: "water".into(),
        temperature: temperature.map(Into::into),
    };
    let flows = [
        water([15, 100]),
        water([15, 165]),
        water([100, 165]),
        DualVar::Item(metatorio_core::IdWithQuality::new("gear", "normal")),
        DualVar::Item(metatorio_core::IdWithQuality::new("gear", "rare")),
        DualVar::Heat,
        DualVar::HeatSupply,
        DualVar::heat_at(165.),
        DualVar::heat_at(165.5),
    ];
    check(FACTORY, expression, &flows);
    let mut remote: Vec<_> = flows.iter().cloned().map(space).collect();
    remote.push(LocatedDualVar::new(
        Location::planet("nauvis"),
        flows[0].clone(),
    ));
    check(
        UNIVERSE,
        |action| located(UniverseAction::Table(TableAction::TargetExpression(action))),
        &remote,
    );
}

#[test]
fn add_shortcuts_and_located_terms_preserve_created_ids_recompute_and_noop() {
    let mut state = RuntimeState::new(base()).unwrap();
    let receipt = state
        .dispatch(ordinary(FactoryAction::Table(TableAction::Target(
            TargetAction::add(DualVar::Electricity, -1.0),
        ))))
        .unwrap();
    let target = receipt.created.targets[0];
    assert!(receipt.commands.iter().any(|c| matches!(
        c,
        RuntimeCommand::Recompute {
            project: P,
            target: metatorio_runtime::analysis::AnalysisScope::Factory(F)
        }
    )));
    let duplicate = ordinary(FactoryAction::Table(TableAction::Target(
        TargetAction::Add {
            id: Some(target),
            flow: DualVar::Heat,
            amount: 0.0,
        },
    )));
    assert_eq!(
        state.dispatch(duplicate).unwrap_err(),
        RuntimeError::DuplicateId("目标")
    );
    let expression = state
        .dispatch(located(UniverseAction::Table(
            TableAction::TargetExpression(TargetExpressionAction::Add {
                id: None,
                constant: 1.0,
                terms: vec![],
            }),
        )))
        .unwrap()
        .created
        .target_expressions[0];
    let receipt = state
        .dispatch(located(UniverseAction::Table(
            TableAction::TargetExpression(TargetExpressionAction::AddTerm {
                id: None,
                expression,
                flow: space(DualVar::Heat),
                coefficient: 1.0,
            }),
        )))
        .unwrap();
    assert!(receipt.commands.iter().any(|c| matches!(
        c,
        RuntimeCommand::Recompute {
            project: P,
            target: metatorio_runtime::analysis::AnalysisScope::Universe(U)
        }
    )));
    let term = receipt.created.target_terms[0];
    let set = |coefficient| {
        located(UniverseAction::Table(TableAction::TargetExpression(
            TargetExpressionAction::SetTermCoefficient {
                expression,
                term,
                coefficient,
            },
        )))
    };
    let noop = state.dispatch(set(1.0)).unwrap();
    assert!(!noop.changed && noop.commands.is_empty() && noop.revision == receipt.revision);
    let factory = state.read_scope(P, FACTORY).unwrap();
    assert_eq!(factory.target_id(0), Some(target));
    assert_eq!(factory.target(0), (None, &DualVar::Electricity, -1.));
    let scope = state.read_scope(P, UNIVERSE).unwrap();
    let parent = state.child_entity(scope.entity(), expression).unwrap();
    let entity = state.child_entity(parent, term).unwrap();
    let check = |s: &RuntimeState, coefficient| {
        let u = s.read_scope(P, UNIVERSE).unwrap();
        assert_eq!(u.expression_constant(0), Some(1.0));
        assert_eq!(u.term_count(0), Some(1));
        assert_eq!(u.term_id(0, 0), Some(term));
        assert_eq!(s.child_entity(parent, term), Some(entity));
        let item = s.world().get::<TargetTerm<LocatedDualVar>>(entity).unwrap();
        assert_eq!(item.flow, space(DualVar::Heat));
        assert_eq!(item.coefficient, coefficient);
    };
    check(&state, 1.);
    state.dispatch(set(-2.0)).unwrap();
    check(&state, -2.);
    state.undo().unwrap();
    check(&state, 1.);
    let remove = located(UniverseAction::Table(TableAction::TargetExpression(
        TargetExpressionAction::RemoveTerm { expression, term },
    )));
    state.dispatch(remove.clone()).unwrap();
    assert_eq!(
        state.read_scope(P, UNIVERSE).unwrap().term_count(0),
        Some(0)
    );
    assert!(!state.world().contains(entity));
    assert_eq!(
        state.dispatch(remove).unwrap_err(),
        RuntimeError::TargetTermNotFound(term)
    );
}

#[test]
fn additions_find_an_existing_quote_but_edits_require_the_addressed_row_in_both_scopes() {
    let mut state = RuntimeState::new(base()).unwrap();
    let add = |id, flow| {
        external(ExternalInputAction::Add {
            id: Some(ExternalInputId(id)),
            flow,
            penalty: 3.0,
        })
    };
    state.dispatch(add(10, DualVar::Electricity)).unwrap();
    state.dispatch(add(11, DualVar::Heat)).unwrap();
    state
        .dispatch(located(UniverseAction::Table(TableAction::ExternalInput(
            ExternalInputAction::add(space(DualVar::Heat), 0.0),
        ))))
        .unwrap();
    let before = state.read_snapshot();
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
    assert_eq!(
        state.dispatch(missing).unwrap_err(),
        RuntimeError::ExternalInputNotFound(input)
    );
    let missing = located(UniverseAction::Table(TableAction::ExternalInput(
        ExternalInputAction::SetFlow {
            input,
            flow: space(DualVar::Heat),
        },
    )));
    assert_eq!(
        state.dispatch(missing).unwrap_err(),
        RuntimeError::ExternalInputNotFound(input)
    );
    assert!(before.is_current(&state));
    let f = state.read_scope(P, FACTORY).unwrap();
    assert_eq!(f.external_input_count(), 2);
    assert_eq!(f.external_input(1), (None, &DualVar::Heat, 3.));
    let u = state.read_scope(P, UNIVERSE).unwrap();
    assert_eq!(u.external_input_count(), 1);
    assert_eq!(
        u.external_input(0),
        (Some(&Location::Space), &DualVar::Heat, 0.)
    );
}

#[test]
fn every_insertion_path_rejects_nonfinite_values_without_publishing() {
    let mut state = RuntimeState::new(base()).unwrap();
    let id = state
        .dispatch(expression(TargetExpressionAction::Add {
            id: None,
            constant: 1.0,
            terms: vec![],
        }))
        .unwrap()
        .created
        .target_expressions[0];
    let before = state.read_snapshot();
    let term = ExpressionTerm {
        id: None,
        flow: DualVar::Heat,
        coefficient: f64::NEG_INFINITY,
    };
    for message in [
        ordinary(FactoryAction::Table(TableAction::Target(
            TargetAction::Add {
                id: None,
                flow: DualVar::Heat,
                amount: f64::NAN,
            },
        ))),
        ordinary(FactoryAction::Table(TableAction::Target(
            TargetAction::add(DualVar::Heat, f64::INFINITY),
        ))),
        located(UniverseAction::Table(TableAction::Target(
            TargetAction::add(space(DualVar::Heat), f64::NAN),
        ))),
        expression(TargetExpressionAction::Add {
            id: None,
            constant: f64::NAN,
            terms: vec![],
        }),
        expression(TargetExpressionAction::Add {
            id: None,
            constant: 1.,
            terms: vec![term.clone()],
        }),
        expression(TargetExpressionAction::AddTerm {
            expression: id,
            id: term.id,
            flow: term.flow,
            coefficient: term.coefficient,
        }),
    ] {
        assert!(matches!(
            state.dispatch(message),
            Err(RuntimeError::InvalidValue(_))
        ));
        assert_eq!(state.revision(), 1);
        assert!(before.is_current(&state));
        for scope in [FACTORY, UNIVERSE] {
            let view = state.read_scope(P, scope).unwrap();
            assert_eq!(view.target_count(), 0);
            assert_eq!(view.expression_count(), usize::from(scope == FACTORY));
        }
        assert_eq!(state.read_scope(P, FACTORY).unwrap().term_count(0), Some(0));
    }
    state.undo().unwrap();
    assert_eq!(state.read_snapshot().export_document(), base());
}

#[test]
fn adding_an_individual_term_checks_the_flow_when_a_catalog_is_installed() {
    let mut runtime = Runtime::from_document(base()).unwrap();
    runtime
        .install_context(
            "game".into(),
            metatorio_data::store::PrototypeStore::load(&json!({})).unwrap(),
        )
        .unwrap();
    let id = runtime
        .dispatch(expression(TargetExpressionAction::Add {
            id: None,
            constant: 1.0,
            terms: vec![],
        }))
        .unwrap()
        .created
        .target_expressions[0];
    let add = |flow| {
        expression(TargetExpressionAction::AddTerm {
            expression: id,
            id: None,
            flow,
            coefficient: 0.0,
        })
    };
    let before = runtime.state().read_snapshot();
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
        assert!(before.is_current(runtime.state()));
        assert_eq!(
            runtime
                .state()
                .read_scope(P, FACTORY)
                .unwrap()
                .term_count(0),
            Some(0)
        );
    }
    assert!(
        runtime
            .dispatch(add(DualVar::Custom {
                name: "extension".into()
            }))
            .unwrap()
            .changed
    );
    assert_eq!(
        runtime
            .state()
            .read_scope(P, FACTORY)
            .unwrap()
            .term_count(0),
        Some(1)
    );
}

#[test]
fn duplicate_expression_moves_keep_attachments_and_cannot_redirect_term_edits() {
    #[derive(Clone, PartialEq, Debug)]
    struct Tag;
    impl state::SessionComponent for Tag {}

    // A legacy DTO can name two expressions and their terms identically.
    // Import repairs the conflicting sibling ID before opening the workspace.
    // Terms under distinct parents may safely keep the same file ID.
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
        let scope = runtime.state().read_scope(P, FACTORY).unwrap().entity();
        let view = runtime.state().read_scope(P, FACTORY).unwrap();
        let other = view.expression_id(1).unwrap();
        assert_ne!(other, expression_id);
        assert_eq!(view.term_id(1, 0), Some(term));
        let leaf = |s: &RuntimeState, parent| {
            let expr = s.child_entity(scope, parent)?;
            s.child_entity(expr, term)
        };
        let first = leaf(runtime.state(), expression_id).unwrap();
        let second = leaf(runtime.state(), other).unwrap();
        assert_ne!(first, second);
        runtime
            .edit_components(&runtime.state().read_snapshot(), "标注", |e| {
                e.set(first, Tag)
            })
            .unwrap();
        let old = runtime.edit_guard(P).unwrap();
        let removing = matches!(action, TargetExpressionAction::Remove { .. });
        let version = runtime
            .state()
            .read_scope(P, FACTORY)
            .unwrap()
            .solve_version();
        runtime.dispatch(expression(action)).unwrap();
        let view = runtime.state().read_scope(P, FACTORY).unwrap();
        assert_eq!(view.expression_id(0), Some(other));
        assert_eq!(view.expression_constant(0), Some(2.));
        assert_eq!(view.expression_constant(1), (!removing).then_some(1.));
        assert_eq!(
            leaf(runtime.state(), expression_id),
            (!removing).then_some(first)
        );
        assert_eq!(leaf(runtime.state(), other), Some(second));
        assert_eq!(runtime.state().world().get::<Tag>(second), None);
        assert_eq!(runtime.state().world().contains(first), !removing);
        if removing {
            assert_ne!(view.solve_version(), version);
            assert!(runtime.dispatch_checked(&old, draft()).is_err());
            let next = runtime.edit_guard(P).unwrap();
            runtime.undo().unwrap();
            assert!(runtime.dispatch_checked(&next, draft()).is_err());
            assert!(runtime.dispatch_checked(&old, draft()).is_err());
            let restored = leaf(runtime.state(), expression_id).unwrap();
            assert_eq!(runtime.state().world().get::<Tag>(restored), Some(&Tag));
            let new_guard = runtime.edit_guard(P).unwrap();
            runtime.redo().unwrap();
            assert!(runtime.dispatch_checked(&new_guard, draft()).is_err());
            assert!(leaf(runtime.state(), expression_id).is_none());
        } else {
            assert_eq!(view.solve_version(), version);
            assert_eq!(runtime.state().world().get::<Tag>(first), Some(&Tag));
            runtime.dispatch_checked(&old, draft()).unwrap();
            let view = runtime.state().read_scope(P, FACTORY).unwrap();
            assert_eq!(view.terms(1).next().unwrap().2, 7.);
            assert_eq!(view.terms(0).next().unwrap().2, 1.);
        }
        assert_eq!(leaf(runtime.state(), other), Some(second));
        assert_eq!(runtime.state().world().get::<Tag>(second), None);
    }
}

#[test]
fn repaired_leaves_keep_drafts_over_reorder_and_reject_stale_writes_on_removal() {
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

    // Both terms share a file ID. Changing the first to the second's flow
    // must still see the other entity and leave the original row untouched.
    let mut state = RuntimeState::new(doc.clone()).unwrap();
    let before = state.read_snapshot();
    assert_eq!(
        state
            .dispatch(located(UniverseAction::Table(
                TableAction::TargetExpression(TargetExpressionAction::SetTermFlow {
                    expression,
                    term,
                    flow: space(DualVar::Electricity),
                })
            )))
            .unwrap_err(),
        RuntimeError::DuplicateExpressionFlow
    );
    assert!(before.is_current(&state));

    for (table, (reorder, remove, draft)) in [
        (
            UniverseAction::Table(TableAction::Target(TargetAction::Reorder {
                target,
                position: 1,
            })),
            UniverseAction::Table(TableAction::Target(TargetAction::Remove { target })),
            UniverseAction::Table(TableAction::Target(TargetAction::SetAmount {
                target,
                amount: 5.,
            })),
        ),
        (
            UniverseAction::Table(TableAction::ExternalInput(ExternalInputAction::Reorder {
                input,
                position: 1,
            })),
            UniverseAction::Table(TableAction::ExternalInput(ExternalInputAction::Remove {
                input,
            })),
            UniverseAction::Table(TableAction::ExternalInput(
                ExternalInputAction::SetPenalty { input, penalty: 5. },
            )),
        ),
        (
            UniverseAction::Table(TableAction::TargetExpression(
                TargetExpressionAction::ReorderTerm {
                    expression,
                    term,
                    position: 1,
                },
            )),
            UniverseAction::Table(TableAction::TargetExpression(
                TargetExpressionAction::RemoveTerm { expression, term },
            )),
            UniverseAction::Table(TableAction::TargetExpression(
                TargetExpressionAction::SetTermCoefficient {
                    expression,
                    term,
                    coefficient: 5.,
                },
            )),
        ),
    ]
    .into_iter()
    .enumerate()
    {
        let mut runtime = Runtime::from_document(doc.clone()).unwrap();
        let view = runtime.state().read_scope(P, UNIVERSE).unwrap();
        assert_eq!(view.target_id(0), Some(target));
        assert_eq!(view.external_input_id(0), Some(input));
        assert_eq!(view.term_id(0, 0), Some(term));
        assert_ne!(view.target_id(1), Some(target));
        assert_ne!(view.external_input_id(1), Some(input));
        assert_ne!(view.term_id(0, 1), Some(term));
        let version = view.solve_version();
        let before = runtime.edit_guard(P).unwrap();
        assert!(runtime.dispatch(located(reorder)).unwrap().changed);
        let view = runtime.state().read_scope(P, UNIVERSE).unwrap();
        assert_eq!(view.solve_version(), version);
        runtime
            .dispatch_checked(&before, located(draft.clone()))
            .unwrap();
        let view = runtime.state().read_scope(P, UNIVERSE).unwrap();
        let values: Vec<_> = match table {
            0 => (0..view.target_count()).map(|i| view.target(i).2).collect(),
            1 => (0..view.external_input_count())
                .map(|i| view.external_input(i).2)
                .collect(),
            _ => view.terms(0).map(|(_, _, v)| v).collect(),
        };
        assert_eq!(values, [1., 5.]);
        let edited = runtime.edit_guard(P).unwrap();
        for step in [
            located(remove),
            AppMessage::History(HistoryAction::Undo),
            AppMessage::History(HistoryAction::Redo),
        ] {
            let guard = runtime.edit_guard(P).unwrap();
            let result = runtime.dispatch(step).unwrap();
            assert!(result.changed);
            let view = runtime.state().read_scope(P, UNIVERSE).unwrap();
            assert_eq!(view.solve_version(), result.revision);
            for stale in [&guard, &edited] {
                assert!(
                    runtime
                        .dispatch_checked(stale, located(draft.clone()))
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
                    AppMessage::edit(
                        P,
                        F,
                        ScopeAction::SetName {
                            name: format!("工厂 {i}")
                        }
                    )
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
