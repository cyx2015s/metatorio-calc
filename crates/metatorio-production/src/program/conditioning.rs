//! Hand-solvable counterexamples. No solver is the oracle for another solver.
use super::*;

fn solvers() -> impl Iterator<Item = LpSolver> {
    LpSolver::ALL.into_iter().filter(|s| s.is_available())
}

#[test]
fn nested_cancellation_in_a_column_cannot_create_free_fuel() {
    let (a, b) = (2_f64.powi(108), 2_f64.powi(54));
    for mut terms in [
        [a, b, -1., -a, -b],
        [-a, -b, b, -1., a],
        [-1., b, a, -b, -a],
    ] {
        for _ in 0..terms.len() {
            let mut builder = ActivityTable::new();
            builder.row(0, Row::Equal(1.)).unwrap();
            builder.row(1, Row::Equal(0.)).unwrap();
            builder
                .activity(0, 1., [(0, 1.)].into_iter().chain(terms.map(|v| (1, v))))
                .unwrap();
            let program = builder.finish().unwrap();
            assert_eq!(program.columns.terms(0), &[(0, 1.), (1, -1.)]);
            terms.rotate_right(1);
        }
    }
}

#[test]
fn a_gap_is_not_an_allowance_on_the_whole_factory() {
    for (q, d) in [(2_f64.powi(24), 2_f64.powi(-12)), (2_f64.powi(37), 1.)] {
        for backup in [false, true] {
            let mut b = ActivityTable::new();
            b.row(0, Row::Equal(q)).unwrap();
            b.row(1, Row::AtMost(q - d)).unwrap();
            b.activity(0, 0., [(0, 1.), (1, 1.)]).unwrap();
            if backup {
                b.activity(1, 1. / d, [(0, 1.)]).unwrap();
            }
            let p = b.finish().unwrap();
            let check = |result: Result<Plan<usize, usize>, Error>, solver: &str| {
                if backup {
                    let plan = result.unwrap_or_else(|e| panic!("{solver} q={q}: {e}"));
                    assert!((plan.cost - 1.).abs() < 1e-6, "{solver} q={q}: {plan:?}");
                } else {
                    assert_eq!(result.unwrap_err(), Error::Infeasible, "{solver} q={q}");
                }
            };
            for solver in solvers().filter(|&s| s != LpSolver::Clarabel) {
                check(p.solve(solver), &solver.to_string());
            }
            #[cfg(feature = "highs")]
            check(p.solve_generated(), "generated");
        }
    }
}

#[test]
fn power_of_two_changes_of_activity_row_and_cost_units() {
    for (x, y, k) in [
        (2_f64.powi(-34), 1., 1.),
        (2_f64.powi(-16), 2_f64.powi(18), 1.),
        (1., 1., 2_f64.powi(40)),
        (1., 1., 1.),
    ] {
        let mut b = ActivityTable::new();
        b.row(0, Row::Equal(1.)).unwrap();
        b.row(1, Row::AtMost(3. / 8.)).unwrap();
        b.activity(0, 0., [(0, x), (1, x)]).unwrap();
        b.activity(1, y * k, [(0, y)]).unwrap();
        let p = b.finish().unwrap();
        for s in solvers() {
            let plan = p
                .solve(s)
                .unwrap_or_else(|e| panic!("{s} {x}/{y}/{k}: {e}"));
            assert!(
                (plan.cost / k - 5. / 8.).abs() < 1e-7,
                "{s} {x}/{y}/{k}: {plan:?}"
            );
        }
        #[cfg(feature = "highs")]
        assert!((p.solve_generated().unwrap().cost / k - 5. / 8.).abs() < 1e-7);
    }
    for a in [1e-120, 1e15, 1e20] {
        let mut b = ActivityTable::new();
        b.row(0, Row::Equal(a)).unwrap();
        b.activity(0, 1., [(0, a)]).unwrap();
        let p = b.finish().unwrap();
        for s in solvers() {
            let plan = p.solve(s).unwrap_or_else(|e| panic!("{s} {a}: {e}"));
            assert!((plan.cost - 1.).abs() < 1e-7, "{s} {a}: {plan:?}");
        }
    }
}

