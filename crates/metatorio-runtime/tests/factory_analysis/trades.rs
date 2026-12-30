//! The visible receipt is part of the computed point. No activity, linked
//! shipment, or target expression should be necessary to reconstruct it.
use super::*;
use metatorio_runtime::{
    solve::{BoundaryRole, ProductionStatus, SolveDiagnostics},
    universe::UniverseSolveStatus,
};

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

fn ordinary(action: TableAction) -> AppMessage {
    AppMessage::Factory {
        project: PROJECT,
        factory: FACTORY,
        action: FactoryAction::Table(action),
    }
}

fn located(action: TableAction<LocatedDualVar>) -> AppMessage {
    AppMessage::Universe {
        project: PROJECT,
        universe: UNIVERSE,
        action: UniverseAction::Table(action),
    }
}

fn add_order<F>(
    rt: &mut Runtime,
    edit: fn(TableAction<F>) -> AppMessage,
    key: impl Fn(&str) -> F,
) -> TargetExpressionId {
    for (k, price) in [(key("ore"), 1.), (key("copper"), 3.)] {
        rt.dispatch(edit(TableAction::ExternalInput(ExternalInputAction::add(
            k, price,
        ))))
        .unwrap();
    }
    rt.dispatch(edit(TableAction::TargetExpression(
        TargetExpressionAction::Add {
            id: None,
            constant: 6.,
            terms: [(key("ore"), 2.), (key("copper"), 1.), (key("exotic"), 0.)]
                .into_iter()
                .map(|(flow, coefficient)| ExpressionTerm {
                    id: None,
                    flow,
                    coefficient,
                })
                .collect(),
        },
    )))
    .unwrap()
    .created
    .target_expressions[0]
}

fn check<M: std::fmt::Debug, F: std::fmt::Debug>(
    status: ProductionStatus<M, F>,
    report: SolveDiagnostics,
    flow: DualVar,
    location: Option<Location>,
    amount: f64,
    cost: f64,
) {
    let ProductionStatus::Solved {
        mechanics,
        cost: actual,
        ..
    } = status
    else {
        panic!("{status:?}")
    };
    assert!(mechanics.is_empty());
    close(actual, cost);
    assert!(report.disposals.is_empty());
    let [receipt] = report.supplies.as_slice() else {
        panic!("{report:?}")
    };
    assert_eq!(receipt.resource, Resource { location, flow });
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
        LocatedDualVar::new(Location::Space, item(name))
    });
    for amount in [3., 1., 4.5] {
        if amount != 3. {
            rt.dispatch(ordinary(TableAction::TargetExpression(
                TargetExpressionAction::SetConstant {
                    expression: f,
                    constant: 2. * amount,
                },
            )))
            .unwrap();
            rt.dispatch(located(TableAction::TargetExpression(
                TargetExpressionAction::SetConstant {
                    expression: u,
                    constant: 2. * amount,
                },
            )))
            .unwrap();
        }
        let local = rt.solve_factory(PROJECT, FACTORY).unwrap();
        let orbit = rt.solve_universe(PROJECT, UNIVERSE).unwrap();
        // The physical net of an empty factory is still zero.
        assert!(matches!(&local.status,SolveStatus::Solved{flows,..} if flows.is_empty()));
        assert!(matches!(&orbit.status,UniverseSolveStatus::Solved{flows,..} if flows.is_empty()));
        // Copper is a real order at zero delivery. Exotic has zero coefficient.
        for (report, site) in [
            (&local.report, None),
            (&orbit.report, Some(Location::Space)),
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
        check(
            local.status,
            local.report,
            item("ore"),
            None,
            amount,
            amount,
        );
        check(
            orbit.status,
            orbit.report,
            item("ore"),
            Some(Location::Space),
            amount,
            amount,
        );
    }
}

