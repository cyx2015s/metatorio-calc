//! The visible receipt is part of the computed point. No activity, linked
//! shipment, or target expression should be necessary to reconstruct it.
use super::*;
use metatorio_core::Resource;
use metatorio_factorio_engine::analysis::AnalysisQuery;
use metatorio_factorio_engine::{BoundaryRole, SolveDiagnostics, SolveStatus};
use metatorio_factorio_project::ScopeAction;

fn empty() -> Runtime {
    let mut rt = Runtime::from_document(
        serde_json::from_value(json!({
            "projects":[{"id":1,"context_id":"data","settings":{"all_accessible":true},
                "factories":[{"id":2,"strict_source":true}],
                "universes":[{"id":3,"strict_source":true}]
            }]
        }))
        .unwrap(),
    )
    .unwrap();
    rt.install_context(
        "data".into(),
        PrototypeStore::load(&json!({
            "item":fixture_items(), "planet":{"nauvis":{}},
            "asteroid-chunk":{"dust":{"minable":{"result":"gear","count":1}}}
        }))
        .unwrap(),
    )
    .unwrap();
    rt
}

fn ordinary(action: ScopeAction) -> AppMessage {
    AppMessage::edit(PROJECT, FACTORY, action)
}

fn located(action: ScopeAction) -> AppMessage {
    AppMessage::edit(PROJECT, UNIVERSE, action)
}

fn add_order<F: Into<metatorio_core::Resource>>(
    rt: &mut Runtime,
    edit: fn(ScopeAction) -> AppMessage,
    key: impl Fn(&str) -> F,
) -> TargetExpressionId {
    for (k, price) in [(key("ore"), 1.), (key("copper"), 3.)] {
        rt.dispatch(edit(ScopeAction::ExternalInput(ExternalInputAction::add(
            k, price,
        ))))
        .unwrap();
    }
    rt.dispatch(edit(ScopeAction::TargetExpression(
        TargetExpressionAction::Add {
            id: None,
            constant: 6.,
            terms: [(key("ore"), 2.), (key("copper"), 1.), (key("exotic"), 0.)]
                .into_iter()
                .map(|(flow, coefficient)| ExpressionTerm {
                    id: None,
                    resource: flow.into(),
                    coefficient,
                })
                .collect(),
        },
    )))
    .unwrap()
    .created
    .target_expressions[0]
}

fn check(
    result: &metatorio_factorio_engine::SolveResult,
    flow: DualVar,
    location: Option<Location>,
    amount: f64,
    cost: f64,
) {
    let report = &result.report;
    let status = &result.status;
    let SolveStatus::Solved {
        mechanics,
        cost: actual,
        ..
    } = status
    else {
        panic!("{status:?}")
    };
    assert!(mechanics.is_empty());
    close(*actual, cost);
    assert!(report.disposals.is_empty());
    let [receipt] = report.supplies.as_slice() else {
        panic!("{report:?}")
    };
    assert_eq!(
        receipt.resource,
        Resource {
            dimensions: Default::default(),
            location,
            flow
        }
    );
    close(receipt.amount, amount);
    close(receipt.cost, cost);
    let json = serde_json::to_string(&report).unwrap();
    let saved: SolveDiagnostics = serde_json::from_str(&json).unwrap();
    assert_eq!(saved.supplies, report.supplies);
    assert_eq!(saved.boundary, report.boundary);
    assert!(saved.disposals.is_empty());
}

#[test]
fn purchases_follow_the_optimal_point_on_both_sides_of_an_rhs_edit() {
    let mut rt = empty();
    let f = add_order(&mut rt, ordinary, item);
    let u = add_order(&mut rt, located, |name| {
        Resource::new(Location::space(), item(name))
    });
    for amount in [3., 1., 4.5] {
        if amount != 3. {
            rt.dispatch(ordinary(ScopeAction::TargetExpression(
                TargetExpressionAction::SetConstant {
                    expression: f,
                    constant: 2. * amount,
                },
            )))
            .unwrap();
            rt.dispatch(located(ScopeAction::TargetExpression(
                TargetExpressionAction::SetConstant {
                    expression: u,
                    constant: 2. * amount,
                },
            )))
            .unwrap();
        }
        let local = rt.solve(PROJECT, FACTORY).unwrap();
        let orbit = rt.solve(PROJECT, UNIVERSE).unwrap();
        // The physical net of an empty factory is still zero.
        assert!(matches!(&local.status,SolveStatus::Solved{flows,..} if flows.is_empty()));
        assert!(matches!(&orbit.status,SolveStatus::Solved{flows,..} if flows.is_empty()));
        // Copper is a real order at zero delivery. Exotic has zero coefficient.
        for (report, site) in [
            (&local.report, None),
            (&orbit.report, Some(Location::space())),
        ] {
            assert_eq!(report.boundary.len(), 2);
            for (flow, expected) in [(item("ore"), amount), (item("copper"), 0.)] {
                let order = report
                    .boundary
                    .iter()
                    .find(|b| b.resource.flow == flow)
                    .unwrap();
                assert_eq!(order.resource.location, site);
                assert_eq!(order.role, BoundaryRole::Order);
                close(order.amount, expected);
            }
        }
        check(&local, item("ore"), None, amount, amount);
        check(&orbit, item("ore"), Some(Location::space()), amount, amount);
    }
}

