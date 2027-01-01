use super::*;
use metatorio_core::{DualVar, Resource};
use metatorio_factorio_model::{ExternalInputId, TargetExpressionId, TargetTermId};
#[cfg(feature = "highs")]
use metatorio_factorio_project::TargetAction;
use metatorio_factorio_project::{ExternalInputAction as Price, TargetExpressionAction as Formula};

fn price(action: Price) -> AppMessage {
    AppMessage::edit(P, F, ScopeAction::ExternalInput(action))
}

#[test]
fn quotes_follow_their_id_over_a_permutation_and_undo() {
    let mut r = session();
    let other = r
        .dispatch(price(Price::add(
            Resource::new(Location::space(), DualVar::heat()),
            2.,
        )))
        .unwrap()
        .created
        .external_inputs[0];
    let old = ExternalInputId(10);
    let guard = r.edit_guard(P).unwrap();
    let order = |inputs| price(Price::SetOrder { inputs });
    let before = r.state().read_snapshot();
    for ids in [
        vec![old],
        vec![other, other],
        vec![old, ExternalInputId(800)],
    ] {
        r.dispatch_checked(&guard, order(ids)).unwrap_err();
        assert!(before.is_current(r.state()));
    }
    let swap = order(vec![other, old]);
    r.dispatch_checked(&guard, swap.clone()).unwrap();
    reject(&mut r, &guard, swap);
    let f = r.state().read_scope(P, F).unwrap();
    assert_eq!(
        f.solve_version(),
        before.scope(P, F).unwrap().solve_version()
    );
    assert_eq!(f.external_input_id(0), Some(other));
    assert_eq!(f.external_input(0).1, 2.);
    r.undo().unwrap();
    assert_eq!(
        r.state().read_scope(P, F).unwrap().external_input_id(0),
        Some(old)
    );
}

#[test]
fn independent_expression_fields_can_commit_from_one_draft() {
    let mut r = session();
    let guard = r.edit_guard(P).unwrap();
    let expression = TargetExpressionId(10);
    for a in [
        Formula::SetConstant {
            expression,
            constant: 2.,
        },
        Formula::SetTermCoefficient {
            expression,
            term: TargetTermId(10),
            coefficient: 3.,
        },
    ] {
        let msg = AppMessage::edit(P, F, ScopeAction::TargetExpression(a));
        r.dispatch_checked(&guard, msg.clone()).unwrap();
        reject(&mut r, &guard, msg);
    }
}

#[cfg(feature = "highs")]
fn order() -> metatorio_factorio_project::FactoryDocument {
    metatorio_factorio_project::FactoryDocument {
        id: F,
        strict_source: true,
        ..Default::default()
    }
}
#[cfg(feature = "highs")]
fn single_order(table: metatorio_factorio_project::FactoryDocument) -> Runtime {
    let mut p = metatorio_factorio_project::ProjectDocument {
        id: P,
        context_id: Some("A".into()),
        scopes: vec![table],
        ..Default::default()
    };
    p.settings.all_accessible = true;
    Runtime::from_document(AppDocument::from_projects(vec![p])).unwrap()
}
#[cfg(feature = "highs")]
fn cost(r: &Runtime, id: FactoryId) -> f64 {
    let metatorio_factorio_engine::SolveStatus::Solved { cost, .. } =
        r.solve(P, id).unwrap().status
    else {
        panic!("unsolved {id:?}")
    };
    cost
}

