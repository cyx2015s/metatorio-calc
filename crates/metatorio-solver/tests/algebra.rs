//! Compare algebraic input, direct sparse input and repeated solves in original units.
use metatorio_solver::{
    LpSolver,
    lp_model::{Expression, ProblemVariables},
    matrix::{Bounds, Matrix},
};

#[test]
fn expression_grouping_does_not_erase_a_constraint_or_its_cost() {
    for solver in [LpSolver::Highs, LpSolver::Microlp]
        .into_iter()
        .filter(|solver| solver.is_available())
    {
        let mut direct = Matrix::new();
        let x = direct.column(Bounds::NONNEGATIVE, 1.).unwrap();
        direct
            .row(Bounds::fixed(2.), [(x, 1e16), (x, 1.), (x, -1e16)])
            .unwrap();
        let reference = direct.solve(solver).unwrap();
        assert_eq!((reference.value(x), reference.cost), (2., 2.));

        let mut vars = ProblemVariables::new();
        let y = vars.add(Bounds::NONNEGATIVE);
        let quantity = (1e16 * y + y) - 1e16 * y;
        let cost = 1e16 * y + (Expression::from(y) - 1e16 * y);
        let model = vars.minimise(cost, vec![quantity.eq(2.)]).unwrap();
        let actual = model.solve(solver).unwrap();
        assert_eq!(
            (actual.value(y), actual.cost),
            (reference.value(x), reference.cost)
        );
    }
}

#[test]
fn expression_constants_are_combined_before_rounding() {
    let mut vars = ProblemVariables::new();
    let x = vars.add(Bounds::NONNEGATIVE);
    let e = Expression::from(x) + (Expression::from(1e16) + 1.) - 1e16;
    assert_eq!(e.constant(), 1.);
    assert_eq!(e.leq(3.).expression().constant(), -2.);
}

#[test]
fn expression_multiplication_must_not_silently_drop_a_nonzero() {
    let tiny = f64::from_bits(1);
    let mut vars = ProblemVariables::new();
    let x = vars.add(Bounds::NONNEGATIVE);
    let term = 0.25 * (tiny * x);
    assert!(vars.minimise(term, vec![]).is_err());
    let vars = ProblemVariables::new();
    let offset = 0.25 * Expression::from(tiny);
    assert!(vars.minimise(offset, vec![]).is_err());
    let mut vars = ProblemVariables::new();
    let a = vars.add(Bounds::NONNEGATIVE);
    let b = vars.add(Bounds::NONNEGATIVE);
    let together = 0.5 * (tiny * a + tiny * a + 1e16 * b + b) - 5e15 * b;
    assert_eq!(
        together.linear_coefficients().collect::<Vec<_>>(),
        [(a, tiny), (b, 0.5)]
    );
}

#[test]
fn cancelling_foreign_variables_are_still_rejected() {
    let mut vars = ProblemVariables::new();
    let mut other = ProblemVariables::new();
    let x = vars.add(Bounds::NONNEGATIVE);
    let y = other.add(Bounds::NONNEGATIVE);
    assert!(vars.minimise(x.into(), vec![(y - y).eq(0.)]).is_err());
}

#[cfg(feature = "highs")]
mod highs {
    use super::*;
    use metatorio_solver::{EditSession, study::Study};

    // No numerical optimizer is needed to find these quantities: all are fixed to one.
    fn fixed_costs(with_offset: bool) -> Matrix {
        let mut matrix = Matrix::new();
        for cost in [1e16, 1.] {
            matrix.column(Bounds::fixed(1.), cost).unwrap();
        }
        if with_offset {
            matrix.offset(-1e16).unwrap();
        } else {
            matrix.column(Bounds::fixed(1.), -1e16).unwrap();
        }
        matrix
    }

    #[test]
    fn repeated_edits_and_cold_solves_evaluate_the_same_objective() {
        let session = EditSession::default();
        for reuse in [None, Some(&session), Some(&session)] {
            let point = fixed_costs(false)
                .solve_for_edit(LpSolver::Highs, reuse)
                .unwrap();
            assert_eq!(point.cost, 1.);
        }
    }

    #[test]
    fn additive_offsets_are_in_the_same_sum_as_the_column_costs() {
        let session = EditSession::default();
        for reuse in [None, Some(&session), Some(&session)] {
            let point = fixed_costs(true)
                .solve_for_edit(LpSolver::Highs, reuse)
                .unwrap();
            assert_eq!(point.cost, 1.);
        }
        let study = Study::new(fixed_costs(true), LpSolver::Highs).unwrap();
        let point = study.sensitivity().unwrap();
        assert_eq!((point.solution().cost, point.dual_cost()), (1., 1.));
    }

    #[test]
    fn conditioning_a_small_cost_does_not_scale_an_unrelated_offset() {
        let mut m = Matrix::new();
        let x = m.column(Bounds::NONNEGATIVE, 1e-12).unwrap();
        let demand = m.row(Bounds::fixed(1.), [(x, 1.)]).unwrap();
        m.offset(1e300).unwrap();
        let study = Study::new(m, LpSolver::Highs).unwrap();
        assert_eq!(study.solve(None).unwrap().cost, 1e300);
        let point = study.sensitivity().unwrap();
        assert_eq!(point.solution().value(x), 1.);
        assert_eq!(point.solution().cost, 1e300);
        assert_eq!(point.price(demand), Some(1e-12));
    }

    #[test]
    fn metrics_check_the_point_even_if_the_study_has_grown() {
        let make = |cost| {
            let mut m = Matrix::new();
            let x = m.column(Bounds::NONNEGATIVE, cost).unwrap();
            let row = m.row(Bounds::fixed(1.), [(x, 1.)]).unwrap();
            (x, row, Study::new(m, LpSolver::Highs).unwrap())
        };
        let (y, a, mut original) = make(2.);
        let (x, b, foreign) = make(4.);
        let prices = original.sensitivity().unwrap();
        assert_eq!(prices.price(a), Some(2.));
        assert_eq!(prices.price(b), None);
        assert_eq!(prices.reduced(x), None);
        let old = prices.solution();
        let cost = original.cost();
        assert_eq!(cost.get(&foreign.solve(None).unwrap()), None);
        original
            .constrain(
                &original.metric([(y, 1.)]).unwrap(),
                metatorio_solver::matrix::Row::AtMost(0.),
                Some(3.),
            )
            .unwrap();
        let new = original.solve(None).unwrap();
        assert_eq!(cost.get(old), Some(2.));
        assert_eq!(cost.get(&new), Some(2.));
        assert_eq!(original.cost().get(old), None);
        assert_eq!(original.cost().get(&new), Some(5.));
    }
}