#[test]
fn user_heat_is_a_purchase_in_watts_and_the_internal_grade_is_a_transfer() {
    let mut rt = empty();
    for msg in [
        ordinary(ScopeAction::ExternalInput(ExternalInputAction::add(
            DualVar::heat(),
            0.,
        ))),
        ordinary(ScopeAction::Target(TargetAction::add(
            DualVar::heat_at(550.),
            2.5e6,
        ))),
        located(ScopeAction::ExternalInput(ExternalInputAction::add(
            Resource::new(Location::planet("nauvis"), DualVar::heat()),
            0.,
        ))),
        located(ScopeAction::Target(TargetAction::add(
            Resource::new(Location::planet("nauvis"), DualVar::heat_at(550.)),
            2.5e6,
        ))),
    ] {
        rt.dispatch(msg).unwrap();
    }
    let local = rt.solve(PROJECT, FACTORY).unwrap();
    let planet = rt.solve(PROJECT, UNIVERSE).unwrap();
    for r in [&local.report, &planet.report] {
        let [edge] = r.transfers.as_slice() else {
            panic!("{r:?}")
        };
        assert_eq!(edge.from.flow, DualVar::heat_supply());
        assert_eq!(edge.to.flow, DualVar::heat_at(550.));
        close(edge.amount, 2.5e6);
    }
    let f = rt.factory_snapshot(PROJECT, FACTORY).unwrap();
    let u = rt.factory_snapshot(PROJECT, UNIVERSE).unwrap();
    let settle = |answer: &_| u.settlement(answer);
    let planet_port = |flow| Resource::new(Location::planet("nauvis"), flow);
    let at = settle(&planet).unwrap();
    close(
        at.get(&planet_port(DualVar::heat_supply()))
            .unwrap()
            .exchange
            .purchase,
        2.5e6,
    );
    close(
        at.get(&planet_port(DualVar::heat_at(550.)))
            .unwrap()
            .goal
            .unwrap(),
        2.5e6,
    );
    let mut swapped = planet.clone().into_result();
    swapped.report.transfers[0].from.location = Some(Location::space());
    assert!(settle(&swapped).is_err());
    let mut billed = local.clone().into_result();
    billed.report.supplies[0].cost = 1.;
    assert!(f.settlement(&billed).is_err());
    check(&local, DualVar::heat(), None, 2.5e6, 0.);
    check(
        &planet,
        DualVar::heat(),
        Some(Location::planet("nauvis")),
        2.5e6,
        0.,
    );
}

#[test]
fn an_implicit_asteroid_source_needs_no_user_price_row() {
    let mut rt = empty();
    let chunk = item("gear");
    rt.dispatch(located(ScopeAction::Target(TargetAction::add(
        Resource::new(Location::space(), chunk.clone()),
        2.,
    ))))
    .unwrap();
    let result = rt.solve(PROJECT, UNIVERSE).unwrap();
    check(&result, chunk, Some(Location::space()), 2., 0.);
}

#[test]
fn a_legacy_heat_quote_and_a_current_meter_share_one_purchase() {
    let mut rt = empty();
    for action in [
        ScopeAction::ExternalInput(ExternalInputAction::add(DualVar::heat_supply(), 0.)),
        ScopeAction::Target(TargetAction::add(DualVar::heat_at(550.), 2.5e6)),
    ] {
        rt.dispatch(ordinary(action)).unwrap();
    }
    let heat = |flow| {
        Indicator::Supply(Resource {
            dimensions: Default::default(),
            location: None,
            flow,
        })
    };
    let old = heat(DualVar::heat_supply());
    let meter = heat(DualVar::heat());
    let limit = Budget {
        metric: old.clone(),
        ..cap(3.)
    };
    let point = rt.state().read_snapshot();
    let conflict = vec![
        limit.clone(),
        Budget {
            metric: meter.clone(),
            min: Some(4.),
            max: None,
            penalty: None,
        },
    ];
    let edit = ScopeAction::SetBudgets(BudgetEdit {
        expected: None,
        budgets: conflict,
    });
    assert!(
        rt.dispatch(AppMessage::edit(PROJECT, FACTORY, edit))
            .is_err()
    );
    let mut same_axes = frontier(meter.clone(), vec![]);
    if let AnalysisQuery::Frontier { y, .. } = &mut same_axes {
        *y = old.clone();
    }
    assert!(snapshot(&rt).analyze(false, &same_axes, |_, _| {}).is_err());
    assert_untouched(&rt, &point);

    let query = frontier(meter, vec![limit]);
    let run = start(&rt, FACTORY, false, query);
    assert!(run.apply(&mut rt, 0).unwrap().changed);
    let frame = rt.state().read_snapshot();
    let [saved] = super::ordinary(&frame).budgets() else {
        panic!("one meter should yield one cap")
    };
    assert_eq!(saved.metric, old);
    close(saved.max.unwrap(), 2.5);
    close(cost(&mut rt), 0.);
    rt.dispatch(AppMessage::History {
        project: None,
        action: HistoryAction::Undo,
    })
    .unwrap();
    assert_saved_state(&rt, &point);
}