#[cfg(feature = "highs")]
#[test]
fn migration_preserves_first_ids_last_values_and_actual_settlement() {
    let table = |id, flow: serde_json::Value| {
        json!({
            "id":id,"strict_source":true,
            "target_expressions":[{"id":5,"constant":6.,"terms":[
                {"id":8,"flow":flow,"coefficient":1.},{"id":9,"flow":flow,"coefficient":3.}
            ]}],
            "external_inputs":[{"id":6,"flow":flow,"penalty":1.},{"id":7,"flow":flow,"penalty":2.}]
        })
    };
    for format in [json!(1), json!(2), json!({"game":"factorio","requires":[]})] {
        let doc=serde_json::from_value(json!({"schema_version":format,"projects":[{"id":P,"context_id":"A",
            "factories":[table(F,json!("Electricity"))],
            "universes":[table(OTHER,json!(Resource::new(Location::space(),DualVar::electricity())))]
        }]})).unwrap();
        let mut r = Runtime::from_document(doc).unwrap();
        r.install_context("A".into(), store()).unwrap();
        let saved = r.state().read_snapshot().export_document();
        assert_eq!(saved.projects[0].scopes.len(), 2);
        for table in &saved.projects[0].scopes {
            assert_eq!(table.external_inputs[0].id, ExternalInputId(6));
            assert_eq!(table.target_expressions[0].terms[0].id, TargetTermId(8));
            assert_eq!(cost(&r, table.id), 4.);
        }
        let mut reopened =
            Runtime::from_document(serde_json::from_value(json!(saved)).unwrap()).unwrap();
        assert!(reopened.state().import_notices(P).is_empty());
        reopened.install_context("A".into(), store()).unwrap();
        for scope in [F, OTHER] {
            assert_eq!(cost(&reopened, scope), 4.);
        }
    }
}

#[cfg(feature = "highs")]
#[test]
fn moving_a_cancellation_cannot_change_cost_or_make_a_missing_source_feasible() {
    for (small, extra) in [(1., 2.), (1. / 32768., 0.)] {
        let flow = Resource::from(DualVar::custom("gear".into()));

        use metatorio_factorio_model::{ExternalInput, FlowTarget, TargetId};
        let mut table = order();
        table.targets = [1e16, -1e16, small, extra]
            .into_iter()
            .enumerate()
            .map(|(i, amount)| FlowTarget {
                id: TargetId(5 + i as u64),
                flow: flow.clone(),
                amount,
            })
            .collect();
        table.external_inputs.push(ExternalInput {
            id: ExternalInputId(4),
            flow,
            penalty: 1.,
        });
        let mut r = single_order(table);
        r.install_context("A".into(), store()).unwrap();
        let move_to = |position| {
            AppMessage::edit(
                P,
                F,
                ScopeAction::Target(TargetAction::Reorder {
                    target: TargetId(6),
                    position,
                }),
            )
        };
        assert_eq!(cost(&r, F), small + extra);
        r.dispatch(move_to(3)).unwrap();
        assert_eq!(cost(&r, F), small + extra);
        r.dispatch(price(Price::Remove {
            input: ExternalInputId(4),
        }))
        .unwrap();
        for i in [1, 3] {
            r.dispatch(move_to(i)).unwrap();
            assert!(matches!(
                r.solve(P, F).unwrap().status,
                metatorio_factorio_engine::SolveStatus::NotSolved { .. }
            ));
        }
    }
}

#[cfg(feature = "highs")]
#[test]
fn pricing_a_free_local_deposit_is_reversible() {
    let ore = DualVar::entity("deposit".into());

    let mut table = order();
    table.settings.planet = Some("home".into());
    table.targets.push(metatorio_factorio_model::FlowTarget {
        id: metatorio_factorio_model::TargetId(3),
        flow: ore.clone().into(),
        amount: 2.,
    });
    let mut rt = single_order(table);
    rt.install_context("A".into(),PrototypeStore::load(&json!({
        "planet":{"home":{"map_gen_settings":{"autoplace_controls":{"ore":{}}}}},
        "item":{"ore":{}},
        "resource":{"deposit":{"autoplace":{"control":"ore"},"minable":{"mining_time":1,"result":"ore"}}}
    })).unwrap()).unwrap();
    assert_eq!(cost(&rt, F), 0.);
    rt.dispatch(price(Price::add(ore, 3.))).unwrap();
    assert_eq!(cost(&rt, F), 6.);
    rt.undo().unwrap();
    assert_eq!(cost(&rt, F), 0.);
}
