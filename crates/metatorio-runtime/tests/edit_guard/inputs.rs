//! Two blur events can be sent from a single displayed revision. Losing
//! the second edit, or silently upgrading its guard to the newest one,
//! makes rapid tabbing across a list unsafe.
use super::*;
use metatorio_core::{DualVar, LocatedDualVar, Location};

fn inputs() -> Runtime {
    let mut doc = document();
    let p = &mut doc.projects[0];
    fn populate<F: Clone>(
        targets: &mut Vec<FlowTarget<F>>,
        mut price: impl FnMut(ExternalInputId, F),
        expressions: &mut Vec<TargetExpression<F>>,
        flows: [F; 2],
    ) {
        let mut terms = Vec::new();
        for (n, flow) in (10..).zip(flows) {
            // Equal untyped numbers from old files must not alias.
            targets.push(FlowTarget {
                id: TargetId(n),
                flow: flow.clone(),
                amount: 1.,
            });
            price(ExternalInputId(n), flow.clone());
            terms.push(TargetTerm {
                id: TargetTermId(n),
                flow,
                coefficient: 1.,
            });
        }
        expressions.push(TargetExpression {
            id: TargetExpressionId(10),
            constant: 1.,
            terms,
        });
    }
    let flows = [DualVar::Electricity, DualVar::Heat];
    let f = &mut p.factories[0];
    populate(
        &mut f.targets,
        |id, flow| {
            f.external_inputs.push(ExternalInput {
                id,
                flow,
                penalty: 1.,
            })
        },
        &mut f.target_expressions,
        flows.clone(),
    );
    let u = &mut p.universes[0];
    populate(
        &mut u.targets,
        |id, flow| {
            u.external_inputs.push(LocatedExternalInput {
                id,
                flow,
                penalty: 1.,
            })
        },
        &mut u.target_expressions,
        flows.map(|flow| LocatedDualVar {
            location: Location::Space,
            flow,
        }),
    );
    Runtime::from_document(doc).unwrap()
}

fn universe(action: UniverseAction) -> AppMessage {
    AppMessage::Universe {
        project: P,
        universe: UniverseId(6),
        action,
    }
}

fn edits(n: u64) -> [AppMessage; 6] {
    let target = TargetId(n);
    let input = ExternalInputId(n);
    let expression = TargetExpressionId(10);
    let term = TargetTermId(n);
    [
        factory(FactoryAction::Table(TableAction::Target(
            TargetAction::SetAmount { target, amount: 2. },
        ))),
        universe(UniverseAction::Table(TableAction::Target(
            TargetAction::SetAmount { target, amount: 2. },
        ))),
        factory(FactoryAction::Table(TableAction::ExternalInput(
            ExternalInputAction::SetPenalty { input, penalty: 2. },
        ))),
        universe(UniverseAction::Table(TableAction::ExternalInput(
            ExternalInputAction::SetPenalty { input, penalty: 2. },
        ))),
        factory(FactoryAction::Table(TableAction::TargetExpression(
            TargetExpressionAction::SetTermCoefficient {
                expression,
                term,
                coefficient: 2.,
            },
        ))),
        universe(UniverseAction::Table(TableAction::TargetExpression(
            TargetExpressionAction::SetTermCoefficient {
                expression,
                term,
                coefficient: 2.,
            },
        ))),
    ]
}

#[test]
fn rapid_edits_are_independent_but_do_not_cross_an_undo_or_a_unit_change() {
    let mut r = inputs();
    let guard = r.edit_guard(P).unwrap();
    let before = r.state().read_snapshot();
    let messages: Vec<_> = edits(10).into_iter().chain(edits(11)).collect();
    for msg in &messages {
        assert!(
            r.dispatch_checked(&guard, msg.clone()).unwrap().changed,
            "{msg:?}"
        );
        stale(&mut r, &guard, msg.clone());
    }
    for _ in &messages {
        r.undo().unwrap();
    }
    assert_eq!(
        r.state().read_snapshot().export_document(),
        before.export_document()
    );
    for msg in &messages {
        stale(&mut r, &guard, msg.clone());
    }
    let guard = r.edit_guard(P).unwrap();
    r.dispatch(project(
        P,
        ProjectAction::SetTimeScale {
            time_scale: TimeScale::Minutes,
        },
    ))
    .unwrap();
    r.undo().unwrap();
    for msg in messages {
        stale(&mut r, &guard, msg);
    }
}

#[test]
fn a_price_or_quantity_follows_its_row_across_a_move_and_rejects_a_changed_resource() {
    let mut r = inputs();
    let guard = r.edit_guard(P).unwrap();
    let target = TargetId(10);
    let input = ExternalInputId(10);
    let scope = r.state().read_scope(P, FACTORY).unwrap().entity();
    let located = r.state().read_scope(P, UNIVERSE).unwrap().entity();
    let first_target = r.state().child_entity(scope, target).unwrap();
    let first_price = r.state().child_entity(located, input).unwrap();
    r.dispatch(factory(FactoryAction::Table(TableAction::Target(
        TargetAction::Reorder {
            target,
            position: 1,
        },
    ))))
    .unwrap();
    r.dispatch(universe(UniverseAction::Table(TableAction::ExternalInput(
        ExternalInputAction::Reorder { input, position: 1 },
    ))))
    .unwrap();
    let draft = edits(10);
    r.dispatch_checked(&guard, draft[0].clone()).unwrap();
    r.dispatch_checked(&guard, draft[3].clone()).unwrap();
    let f = r.state().read_scope(P, FACTORY).unwrap();
    let u = r.state().read_scope(P, UNIVERSE).unwrap();
    assert_eq!(f.target_id(1), Some(target));
    assert_eq!(u.external_input_id(1), Some(input));
    assert_eq!(r.state().child_entity(scope, target), Some(first_target));
    assert_eq!(r.state().child_entity(located, input), Some(first_price));
    assert_eq!(f.target(1), (None, &DualVar::Electricity, 2.));
    assert_eq!(
        u.external_input(1),
        (Some(&Location::Space), &DualVar::Electricity, 2.)
    );
    let current = r.edit_guard(P).unwrap();
    r.dispatch(factory(FactoryAction::Table(TableAction::Target(
        TargetAction::SetFlow {
            target,
            flow: DualVar::Custom {
                name: "other".into(),
            },
        },
    ))))
    .unwrap();
    r.dispatch(universe(UniverseAction::Table(TableAction::ExternalInput(
        ExternalInputAction::Remove { input },
    ))))
    .unwrap();
    r.undo().unwrap();
    r.undo().unwrap();
    assert_eq!(r.state().child_entity(scope, target), Some(first_target));
    assert_ne!(r.state().child_entity(located, input).unwrap(), first_price);
    stale(&mut r, &current, draft[0].clone());
    stale(&mut r, &current, draft[3].clone());
    r.dispatch_checked(&current, edits(11)[0].clone()).unwrap();
    r.dispatch_checked(&current, edits(11)[3].clone()).unwrap();
}