#[test]
fn user_heat_is_a_purchase_in_watts_and_the_internal_grade_is_a_transfer() {
    let mut rt = empty();
    for msg in [
        ordinary(TableAction::ExternalInput(ExternalInputAction::add(
            DualVar::Heat,
            0.,
        ))),
        ordinary(TableAction::Target(TargetAction::add(
            DualVar::heat_at(550.),
            2.5e6,
        ))),
        located(TableAction::ExternalInput(ExternalInputAction::add(
            LocatedDualVar::new(Location::planet("nauvis"), DualVar::Heat),
            0.,
        ))),
        located(TableAction::Target(TargetAction::add(
            LocatedDualVar::new(Location::planet("nauvis"), DualVar::heat_at(550.)),
            2.5e6,
        ))),
    ] {
        rt.dispatch(msg).unwrap();
    }
    let local = rt.solve_factory(PROJECT, FACTORY).unwrap();
    let planet = rt.solve_universe(PROJECT, UNIVERSE).unwrap();
    for r in [&local.report, &planet.report] {
        let [edge] = r.transfers.as_slice() else {
            panic!("{r:?}")
        };
        assert_eq!(edge.from, DualVar::HeatSupply);
        assert_eq!(edge.to, DualVar::heat_at(550.));
        close(edge.amount, 2.5e6);
    }
    let f = rt.solve_snapshot_inputs(PROJECT, FACTORY).unwrap();
    let u = rt.universe_snapshot_inputs(PROJECT, UNIVERSE).unwrap();
    let settle = |answer: &_| {
        u.frame()
            .settlement(answer, &u.store, u.resolve_accessibility())
    };
    let planet_port = |flow| LocatedDualVar::new(Location::planet("nauvis"), flow);
    let at = settle(&planet).unwrap();
    close(
        at.get(&planet_port(DualVar::HeatSupply))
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
    let mut swapped = planet.clone();
    swapped.report.transfers[0].location = Some(Location::Space);
    assert!(settle(&swapped).is_err());
    let mut billed = local.clone();
    billed.report.supplies[0].cost = 1.;
    assert!(f.frame().settlement(&billed, &f.store).is_err());
    check(local.status, local.report, DualVar::Heat, None, 2.5e6, 0.);
    check(
        planet.status,
        planet.report,
        DualVar::Heat,
        Some(Location::planet("nauvis")),
        2.5e6,
        0.,
    );
}

#[test]
fn an_implicit_asteroid_source_needs_no_user_price_row() {
    let mut rt = empty();
    let chunk = item("gear");
    rt.dispatch(located(TableAction::Target(TargetAction::add(
        LocatedDualVar::new(Location::Space, chunk.clone()),
        2.,
    ))))
    .unwrap();
    let result = rt.solve_universe(PROJECT, UNIVERSE).unwrap();
    check(
        result.status,
        result.report,
        chunk,
        Some(Location::Space),
        2.,
        0.,
    );
}

#[test]
fn a_legacy_heat_quote_and_a_current_meter_share_one_purchase() {
    let mut rt = empty();
    for action in [
        TableAction::ExternalInput(ExternalInputAction::add(DualVar::HeatSupply, 0.)),
        TableAction::Target(TargetAction::add(DualVar::heat_at(550.), 2.5e6)),
    ] {
        rt.dispatch(ordinary(action)).unwrap();
    }
    let heat = |flow| {
        Indicator::Supply(Resource {
            location: None,
            flow,
        })
    };
    let old = heat(DualVar::HeatSupply);
    let meter = heat(DualVar::Heat);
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
    let run = start(&rt, AnalysisScope::Factory(FACTORY), false, query);
    assert!(run.apply(&mut rt, 0).unwrap().changed);
    let frame = rt.state().read_snapshot();
    let [saved] = super::ordinary(&frame).budgets() else {
        panic!("one meter should yield one cap")
    };
    assert_eq!(saved.metric, old);
    close(saved.max.unwrap(), 2.5);
    close(cost(&mut rt), 0.);
    rt.dispatch(AppMessage::History(HistoryAction::Undo))
        .unwrap();
    assert_saved_state(&rt, &point);
}
