//! A bounded two-activity LP always has an optimal vertex if it is feasible.
//! Enumerate intersections using integers, with no dependency on any of the
//! implementations under test. Coefficients are at most 4, bounds at most
//! 52, so even the cross products below fit comfortably in i64.

use metatorio_production::{ActivityTable, Plan, Row};
use metatorio_solver::{LpSolver, lp_model::ResolutionError};
use std::cmp::Ordering::{self, Equal, Greater, Less};

#[derive(Copy, Clone, Debug)]
struct Constraint(i64, i64, Ordering, i64);

fn optimum(rows: &[Constraint], c: i64, d: i64) -> Option<f64> {
    let mut best: Option<(i64, i64)> = None;
    for (i, &Constraint(a, b, _, r)) in rows.iter().enumerate() {
        for &Constraint(u, v, _, w) in &rows[..i] {
            let det = a * v - b * u;
            if det == 0 {
                continue;
            }
            let x = (r * v - b * w) * det.signum();
            let y = (a * w - r * u) * det.signum();
            let den = det.abs();
            if rows.iter().any(|&Constraint(p, q, sense, t)| {
                let order = (p * x + q * y).cmp(&(t * den));
                order != Equal && order != sense
            }) {
                continue;
            }
            let score = c * x + d * y;
            if best.is_none_or(|(n, k)| score * k < n * den) {
                best = Some((score, den))
            }
        }
    }
    best.map(|(n, k)| n as f64 / k as f64)
}

fn solve(rows: &[Constraint], c: i64, d: i64) {
    let expected = optimum(rows, c, d);
    // Nonnegativity is implicit in an activity and explicit in the oracle.
    let mut input = ActivityTable::new();
    for (i, &Constraint(_, _, sense, r)) in rows.iter().enumerate().skip(2) {
        input
            .row(
                i,
                match sense {
                    Equal => Row::Equal(r as f64),
                    Less => Row::AtMost(r as f64),
                    Greater => Row::AtLeast(r as f64),
                },
            )
            .unwrap();
    }
    for (id, cost) in [c, d].into_iter().enumerate() {
        let terms = rows
            .iter()
            .enumerate()
            .skip(2)
            .map(|(i, r)| (i, [r.0, r.1][id] as f64));
        input.activity(id, cost as f64, terms).unwrap();
    }
    let program = input.finish().unwrap();
    let verify = |name: &str, result: Result<Plan<usize, usize>, ResolutionError>| {
        let context = || format!("{name} cost [{c},{d}], rows {rows:?}, expected {expected:?}");
        let Some(best) = expected else {
            assert_eq!(
                result.unwrap_err(),
                ResolutionError::Infeasible,
                "{}",
                context()
            );
            return;
        };
        let plan = result.unwrap_or_else(|e| panic!("{}: {e}", context()));
        let [x, y] = [0, 1].map(|i| plan.amounts.get(&i).copied().unwrap_or(0.));
        for &Constraint(a, b, sense, rhs) in rows {
            let error = a as f64 * x + b as f64 * y - rhs as f64;
            assert!(
                match sense {
                    Equal => error.abs() <= 1e-6,
                    Less => error <= 1e-6,
                    Greater => error >= -1e-6,
                },
                "{}: {plan:?}",
                context()
            );
        }
        for cost in [plan.cost, c as f64 * x + d as f64 * y] {
            assert!((cost - best).abs() < 1e-6, "{}: {plan:?}", context());
        }
    };
    for backend in LpSolver::ALL.into_iter().filter(|s| s.is_available()) {
        verify(backend.as_str(), program.solve(backend));
    }
    #[cfg(feature = "highs")]
    verify(
        "delayed",
        program.solve_generated_with(metatorio_production::GenerationLimits {
            batch_size: 1,
            max_passes: 4,
        }),
    );
}

#[test]
fn exact_vertices_check_feasibility_objective_and_primal_on_all_backends() {
    let mut state = 8762_u32;
    let mut sample = |n: i64| {
        state = state.wrapping_mul(1664525).wrapping_add(1013904223);
        i64::from(state >> 8) % n
    };
    for case in 0..512 {
        let mut rows = vec![
            Constraint(1, 0, Greater, 0),
            Constraint(0, 1, Greater, 0),
            Constraint(1, 0, Less, 6),
            Constraint(0, 1, Less, 6),
        ];
        let (x, y) = (sample(7), sample(7));
        for _ in 0..2 + sample(3) {
            let (p, q) = (sample(9) - 4, sample(9) - 4);
            let sense = [Less, Greater, Equal][sample(3) as usize];
            let rhs = if case % 2 == 0 {
                sample(17) - 8
            } else {
                let slack = sample(5);
                p * x
                    + q * y
                    + match sense {
                        Equal => 0,
                        Less => slack,
                        Greater => -slack,
                    }
            };
            rows.push(Constraint(p, q, sense, rhs));
        }
        solve(&rows, sample(9) - 4, sample(9) - 4);
    }
}
