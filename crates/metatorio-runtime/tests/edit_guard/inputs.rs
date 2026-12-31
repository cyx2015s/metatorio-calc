//! Two blur events can be sent from a single displayed revision. Losing
//! the second edit, or silently upgrading its guard to the newest one,
//! makes rapid tabbing across a list unsafe.
use super::*;
use metatorio_core::{DualVar, Location, Resource};

fn inputs() -> Runtime {
    let mut doc = document();
    let p = &mut doc.projects[0];
    for (id, location) in [(FACTORY, None), (UNIVERSE, Some(Location::space()))] {
        let table = p.factories_mut().find(|f| f.id == id).unwrap();
        let mut terms = Vec::new();
        for (n, flow) in (10..).zip([DualVar::electricity(), DualVar::heat()]) {
            // Equal untyped numbers from old files must not alias.
            let flow = Resource {
                flow,
                location: location.clone(),
                ..Default::default()
            };
            table.targets.push(FlowTarget {
                id: TargetId(n),
                flow: flow.clone(),
                amount: 1.,
            });
            table.external_inputs.push(ExternalInput {
                id: ExternalInputId(n),
                flow: flow.clone(),
                penalty: 1.,
            });
            terms.push(TargetTerm {
                id: TargetTermId(n),
                flow,
                coefficient: 1.,
            });
        }
        table.target_expressions.push(TargetExpression {
            id: TargetExpressionId(10),
            constant: 1.,
            terms,
        });
    }
    Runtime::from_document(doc).unwrap()
}

fn universe(action: ScopeAction) -> AppMessage {
    AppMessage::edit(P, UNIVERSE, action)
}

fn quantity(n: u64) -> ScopeAction {
    ScopeAction::Target(TargetAction::SetAmount {
        target: TargetId(n),
        amount: 2.,
    })
}

fn price(n: u64) -> ScopeAction {
    ScopeAction::ExternalInput(ExternalInputAction::SetPenalty {
        input: ExternalInputId(n),
        penalty: 2.,
    })
}

fn edits(n: u64) -> impl Iterator<Item = AppMessage> {
    [
        quantity(n),
        price(n),
        ScopeAction::TargetExpression(TargetExpressionAction::SetTermCoefficient {
            expression: TargetExpressionId(10),
            term: TargetTermId(n),
            coefficient: 2.,
        }),
    ]
    .into_iter()
    .flat_map(|action| [factory(action.clone()), universe(action)])
}

#[test]
fn rapid_edits_are_independent_but_do_not_cross_an_undo_or_a_unit_change() {
    let mut r = inputs();
    let guard = r.edit_guard(P).unwrap();
    let before = r.state().read_snapshot();
    let messages: Vec<_> = edits(10).chain(edits(11)).collect();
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
    r.dispatch(defaults(
        P,
        SettingAction::replace::<settings::fields::TimeScale>(TimeScale::Minutes),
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
    r.dispatch(factory(ScopeAction::Target(TargetAction::Reorder {
        target,
        position: 1,
    })))
    .unwrap();
    r.dispatch(universe(ScopeAction::ExternalInput(
        ExternalInputAction::Reorder { input, position: 1 },
    )))
    .unwrap();
    r.dispatch_checked(&guard, factory(quantity(10))).unwrap();
    r.dispatch_checked(&guard, universe(price(10))).unwrap();
    let f = r.state().read_scope(P, FACTORY).unwrap();
    let u = r.state().read_scope(P, UNIVERSE).unwrap();
    assert_eq!(f.target_id(1), Some(target));
    assert_eq!(u.external_input_id(1), Some(input));
    assert_eq!(r.state().child_entity(scope, target), Some(first_target));
    assert_eq!(r.state().child_entity(located, input), Some(first_price));
    assert_eq!(f.target(1), (&DualVar::electricity().into(), 2.));
    assert_eq!(
        u.external_input(1),
        (
            &Resource::new(Location::space(), DualVar::electricity()),
            2.
        )
    );
    let current = r.edit_guard(P).unwrap();
    r.dispatch(factory(ScopeAction::Target(TargetAction::SetFlow {
        target,
        resource: DualVar::custom("other".into()).into(),
    })))
    .unwrap();
    r.dispatch(universe(ScopeAction::ExternalInput(
        ExternalInputAction::Remove { input },
    )))
    .unwrap();
    r.undo().unwrap();
    r.undo().unwrap();
    assert_eq!(r.state().child_entity(scope, target), Some(first_target));
    assert_ne!(r.state().child_entity(located, input).unwrap(), first_price);
    stale(&mut r, &current, factory(quantity(10)));
    stale(&mut r, &current, universe(price(10)));
    r.dispatch_checked(&current, factory(quantity(11))).unwrap();
    r.dispatch_checked(&current, universe(price(11))).unwrap();
}
