#![cfg(feature = "highs")]
use metatorio_production::{ActivityTable, Row};
use metatorio_solver::{Error, LpSolver};

fn factory(trim: bool) -> (f64, usize) {
    // a + b -> goal + waste must include a sink, a return cycle can have
    // positive net output even without a seed. A disconnected negative-cost
    // route must also survive (it consumes no target inputs).
    let mut b = ActivityTable::new();
    for (name, row) in [
        ("goal", Row::Equal(2.)),
        ("a", Row::Equal(0.)),
        ("b", Row::Equal(0.)),
        ("waste", Row::Equal(0.)),
        ("mine", Row::AtMost(2.)),
        ("coupon", Row::AtMost(3.)),
        ("unavailable", Row::AtLeast(0.)),
        ("permit", Row::Equal(0.)),
        ("gift", Row::AtLeast(0.)),
        ("load", Row::AtMost(-1.)),
        ("inert", Row::Equal(0.)),
    ] {
        b.row(name, row).unwrap();
    }
    b.activity("free but missing", 0., [("goal", 1.), ("unavailable", -1.)])
        .unwrap();
    b.activity("a", 1., [("a", 1.), ("mine", 1.)]).unwrap();
    b.activity(
        "indirect missing",
        -3.,
        [("permit", 1.), ("unavailable", -1.)],
    )
    .unwrap();
    b.activity("cycle", 2., [("b", -99.), ("b", 100.)]).unwrap();
    b.activity("free", 0., [("goal", 1.), ("permit", -1.)])
        .unwrap();
    b.activity(
        "final",
        1.,
        [("a", -1.), ("b", -1.), ("goal", 1.), ("waste", 2.)],
    )
    .unwrap();
    b.activity("surplus possible", 2., [("gift", 2.)]).unwrap();
    b.activity("drain", 0.5, [("waste", -1.)]).unwrap();
    b.activity(
        "redundant",
        5.,
        [("gift", 1.), ("inert", 1.), ("inert", -1.)],
    )
    .unwrap();
    b.activity("reward", -1., [("coupon", 1.)]).unwrap();
    b.activity("debt", 2., [("load", -1.)]).unwrap();
    let p = if trim {
        b.finish_relevant().unwrap()
    } else {
        b.finish().unwrap()
    };
    let full = p.solve(LpSolver::Highs).unwrap();
    let plan = p.solve_generated().unwrap();
    assert_eq!(full.cost, plan.cost);
    assert_eq!(plan.amounts["drain"], 4.);
    assert_eq!(plan.amounts["reward"], 3.);
    assert_eq!(plan.totals["unavailable"], 0.);
    (plan.cost, p.activities().len())
}

#[test]
fn sign_proof_preserves_downstream_sinks_cycles_and_rewards() {
    assert_eq!(factory(false), (9., 11));
    assert_eq!(factory(true), (9., 6));
}

#[test]
fn shrinking_a_capacity_to_zero_detects_the_broken_chain() {
    let mut b = ActivityTable::new();
    b.row("target", Row::AtLeast(1.)).unwrap();
    b.row("feed", Row::Equal(0.)).unwrap();
    b.row("cap", Row::AtMost(0.)).unwrap();
    b.activity("locked", 0., [("feed", 1.), ("cap", 1.)])
        .unwrap();
    b.activity("line", 1., [("feed", -1.), ("target", 1.)])
        .unwrap();
    assert!(matches!(b.finish_relevant(), Err(Error::Infeasible)));
}

#[test]
fn a_nearly_perfect_return_is_not_an_exact_zero() {
    let mut b = ActivityTable::new();
    b.row(0, Row::Equal(1.)).unwrap();
    b.row(1, Row::Equal(0.)).unwrap();
    b.activity(0, 1., [(0, 1.), (1, -1.), (1, 1. - f64::EPSILON)])
        .unwrap();
    assert!(matches!(b.finish_relevant(), Err(Error::Infeasible)));
}
