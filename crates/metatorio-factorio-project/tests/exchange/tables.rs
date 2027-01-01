use metatorio_core::{DualVar, Location, Resource};
use metatorio_factorio_model::{
    ExternalInputId, ExternalPrice, FactoryId, ProjectId, RuntimeError, TargetTermId,
};
use metatorio_factorio_project::{
    AppDocument, AppMessage, ExpressionTerm, ExternalInputAction as Price, NewTarget, RuntimeState,
    ScopeAction, TargetAction, TargetExpressionAction as Formula,
};
use serde_json::json;

const P: ProjectId = ProjectId(1);
const F: FactoryId = FactoryId(2);

fn state() -> RuntimeState {
    RuntimeState::new(AppDocument::from_projects(
        serde_json::from_value(json!([{"id":P,"scopes":[{"id":F}]}])).unwrap(),
    ))
    .unwrap()
}
fn edit(action: ScopeAction) -> AppMessage {
    AppMessage::edit(P, F, action)
}
fn orbit(flow: DualVar) -> Resource {
    Resource::new(Location::space(), flow)
}

#[test]
fn explicit_quotes_are_atomic_by_address_and_add_never_reprices() {
    let mut s = state();
    let quote = |flow, penalty| ExternalPrice {
        resource: flow,
        penalty,
    };
    let price = |a| edit(ScopeAction::ExternalInput(a));
    let set = |prices| price(Price::SetPrices { prices });
    let heat = DualVar::heat();
    let alias = DualVar::heat_supply();
    let first = s
        .dispatch(price(Price::add(heat.clone(), 7.)))
        .unwrap()
        .created
        .external_inputs[0];
    let before = s.checkpoint();
    let old = s
        .dispatch(price(Price::add(alias.clone(), 9.)))
        .unwrap()
        .existing_external_input
        .unwrap();
    assert_eq!((old.id, old.penalty), (first, 7.));
    assert_eq!(before, s.checkpoint());

    for bad in [4., -1., f64::NAN, f64::INFINITY] {
        s.dispatch(set(vec![
            quote(heat.clone().into(), 3.),
            quote(orbit(heat.clone()), 2.),
            quote(alias.clone().into(), bad),
        ]))
        .unwrap_err();
        assert_eq!(before, s.checkpoint());
    }
    let accepted = s
        .dispatch(set(vec![
            quote(alias.into(), 3.),
            quote(orbit(heat.clone()), 2.),
            quote(heat.clone().into(), 3.),
        ]))
        .unwrap();
    let [other] = accepted.created.external_inputs[..] else {
        panic!()
    };
    let check = |s: &RuntimeState| {
        let f = s.read_scope(P, F).unwrap();
        assert_eq!(f.external_input_count(), 2);
        assert_eq!(f.external_input_id(0), Some(first));
        assert_eq!(f.external_input(0), (&heat.clone().into(), 3.));
        assert_eq!(f.external_input(1), (&orbit(heat.clone()), 2.));
    };
    let current = s.checkpoint();
    s.dispatch(price(Price::SetFlow {
        input: other,
        resource: heat.clone().into(),
    }))
    .unwrap_err();
    assert_eq!(s.checkpoint(), current);
    check(&s);
    s.undo().unwrap();
    let f = s.read_scope(P, F).unwrap();
    assert_eq!(f.external_input_count(), 1);
    assert_eq!(f.external_input(0).1, 7.);
    s.redo().unwrap();
    check(&s);
}

#[test]
fn a_repaired_row_id_cannot_be_used_to_overwrite_another_price() {
    let mut doc = state().read_snapshot().export_document();
    doc.projects[0].scopes[0].external_inputs =
        [(DualVar::heat(), 7.), (DualVar::electricity(), 9.)]
            .map(|(key, penalty)| metatorio_factorio_model::ExternalInput {
                id: ExternalInputId(8),
                flow: key.into(),
                penalty,
            })
            .into();
    let mut state = RuntimeState::new(doc).unwrap();
    let f = state.read_scope(P, F).unwrap();
    let other = f.external_input_id(1).unwrap();
    assert_ne!(other, ExternalInputId(8));
    let before = state.checkpoint();
    state
        .dispatch(edit(ScopeAction::ExternalInput(Price::SetFlow {
            input: other,
            resource: DualVar::heat_supply().into(),
        })))
        .unwrap_err();
    assert_eq!(state.checkpoint(), before);
}

