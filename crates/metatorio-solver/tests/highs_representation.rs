//! Reject unsafe native encodings before HiGHS can discard information.
//! One cheap missing coefficient changes the optimum but not primal feasibility.
#![cfg(feature = "highs")]

use metatorio_solver::{
    EditSession, Error, LpSolver,
    activities::{Builder, Row},
    master::{Coverage, Generation, Offers, Prices, Pricing, Restricted},
    matrix::{Bounds as B, Matrix, RowId},
    study::Study,
};

const H: LpSolver = LpSolver::Highs;

fn near(actual: f64, expected: f64) {
    assert!(
        (actual - expected).abs() <= 1e-8 * expected.abs().max(1e-8),
        "{actual} != {expected}"
    );
}

#[test]
fn changing_units_preserves_signed_endpoints_parameters_and_original_prices() {
    const A: f64 = 1e-10;
    let setup = || {
        let mut m = Matrix::new();
        let x = m.column(B::new(-1. / A, 1. / A), 0.01 * A).unwrap();
        let y = m.column(B::NONNEGATIVE, 1.).unwrap();
        let row = m.row(B::fixed(0.5), [(x, A), (y, 1.)]).unwrap();
        (m, x, y, row)
    };
    let (m, x, y, row) = setup();
    let parameters = m.parameters(H, [row]).unwrap();
    let session = EditSession::default();
    for rhs in [-0.25_f64, 0.25, 1.25, -1.1, 0.5] {
        let point = parameters.solve(&[rhs], Some(&session));
        if rhs < -1. {
            assert!(matches!(point, Err(Error::Infeasible)));
            continue;
        }
        let point = point.unwrap();
        let amount = rhs.min(1.);
        near(point.value(x), amount / A);
        near(point.value(y), rhs - amount);
        near(point.cost, 0.01 * amount + (rhs - amount));
    }
    let (m, x, y, row) = setup();
    let quote = Study::new(m, H).unwrap().sensitivity().unwrap();
    near(quote.solution().value(x), 0.5 / A);
    near(quote.price(row).unwrap(), 0.01);
    near(quote.reduced(x).unwrap(), 0.);
    near(quote.reduced(y).unwrap(), 0.99);
    near(quote.dual_cost(), 0.005);
}

#[test]
fn explicit_units_let_an_open_pricer_offer_a_tiny_cheap_direction() {
    const A: f64 = 1e-10;
    const U: f64 = (1_u64 << 34) as f64;
    struct Cheap(RowId);
    impl Pricing for Cheap {
        fn price(&mut self, p: Prices<'_>, offers: &mut Offers<'_>) -> Result<Coverage, Error> {
            let cost = 0.01 * A * U;
            let column = [(self.0, A * U)];
            near(p.get(self.0)?, 1.);
            near(p.reduced_cost(cost, column)?, -0.99 * A * U);
            offers.add(0, B::new(0., 2. / A / U), cost, column)?;
            Ok(Coverage::Exhausted)
        }
    }
    let mut master = Restricted::new();
    let row = master.add_row(B::at_least(1.)).unwrap();
    let expensive = master.add_column(B::NONNEGATIVE, 1., [(row, 1.)]).unwrap();
    let mut generation = Generation::new(master);
    let family = generation.register(Cheap(row));
    let answer = generation.solve().unwrap();
    let (_, cheap) = answer.columns(family).unwrap().next().unwrap();
    near(answer.point.value(cheap).unwrap() * U, 1. / A);
    near(answer.point.value(expensive).unwrap(), 0.);
    near(answer.point.prices().get(row).unwrap(), 0.01);
    near(answer.point.cost, 0.01);
    assert_eq!(answer.pricing_passes, 1);
}

