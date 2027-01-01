//! A long but sparse production line is small enough for an independent full LP.
#![cfg(feature = "highs")]

use metatorio_production::{ActivityTable, GenerationLimits, Program, Row};
use metatorio_solver::{LpSolver, lp_model::ResolutionError};

fn chain(
    n: usize,
    link: Row,
    terminal: Row,
    sign: f64,
    final_cost: f64,
) -> ActivityTable<usize, usize> {
    let mut b = ActivityTable::new();
    for i in 0..n {
        b.row(i, if i + 1 == n { terminal } else { link }).unwrap();
        let cost = if i + 1 == n { final_cost } else { 1. };
        let mut terms = vec![(i, sign)];
        if i > 0 {
            terms.push((i - 1, -sign));
        }
        b.activity(i, cost, terms).unwrap();
    }
    b
}

fn check_line(p: Program<usize, usize>, n: usize, cost: f64) {
    let full = p.solve(LpSolver::Highs).unwrap();
    assert!((full.cost - cost).abs() < 1e-8);
    let delayed = p.solve_generated().unwrap();
    // A legal independent strategy picks just the first improving key.
    // Even 257 required activities must fit the default 256-pass budget
    // without the provider needing to reconstruct the dependency graph.
    let first = p
        .solve_generated_by(GenerationLimits::default(), |round| {
            for (i, _) in round.omitted() {
                if round.reduced_cost(i)? < 0. {
                    return Ok(vec![i]);
                }
            }
            Ok(Vec::new())
        })
        .unwrap();
    for plan in [&delayed, &first] {
        assert!((plan.cost - cost).abs() < 1e-8);
        assert!(plan.column_generation);
        assert!(plan.pricing_passes > 0 && plan.pricing_passes <= 3);
        assert_eq!(plan.submitted, n);
    }
    for plan in [full, delayed, first] {
        assert!(plan.max_violation < 1e-8);
        assert_eq!(plan.amounts.len(), n);
        for i in 0..n {
            assert!((plan.amounts[&i] - 1.).abs() < 1e-8);
        }
    }
}

#[test]
fn long_balances_fit_the_default_budget_in_both_directions() {
    let n = 257;
    let p = chain(n, Row::Equal(0.), Row::Equal(1.), 1., 1.);
    check_line(p.finish().unwrap(), n, n as f64);

    // Negative demand forces a disposal chain. Each upstream activity
    // creates a byproduct that the preceding one must remove.
    let p = chain(n, Row::AtMost(0.), Row::AtMost(-1.), -1., 1.);
    check_line(p.finish().unwrap(), n, n as f64);
}

#[test]
fn profitable_chain_still_needs_support_when_zero_is_feasible() {
    let n = 257;
    // Only the final activity earns revenue. The upper bound caps it at 1,
    // and the preceding balances each require at least one supplying stage.
    let p = chain(n, Row::AtLeast(0.), Row::AtMost(1.), 1., -514.);
    check_line(p.finish().unwrap(), n, -258.);
}

#[test]
fn an_expensive_ready_supply_does_not_hide_the_cheaper_chain() {
    let n = 257;
    let mut b = chain(n, Row::Equal(0.), Row::Equal(1.), 1., 1.);
    b.activity(n, 300., [(n - 1, 1.)]).unwrap();
    let p = b.finish().unwrap();
    let full = p.solve(LpSolver::Highs).unwrap();
    assert_eq!(full.cost, 257.);
    let plan = p.solve_generated().unwrap();
    assert_eq!(plan.cost, full.cost);
    assert_eq!(plan.amounts, full.amounts);
    assert!(!plan.amounts.contains_key(&n));
    assert_eq!(plan.submitted, n + 1);
    assert!(plan.pricing_passes <= 3);
}

#[test]
fn no_extra_capacity_is_borrowed_from_later_passes() {
    let p = chain(3, Row::Equal(0.), Row::Equal(1.), 1., 1.)
        .finish()
        .unwrap();
    for batch_size in [1, 2] {
        let result = |max_passes| {
            p.solve_generated_with(GenerationLimits {
                max_passes,
                batch_size,
            })
        };
        let rounds = 3_usize.div_ceil(batch_size);
        let error = result(rounds - 1).unwrap_err();
        assert_eq!(
            error,
            ResolutionError::IncompletePricing { passes: rounds - 1 }
        );
        assert_eq!(result(rounds).unwrap().cost, 3.);
    }
}

#[test]
fn slack_opposite_bounds_and_zero_net_terms_do_not_force_companions() {
    let mut b = ActivityTable::new();
    let rows = [
        Row::AtMost(1.),
        Row::AtLeast(-2.),
        Row::AtMost(2.),
        Row::AtLeast(0.),
        Row::AtMost(0.),
        Row::Equal(0.),
        Row::Equal(1.),
        Row::Equal(-1.),
    ];
    for (i, row) in rows.into_iter().enumerate() {
        b.row(i, row).unwrap();
    }
    b.activity(
        0,
        -2.,
        [
            (0, 1.),
            (1, -1.),
            (2, 1.),
            (3, 1.),
            (4, -1.),
            (5, -1.),
            (5, 1.),
            (5, 0.),
            (6, 1.),
            (7, -1.),
        ],
    )
    .unwrap();
    for (i, sign) in [1., -1., -1., 1., 1., -1., 1.].into_iter().enumerate() {
        b.activity(i + 1, 5., [(i + 1, sign)]).unwrap();
    }
    let p = b.finish().unwrap();
    assert_eq!(p.solve(LpSolver::Highs).unwrap().cost, -2.);
    let delayed = p.solve_generated().unwrap();
    assert_eq!(delayed.cost, -2.);
    assert_eq!(delayed.submitted, 1);
}

#[test]
fn shared_recycling_and_alternative_sources_do_not_prune_or_duplicate() {
    let recycle = |suppliers: &[f64]| {
        let mut model = ActivityTable::new();
        model.row(0, Row::Equal(1.)).unwrap();
        model.row(1, Row::Equal(0.)).unwrap();
        model.row(2, Row::Equal(0.)).unwrap();
        model.activity(0, 3., [(0, 1.), (1, -1.), (2, 1.)]).unwrap();
        for (i, &cost) in suppliers.iter().enumerate() {
            model.activity(i + 1, cost, [(1, 1.), (2, -1.)]).unwrap();
        }
        // A dormant alternative leaves space in the batch to follow
        // both links back around the cycle.
        model.activity(suppliers.len() + 1, 6., []).unwrap();
        model.finish().unwrap()
    };
    for suppliers in [&[1.][..], &[7., 1.][..]] {
        let p = recycle(suppliers);
        for result in [p.solve(LpSolver::Highs), p.solve_generated()] {
            let plan = result.unwrap();
            assert_eq!(plan.cost, 4.);
            assert_eq!(plan.amounts.len(), 2);
            assert_eq!(plan.amounts[&suppliers.len()], 1.);
            if plan.column_generation {
                assert_eq!(plan.submitted, suppliers.len() + 1);
                // Only a unique counterpart can be admitted before the
                // next pricing pass. The final pass certifies optimality.
                assert_eq!(plan.pricing_passes, suppliers.len() + 1);
            }
        }
    }
    let missing = recycle(&[]);
    assert_eq!(
        missing.solve(LpSolver::Highs).unwrap_err(),
        ResolutionError::Infeasible
    );
    assert_eq!(
        missing.solve_generated().unwrap_err(),
        ResolutionError::Infeasible
    );
}
