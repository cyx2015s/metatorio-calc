#![cfg(any(feature = "highs", feature = "microlp"))]

use super::{BalanceModel, ProductionSolution, Trade, trades};
use crate::analysis::Model;
use metatorio_solver::{EditSession, LpSolver};

const SOLVER: LpSolver = if cfg!(feature = "highs") {
    LpSolver::Highs
} else {
    LpSolver::Microlp
};

fn trade(resource: &'static str, amount: f64, cost: f64) -> Trade<&'static str> {
    Trade {
        resource,
        amount,
        cost,
    }
}

#[test]
fn weighted_target_can_be_fulfilled_entirely_by_trades_even_on_rhs_edits() {
    // 2a + b = rhs. One a costs 1, one b costs 3, selling one a earns 0.5.
    let mut data = BalanceModel::<_, u64>::new_simple(
        [("a", 6.), ("water", 4.)].into_iter().collect(),
        Default::default(),
    )
    .with_solver(SOLVER)
    .with_strict_source(true)
    .with_strict_sink(true)
    .with_sources([("b", 3.), ("water", 0.), ("a", 1.)].into_iter().collect())
    .with_sinks([("a", -0.5)].into_iter().collect());
    data.target[0].coefficients = [("a", 2.), ("b", 1.)].into_iter().collect();

    let check = |solution: ProductionSolution<_, u64>, rhs: f64| {
        let ProductionSolution::Solved {
            prim,
            sum,
            purchases,
            disposals,
            cost,
            ..
        } = solution
        else {
            panic!("expected a feasible purchase/sale");
        };
        assert!(prim.is_empty() && sum.is_empty());
        let water = trade("water", 4., 0.);
        if rhs > 0. {
            assert_eq!(purchases, [water, trade("a", rhs / 2., rhs / 2.)]);
        } else {
            assert_eq!(purchases, [water]);
        }
        if rhs < 0. {
            assert_eq!(disposals, [trade("a", -rhs / 2., rhs / 4.)]);
        } else {
            assert!(disposals.is_empty());
        }
        assert_eq!(cost, if rhs < 0. { rhs / 4. } else { rhs / 2. });
    };
    let mut prepared = None;
    let session = EditSession::default();
    let first = data
        .clone()
        .solve_and_prepare(Some(&session), |_| {}, Some(&mut prepared));
    check(first, 6.);
    let prepared = prepared.unwrap();
    for rhs in [6., 0., -4., 10.] {
        data.target[0].constant = rhs;
        check(data.clone().solve(), rhs);
        check(prepared.resolve(&[rhs, 4.], &session).unwrap(), rhs);
    }
}

#[test]
fn simultaneous_purchase_and_sale_survive_a_budget_and_an_appended_slack() {
    let data = BalanceModel::new_simple(
        [("wire", 3.)].into_iter().collect(),
        [(
            u64::MAX,
            ([("wire", 1.), ("ore", -1.)].into_iter().collect(), 4.),
        )]
        .into_iter()
        .collect(),
    )
    .with_solver(SOLVER)
    .with_strict_source(true)
    .with_strict_sink(true)
    .with_sources([("idle", 10.), ("ore", 2.)].into_iter().collect())
    .with_sinks([("ore", -1.)].into_iter().collect());
    let mut study = Model::new(data).unwrap();
    let bought = study
        .metric(|_, _| 0., |&k, _| if k == "ore" { 1. } else { 0. })
        .unwrap();
    study.limit(&bought, true, 5., None).unwrap();
    study.limit(&bought, true, 9., Some(0.25)).unwrap();
    let point = study.solve(None).unwrap();
    assert_eq!(
        study
            .supplies(&point)
            .map(|(&k, q)| (k, q))
            .collect::<Vec<_>>(),
        [("idle", 0.), ("ore", 5.)]
    );
    let ProductionSolution::Solved {
        prim,
        sum,
        cost,
        purchases,
        disposals,
        ..
    } = study.decode(point)
    else {
        panic!("expected a feasible budget");
    };
    assert_eq!(prim[&u64::MAX], 3.);
    assert_eq!((sum["wire"], sum["ore"]), (3., -3.));
    assert_eq!(purchases, [trade("ore", 5., 10.)]);
    assert_eq!(disposals, [trade("ore", 2., -2.)]);
    // 12 production, 10 purchases, -2 sale, 4 slack units at 0.25.
    assert_eq!(cost, 21.);
}

#[test]
fn implicit_shortage_and_surplus_are_not_transactions() {
    let data = BalanceModel::new_simple(
        [("wire", 1.)].into_iter().collect(),
        [(
            1,
            (
                [("wire", 1.), ("ore", -1.), ("scrap", 1.)]
                    .into_iter()
                    .collect(),
                1.,
            ),
        )]
        .into_iter()
        .collect(),
    )
    .with_solver(SOLVER);
    let ProductionSolution::Solved {
        sum,
        purchases,
        disposals,
        ..
    } = data.solve()
    else {
        panic!("expected loose balances");
    };
    assert_eq!((sum["ore"], sum["scrap"]), (-1., 1.));
    assert!(purchases.is_empty() && disposals.is_empty());
}

#[test]
fn open_inputs_follow_declarations_through_analysis_and_rhs_reuse() {
    // An idle production alternative closes 'plate'. A free purchase
    // closes 'coolant'. Only ore is an unpriced, unprovided input.
    let mut data = BalanceModel::new_simple(
        [("wire", 1.)].into_iter().collect(),
        [
            (
                "make",
                (
                    [("ore", -1.), ("wire", 1.), ("coolant", -1.)]
                        .into_iter()
                        .collect(),
                    1.,
                ),
            ),
            (
                "spare",
                ([("plate", -1.), ("wire", 1.)].into_iter().collect(), 0.),
            ),
            ("idle", ([("plate", 1.)].into_iter().collect(), 0.)),
        ]
        .into_iter()
        .collect(),
    )
    .with_solver(SOLVER)
    .with_sources([("coolant", 0.)].into_iter().collect());
    data.activities.fix(&"idle", Some(0.)).unwrap();
    let check = |point: ProductionSolution<&'static str, &'static str>, amount: f64| {
        let ProductionSolution::Solved {
            prim,
            sum,
            purchases,
            open_inputs,
            ..
        } = point
        else {
            panic!("expected a solvable loose model")
        };
        assert_eq!(open_inputs, ["ore"]);
        assert_eq!(purchases, [trade("coolant", amount, 0.)]);
        assert_eq!(sum["ore"], -amount);
        assert_eq!(prim["spare"], 0.);
    };
    check(data.clone().solve(), 1.);
    let study = Model::new(data.clone()).unwrap();
    check(study.decode(study.solve(None).unwrap()), 1.);
    let mut template = None;
    let session = EditSession::default();
    check(
        data.solve_and_prepare(Some(&session), |_| {}, Some(&mut template)),
        1.,
    );
    check(template.unwrap().resolve(&[2.], &session).unwrap(), 2.);
}

#[test]
fn sparse_projection_reads_only_active_keys_and_keeps_tiny_positive_trades() {
    let mut values = vec![0.; 65_536];
    let tiny = 2f64.powi(-60);
    values[0] = -0.;
    values[32_000] = tiny;
    let active = trades(&values, |i| {
        assert_eq!(i, 32_000);
        Some((&"sample", &2.))
    })
    .unwrap();
    assert_eq!(active, [trade("sample", tiny, 2. * tiny)]);
}