#[test]
fn small_omitted_coefficient_can_hide_a_hundredfold_improvement() {
    let session = EditSession::default();
    for a in [1e-10, 1e-9, 1e-13] {
        // min 1e-12*x + y with a=1e-10. The more expensive y=1
        // satisfies the original row, so checking the primal alone misses it.
        for edit in [None, Some(&session)] {
            let mut m = Matrix::new();
            let x = m.column(B::new(0., 1. / a), 0.01 * a).unwrap();
            let y = m.column(B::NONNEGATIVE, 1.).unwrap();
            m.row(B::at_least(1.), [(x, a), (y, 1.)]).unwrap();
            let p = m.solve_for_edit(H, edit).unwrap();
            near(p.cost, 0.01);
            near(p.value(x), 1. / a);
            near(p.value(y), 0.);
        }
        // Same inequalities as a finite activity catalog, using a row
        // instead of a bound. Full and delayed must keep both units.
        let mut b = Builder::new();
        b.row(0, Row::AtLeast(1.)).unwrap();
        b.row(1, Row::AtMost(1. / a)).unwrap();
        b.activity(0, 0.01 * a, [(0, a), (1, 1.)]).unwrap();
        b.activity(1, 1., [(0, 1.)]).unwrap();
        let program = b.finish().unwrap();
        for p in [
            program.solve(H).unwrap(),
            program.solve_generated().unwrap(),
        ] {
            near(p.cost, 0.01);
            near(p.amounts[&0], 1. / a);
        }
    }
}

fn unsupported<T: std::fmt::Debug>(answer: Result<T, Error>) {
    assert!(
        matches!(answer, Err(Error::UnsupportedModel(_))),
        "unexpected solution or diagnosis: {answer:?}"
    );
}

#[test]
fn finite_endpoints_and_costs_do_not_become_infinite_even_on_hot_edits() {
    let session = EditSession::default();
    for edit in [None, Some(&session)] {
        for sign in [-1., 1.] {
            // The same matrix and column bounds are reused. Only b and c
            // change, so both native update functions matter.
            let quote = |b: f64, c: f64| {
                let mut p = Matrix::new();
                let x = p.column(B::FREE, -sign * c).unwrap();
                p.row(B::at_most(b), [(x, sign)]).unwrap();
                p.solve_for_edit(H, edit).map(|s| s.cost)
            };
            near(quote(2., 1.).unwrap(), -2.);
            unsupported(quote(1e20, 1.));
            near(quote(3., 2.).unwrap(), -6.);
            unsupported(quote(3., 1e20));
            near(quote(4., 3.).unwrap(), -12.);
        }
        for bounds in [B::at_least(-1e20), B::at_most(1e20)] {
            let mut p = Matrix::new();
            p.column(bounds, if bounds.lower.is_finite() { 1. } else { -1. })
                .unwrap();
            unsupported(p.solve_for_edit(H, edit));
        }
    }
}

#[test]
fn unrepresentable_spans_do_not_leave_a_partially_submitted_lp() {
    for a in [1e15, 1e24] {
        let mut p = Matrix::new();
        let x = p.column(B::NONNEGATIVE, 1.).unwrap();
        p.row(B::at_least(1.), [(x, a)]).unwrap();
        p.row(B::at_most(1.), [(x, 1e-10)]).unwrap();
        unsupported(p.solve(H));
    }
    let mut master = Restricted::new();
    let target = master.add_row(B::at_least(1.)).unwrap();
    for a in [1e15, 1e24, 1e-10, 1e-9] {
        unsupported(master.add_column(B::NONNEGATIVE, 1., [(target, a)]));
    }
    unsupported(master.add_row(B::at_least(-1e20)));
    unsupported(master.add_column(B::at_most(1e20), 1., []));
    unsupported(master.add_column(B::NONNEGATIVE, 1e20, []));
    assert_eq!((master.num_rows(), master.num_cols()), (1, 0));

    // A swallowed adapter error is not a pricing certificate.
    struct Invalid(RowId);
    impl Pricing for Invalid {
        fn price(&mut self, _: Prices<'_>, offers: &mut Offers<'_>) -> Result<Coverage, Error> {
            let _ = offers.add(0, B::new(0., 1e10), 1e-12, [(self.0, 1e-10)]);
            Ok(Coverage::NoImprovement)
        }
    }
    master
        .add_column(B::NONNEGATIVE, 1., [(target, 1.)])
        .unwrap();
    let mut generation = Generation::new(master);
    generation.register(Invalid(target));
    unsupported(generation.solve());
}