#[test]
fn a_small_unit_saving_can_be_an_unbounded_ray() {
    for (unit, gain) in [(1., 2f64.powi(-40)), (2f64.powi(35), 1.)] {
        for capped in [false, true] {
            let mut b = ActivityTable::new();
            b.row(0, Row::Equal(0.)).unwrap();
            let mut y = vec![(0, -unit)];
            if capped {
                b.row(1, Row::AtMost(1. / gain)).unwrap();
                y.push((1, 1.));
            }
            b.activity(0, 1., [(0, 1.)]).unwrap();
            b.activity(1, -(unit + gain), y).unwrap();
            let p = b.finish().unwrap();
            let check = |result: Result<Plan<usize, usize>, Error>, solver: &str| {
                if capped {
                    let plan = result.unwrap_or_else(|e| panic!("{solver} {unit}: {e}"));
                    assert!((plan.cost + 1.).abs() < 1e-7, "{solver} {unit}: {plan:?}");
                } else {
                    assert_eq!(result.unwrap_err(), Error::Unbounded, "{solver} {unit}");
                }
            };
            #[cfg(feature = "highs")]
            check(p.solve_generated(), "generated");
            for s in solvers().filter(|s| matches!(s, LpSolver::Highs | LpSolver::Microlp)) {
                check(p.solve(s), &s.to_string());
            }
        }
    }
}

#[test]
fn a_common_price_does_not_change_a_binding_capacity() {
    let (x, y, r, s) = (2f64.powi(12), 2f64.powi(-16), 2f64.powi(35), 2f64.powi(34));
    for c in [-22, -10, 0, 4, 7, 10, 16, 31] {
        let price = 2f64.powi(c);
        let mut b = ActivityTable::new();
        b.row(0, Row::Equal(r)).unwrap();
        b.row(1, Row::AtMost(0.375 * s)).unwrap();
        b.activity(0, 0., [(0, r * x), (1, s * x)]).unwrap();
        b.activity(1, price * y, [(0, r * y)]).unwrap();
        let p = b.finish().unwrap();
        for solver in solvers() {
            let plan = p
                .solve(solver)
                .unwrap_or_else(|e| panic!("{solver} {c}: {e}"));
            assert!(
                (plan.cost / price - 0.625).abs() < 1e-7,
                "{solver} {c}: {plan:?}"
            );
        }
        #[cfg(feature = "highs")]
        assert!((p.solve_generated().unwrap().cost / price - 0.625).abs() < 1e-7);
    }
}

#[test]
fn cancellation_in_the_objective_is_independent_of_column_order() {
    let (a, b) = (2_f64.powi(40), 2_f64.powi(-14));
    for terms in [[a, b, -a], [a, -a, b]] {
        let mut builder = ActivityTable::new();
        for (i, c) in terms.into_iter().enumerate() {
            builder.row(i, Row::Equal(1.)).unwrap();
            builder.activity(i, c, [(i, 1.)]).unwrap();
        }
        let p = builder.finish().unwrap();
        for solver in solvers().filter(|&s| s != LpSolver::Clarabel) {
            assert_eq!(p.solve(solver).unwrap().cost, b, "{solver}");
        }
        #[cfg(feature = "highs")]
        assert_eq!(p.solve_generated().unwrap().cost, b);
    }
}

#[test]
fn nearly_parallel_constraints_are_not_redundant() {
    for e in [30, 34, 38, 40, 45, 48, 51] {
        for scale in [1., 2_f64.powi(e), -2_f64.powi(-e)] {
            let d = 2f64.powi(-e);
            let mut b = ActivityTable::new();
            let rhs = scale * (1. + 0.5 * d);
            let bound = if scale < 0. {
                Row::AtMost(rhs)
            } else {
                Row::AtLeast(rhs)
            };
            b.row(1, bound).unwrap();
            b.row(0, Row::Equal(1.)).unwrap();
            b.activity(0, 0., [(1, scale), (0, 1.)]).unwrap();
            b.activity(1, 1., [(0, 1.), (1, scale * (1. + d))]).unwrap();
            let p = b.finish().unwrap();
            assert_eq!(p.rows()[&1], bound);
            let prices = Sparse::from_iter([(0, -1. / d), (1, 1. / (scale * d))]);
            assert_eq!(p.quote(&prices, Phase::Cost).unwrap(), [0., 0.]);
            let check = |result: Result<Plan<usize, usize>, Error>, solver: &str| {
                let plan = result.unwrap_or_else(|err| panic!("{solver} {e} {scale}: {err}"));
                assert!(
                    (plan.cost - 0.5).abs() < 1e-7,
                    "{solver} {e} {scale}: {plan:?}"
                );
                assert!((plan.totals[&1] / scale - 1. - d / 2.).abs() < 1e-7);
            };
            for solver in solvers() {
                check(p.solve(solver), &solver.to_string());
            }
            #[cfg(feature = "highs")]
            check(p.solve_generated(), "generated");
        }
    }
}