#[test]
fn expression_terms_are_unique_within_their_own_equation_even_offline() {
    let mut s = state();
    let first = DualVar::electricity();
    let b = orbit(first.clone());
    let message = |a| edit(ScopeAction::TargetExpression(a));
    let add = |right: Resource| {
        message(Formula::Add {
            id: None,
            constant: 1.,
            terms: vec![
                ExpressionTerm {
                    id: Some(TargetTermId(8)),
                    resource: first.clone().into(),
                    coefficient: 1.,
                },
                ExpressionTerm {
                    id: Some(TargetTermId(8)),
                    resource: right,
                    coefficient: 0.,
                },
            ],
        })
    };
    let reject = |s: &mut RuntimeState, a| {
        let before = s.checkpoint();
        assert_eq!(
            s.dispatch(a).unwrap_err(),
            RuntimeError::DuplicateExpressionFlow
        );
        assert_eq!(s.checkpoint(), before);
    };
    reject(&mut s, add(first.clone().into()));
    let receipt = s.dispatch(add(b.clone())).unwrap().created;
    let [a, term] = receipt.target_terms[..] else {
        panic!()
    };
    assert_eq!(a, TargetTermId(8));
    assert_ne!(a, term);
    let expression = receipt.target_expressions[0];
    reject(
        &mut s,
        message(Formula::SetTermFlow {
            expression,
            term,
            resource: first.clone().into(),
        }),
    );
    reject(
        &mut s,
        message(Formula::AddTerm {
            expression,
            id: None,
            resource: b.clone(),
            coefficient: 1.,
        }),
    );
    s.dispatch(add(b)).unwrap();
    s.undo().unwrap();
    assert_eq!(s.read_scope(P, F).unwrap().expression_count(), 1);
}

#[test]
fn a_batch_with_an_invalid_last_quantity_never_commits_a_prefix() {
    let mut s = state();
    let batch = |amount| {
        edit(ScopeAction::Target(TargetAction::AddMany {
            targets: vec![
                NewTarget {
                    resource: DualVar::heat().into(),
                    amount: 2.,
                },
                NewTarget {
                    resource: orbit(DualVar::heat()),
                    amount,
                },
            ],
        }))
    };
    let before = s.checkpoint();
    for invalid in [f64::INFINITY, f64::NEG_INFINITY, f64::NAN] {
        s.dispatch(batch(invalid)).unwrap_err();
        assert_eq!(s.checkpoint(), before);
    }
    let ids = s.dispatch(batch(-2.)).unwrap().created.targets;
    let f = s.read_scope(P, F).unwrap();
    assert_eq!(
        [f.target_id(0), f.target_id(1)],
        [Some(ids[0]), Some(ids[1])]
    );
    s.undo().unwrap();
    assert_eq!(s.read_scope(P, F).unwrap().target_count(), 0);
}
#[test]
fn new_targets_require_named_fields_without_file_defaults_or_id_reservations() {
    let decode = |row: &str| {
        serde_json::from_str::<ScopeAction>(&format!(
            r#"{{"target":{{"add-many":{{"targets":[{row}]}}}}}}"#
        ))
    };
    assert_eq!(
        decode(r#"{"resource":{"location":null,"flow":"Electricity"},"amount":0}"#).unwrap(),
        ScopeAction::Target(TargetAction::AddMany {
            targets: vec![NewTarget {
                resource: DualVar::electricity().into(),
                amount: 0.
            }]
        })
    );
    for row in [
        r#"{"id":42,"resource":{"location":null,"flow":"Electricity"},"amount":1}"#,
        r#"{"resource":{"location":null,"flow":"Electricity"},"amount":1,"amount":2}"#,
        r#"{"resource":{"location":null,"flow":"Electricity"}}"#,
        r#"{"amount":1}"#,
        r#"["Electricity",1]"#,
    ] {
        assert!(decode(row).is_err(), "{row}");
    }
}

#[test]
fn limiting_import_notices_never_truncates_repairs() {
    let prices = (1..=150)
        .map(|i| json!({"id":10+i,"flow":"Electricity","penalty":i}))
        .collect::<Vec<_>>();
    let terms = (1..=150)
        .map(|i| json!({"id":10+i,"flow":"Electricity","coefficient":i}))
        .collect::<Vec<_>>();
    let s = RuntimeState::new(
        serde_json::from_value(json!({"projects":[{"id":P,"factories":[{"id":F,
        "external_inputs":prices, "target_expressions":[{"id":3,"terms":terms}]}]}]}))
        .unwrap(),
    )
    .unwrap();
    let notices = s.import_notices(P);
    for code in ["merged-expression-flow", "merged-external-price"] {
        assert!((1..=33).contains(&notices.iter().filter(|d| d.code == code).count()));
    }
    let saved = s.read_snapshot().export_document();
    let table = &saved.projects[0].scopes[0];
    assert_eq!(table.external_inputs.len(), 1);
    assert_eq!(table.external_inputs[0].penalty, 150.);
    assert_eq!(table.target_expressions[0].terms.len(), 1);
    assert_eq!(table.target_expressions[0].terms[0].coefficient, 150.);
    assert!(
        RuntimeState::new(saved)
            .unwrap()
            .import_notices(P)
            .is_empty()
    );
}
