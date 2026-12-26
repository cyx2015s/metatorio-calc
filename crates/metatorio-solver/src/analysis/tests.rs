use super::*;
use crate::{LpSolver, TargetSpec, control::CancellationToken};

type Fixture = SolverData<&'static str, &'static str>;
fn routes() -> Fixture {
    SolverData::new_simple(
        [("science", 1.)].into_iter().collect(),
        [
            ("slow", 1., 5.),
            ("mixed", 2., 2.),
            ("fast", 4., 1.),
            ("worse", 4., 8.),
        ]
        .into_iter()
        .map(|(name, ore, power)| {
            (
                name,
                (
                    [("ore", -ore), ("science", 1.)].into_iter().collect(),
                    power,
                ),
            )
        })
        .collect(),
    )
    .with_sources([("ore", 3.)].into_iter().collect())
    .with_strict_source(true)
}

fn axes(m: &Model<&'static str, &'static str>) -> (Metric, Metric) {
    (
        m.metric(|_, _| 0., |_, _| 1.),
        m.metric(|_, s| s.cost, |_, _| 0.),
    )
}
fn close(a: f64, b: f64) {
    assert!((a - b).abs() < 1e-5, "{a} != {b}");
}

#[cfg(feature = "highs")]
#[test]
fn a_large_binding_limit_retains_the_price_of_a_real_or_paid_unit_after_retry() {
    let required = 2f64.powi(34);
    let trace = 2f64.powi(-22);
    for (penalty, price) in [(None, 1.5), (Some(2.), 1.5), (Some(1.), 1.)] {
        let data = SolverData::new_simple(
            Flow::from_iter([("trace", trace)]),
            [
                ("trace", (Flow::from_iter([("trace", 1.)]), 0.)),
                ("line", (Flow::default(), 3.)),
            ]
            .into_iter()
            .collect(),
        )
        .with_solver(LpSolver::Highs);
        let mut model = Model::new(data).unwrap();
        let metric = model.metric(|key, _| if *key == "line" { 2. } else { 0. }, |_, _| 0.);
        model.limit(&metric, true, required, penalty).unwrap();
        let ((solution, duals), factors) = model
            .with_balance_retry(|lp, skip| {
                if std::ptr::eq(lp, &model.base) {
                    return Err(Error::Other("force the same retry as a failed witness"));
                }
                lp.solve_highs_with_duals(skip)
            })
            .unwrap();
        model.check_limits(&solution).unwrap();
        assert_eq!(solution.cost, required * price);
        assert_eq!(
            metric.value(&solution),
            if price == 1. { 0. } else { required }
        );
        let &(index, unit) = factors.last().unwrap();
        assert_eq!(index, model.limits_start);
        assert!(unit < 1.);
        assert_eq!(duals[index] * unit, -price);
    }
}

#[test]
fn column_offsets_do_not_survive_rebuilding_a_model() {
    let before = Model::new(routes()).unwrap();
    let (ore, power) = axes(&before);
    let mut reordered = routes();
    reordered.flows.reverse();
    let mut after = Model::new(reordered).unwrap();
    assert!(after.limit(&power, false, 1., None).is_err());
    assert!(
        after
            .frontier(&ore, &after.cost(), FrontierOptions::default(), |_, _| {})
            .is_err()
    );
    let (_, power) = axes(&after);
    after.limit(&power.clone(), false, 1., None).unwrap();
    let solution = after.solve(None).unwrap();
    close(power.value(&solution), 1.);
    close(solution.cost, 13.);
}

#[cfg(feature = "highs")]
#[test]
fn soft_budget_cost_and_capacity_price_survive_unit_conversion() {
    let data = SolverData::new_simple(
        [("out", 1e9)].into_iter().collect(),
        [("x", 0.), ("y", 5e-9), ("z", 1e4)]
            .into_iter()
            .map(|(id, c)| (id, ([("out", 1.)].into_iter().collect(), c)))
            .collect(),
    )
    .with_solver(LpSolver::Highs);
    for unit in [1e-12, 1e-9, 1., 1e-8] {
        let mut m = Model::new(data.clone()).unwrap();
        let axis = m.metric(|&id, _| if id == "y" { 0. } else { unit }, |_, _| 0.);
        m.limit(&axis, false, 0., Some(1e-8 / unit)).unwrap();
        let sol = m.solve(None).unwrap();
        close(sol.cost, 5.);
        close(axis.value(&sol) / unit, 0.);
        let s = m.sensitivity().unwrap();
        close(s.solution.cost, 5.);
        close(s.dual_cost, 5.);
        assert!(s.reduced.values().all(|rc| *rc >= -1e-13));
        // Both x and the slack are zero. Any dual in this interval is valid.
        assert!((-1e-8 - 1e-13..=-5e-9 + 1e-13).contains(&(s.limits[0] * unit)));
    }
    // Such a row would lose the x term during loading. Even a feasible
    // primal and matching reported dual objective could then be suboptimal.
    let mut m = Model::new(data).unwrap();
    let axis = m.metric(
        |&id, _| match id {
            "x" => -1e-11,
            "y" => -1.,
            _ => 1e12,
        },
        |_, _| 0.,
    );
    assert!(m.limit(&axis, false, -0.005, None).is_err());
    assert!(
        m.frontier(&axis, &m.cost(), FrontierOptions::default(), |_, _| {})
            .is_err()
    );
}

#[test]
fn a_hard_limit_cannot_be_satisfied_by_a_tiny_negative_amount_or_a_unit_change() {
    for backend in LpSolver::ALL.into_iter().filter(|s| s.is_available()) {
        for (target, factors, rhs, premium, expected) in [
            (1., [1e9, 1e9 - 1., 1e9], 1e9 - 1., 1., 1.),
            (0.01, [1., 0., 1e9], 0.001, 100., 0.9),
        ] {
            let data = SolverData::new_simple(
                [("out", target)].into_iter().collect(),
                [0., premium, 1e4]
                    .into_iter()
                    .enumerate()
                    .map(|(i, c)| (i, ([("out", 1.)].into_iter().collect(), c)))
                    .collect(),
            )
            .with_solver(backend);
            let mut m = Model::new(data).unwrap();
            let axis = m.metric(|&i, _| factors[i], |_, _| 0.);
            m.limit(&axis, false, rhs, None).unwrap();
            for result in [m.solve(None), m.sensitivity().map(|s| s.solution)] {
                match result {
                    Ok(sol) => {
                        close(sol.cost, expected);
                        assert!(axis.value(&sol) <= rhs + 1e-5);
                    }
                    Err(Error::Str(_) | Error::Other(_))
                        if !matches!(backend, LpSolver::Highs | LpSolver::Soplex) => {}
                    other => panic!("{backend} failed a feasible cap: {:?}", other.err()),
                }
            }
        }
    }
}

#[test]
fn three_vertices_and_support_budget_across_backends() {
    for backend in LpSolver::ALL.into_iter().filter(|s| s.is_available()) {
        let m = Model::new(routes().with_solver(backend)).unwrap();
        let (x, y) = axes(&m);
        let f = m
            .frontier(&x, &y, FrontierOptions::default(), |_, _| {})
            .unwrap();
        assert_eq!(f.pending, 0, "{backend}");
        assert_eq!(f.points.len(), 3, "{backend}");
        for (p, (ore, power)) in f.points.iter().zip([(1., 5.), (2., 2.), (4., 1.)]) {
            close(p.x, ore);
            close(p.y, power);
            close(p.solution.cost, 3. * ore + power);
        }
        let f = m
            .frontier(
                &x,
                &y,
                FrontierOptions {
                    budget: 6,
                    ..Default::default()
                },
                |_, _| {},
            )
            .unwrap();
        assert_eq!((f.solves, f.pending, f.points.len()), (6, 1, 2));
    }
}

#[test]
fn sensitivity_includes_expression_weights_and_signed_balance_prices() {
    for backend in LpSolver::ALL.into_iter().filter(|s| s.is_available()) {
        let mut problem = routes().with_solver(backend);
        problem.target = vec![TargetSpec {
            constant: 2.,
            coefficients: [("science", 2.)].into_iter().collect(),
        }];
        let m = Model::new(problem).unwrap();
        let result = m.sensitivity().unwrap();
        close(result.prices["ore"], 3.);
        close(result.prices["science"], 8.);
        close(result.targets[0], 4.);
        close(result.reduced["slow"], 0.);
        close(result.reduced["mixed"], 0.);
        close(result.reduced["fast"], 5.);
        close(result.dual_cost, 8.);
        close(result.solution.cost, 8.);
    }
}

#[cfg(feature = "highs")]
#[test]
fn cost_replay_keeps_large_power_balances_and_later_prices_in_original_units() {
    let mut problem = routes().with_solver(LpSolver::Highs).with_strict_sink(true);
    // One unit of the second indicator is 1 GW, while the source is priced
    // by the watt. The replay must not rescale the stored LP or either axis.
    problem.sources.insert("watts", 1e-5);
    for spec in problem.flows.values_mut() {
        spec.coefficients.insert("watts", -1e9 * spec.cost);
    }
    let model = Model::new(problem).unwrap();
    let ore = model.metric(|_, _| 0., |id, _| f64::from(*id == "ore"));
    let power = model.metric(|_, spec| -spec.coefficients["watts"] / 1e9, |_, _| 0.);
    let curve = model
        .frontier(&ore, &power, FrontierOptions::default(), |_, _| {})
        .unwrap();
    assert_eq!((curve.points.len(), curve.pending), (3, 0));
    for (point, (x, y)) in curve.points.iter().zip([(1., 5.), (2., 2.), (4., 1.)]) {
        close(point.x, x);
        close(point.y, y);
        close(point.solution.cost, 3. * x + 10001. * y);
        let (_, watts) = model
            .supplies(&point.solution)
            .find(|(k, _)| **k == "watts")
            .unwrap();
        close(watts / 1e9, y);
    }
    let prices = model.sensitivity().unwrap();
    assert!((prices.prices["watts"] - 1e-5).abs() < 1e-10);
    close(prices.solution.cost, 10013.);

    // Exercise the fallback independently of which version of HiGHS rejects
    // the unscaled basis. Prices are per watt even when the retry used MW.
    let ((solution, duals), factors) = model
        .with_balance_retry(|lp, skip| {
            if std::ptr::eq(lp, &model.base) {
                return Err(Error::Other("numerical failure"));
            }
            lp.solve_highs_with_duals(skip)
        })
        .unwrap();
    close(solution.cost, 10013.);
    let row = model.balances["watts"];
    assert_eq!(factors, [(row, 1e-6)]);
    assert!((duals[row] * factors[0].1 - prices.prices["watts"]).abs() < 1e-10);

    let ((retry, retry_duals), retry_factors) = model
        .with_balance_retry(|lp, skip| {
            if !skip {
                return Err(Error::Other("numerical failure after internal scaling"));
            }
            lp.solve_highs_with_duals(skip)
        })
        .unwrap();
    assert_eq!(retry_factors, factors);
    close(retry.cost, prices.solution.cost);
    assert!((retry_duals[row] * factors[0].1 - prices.prices["watts"]).abs() < 1e-10);

    for error in [
        Error::Infeasible,
        Error::Unbounded,
        Error::UnsupportedModel("test".into()),
    ] {
        let result = model.with_balance_retry::<()>(|lp, skip| {
            assert!(!skip);
            assert!(std::ptr::eq(lp, &model.base));
            Err(error.clone())
        });
        assert_eq!(result.unwrap_err(), error);
    }
}

#[test]
fn recycling_and_purchase_limits_only_charge_the_supply_column() {
    let mut problem = routes();
    problem
        .flows
        .get_mut("fast")
        .unwrap()
        .coefficients
        .insert("scrap", 3.);
    problem.flows.insert(
        "recycle",
        FlowSpec {
            coefficients: [("ore", 1.), ("scrap", -1.)].into_iter().collect(),
            cost: 0.,
            fixed: None,
        },
    );
    let mut m = Model::new(problem).unwrap();
    let (x, _) = axes(&m);
    m.limit(&x, false, 1., None).unwrap();
    let sol = m.solve(None).unwrap();
    close(x.value(&sol), 1.);
    close(sol.cost, 4.);
    m.limit(&x, true, 2., Some(7.)).unwrap();
    let sol = m.solve(None).unwrap();
    close(sol.cost, 11.);
    m.limit(&x, true, 2., None).unwrap();
    assert!(matches!(m.solve(None), Err(Error::Infeasible)));
}

#[test]
fn strict_sink_can_give_a_coproduct_a_negative_price() {
    let mut p = routes().with_strict_sink(true);
    for spec in p.flows.values_mut() {
        spec.coefficients.insert("waste", 1.);
    }
    p.flows.insert(
        "sink",
        FlowSpec {
            coefficients: [("waste", -1.)].into_iter().collect(),
            cost: 4.,
            fixed: None,
        },
    );
    let s = Model::new(p).unwrap().sensitivity().unwrap();
    close(s.prices["waste"], -4.);
    close(s.prices["science"], 12.);
    close(s.reduced["mixed"], 0.);
}

#[test]
fn lexicographic_ties_single_point_unbounded_infeasible_and_cancelled() {
    let mut p = routes();
    p.flows.get_mut("slow").unwrap().cost = 1.;
    let mut m = Model::new(p).unwrap();
    let (x, y) = axes(&m);
    let f = m.frontier(&x, &y, Default::default(), |_, _| {}).unwrap();
    assert_eq!(f.points.len(), 1);
    close(f.points[0].x, 1.);
    close(f.points[0].y, 1.);
    let negative = m.metric(|_, _| 0., |_, _| -1.);
    assert!(matches!(
        m.frontier(&negative, &y, Default::default(), |_, _| {}),
        Err(Error::Unbounded)
    ));
    let token = CancellationToken::default();
    let result = token.scope(|| {
        m.frontier(&x, &y, Default::default(), |n, _| {
            if n == 2 {
                token.cancel()
            }
        })
    });
    assert!(matches!(result,Err(Error::Str(s)) if s.contains("cancelled")));
    m.limit(&x, false, 0., None).unwrap();
    assert!(matches!(
        m.frontier(&x, &y, Default::default(), |_, _| {}),
        Err(Error::Infeasible)
    ));
}

#[test]
fn fixed_activities_and_overlapping_targets_keep_the_original_dual_objective() {
    for backend in LpSolver::ALL.into_iter().filter(|s| s.is_available()) {
        let mut p = routes().with_solver(backend);
        // Force an otherwise dominated route. Its bound contributes to the dual.
        p.flows.get_mut("fast").unwrap().fixed = Some(0.25);
        p.flows.insert(
            "lab",
            FlowSpec {
                coefficients: [("lab", 1.)].into_iter().collect(),
                cost: 3.,
                fixed: None,
            },
        );
        p.target.push(TargetSpec {
            constant: 3.,
            coefficients: [("lab", 1.), ("science", 2.)].into_iter().collect(),
        });
        let m = Model::new(p).unwrap();
        let result = m.sensitivity().unwrap();
        close(result.solution.cost, 8. + 5. * 0.25 + 3.);
        close(result.dual_cost, result.solution.cost);
        close(result.targets[0], 2.);
        close(result.targets[1], 3.);
        close(result.prices["science"], 8.);
        close(result.reduced["fast"], 5.);
    }
}

#[test]
fn third_objective_removes_costly_duplicates_without_exceeding_query_budget() {
    let mut p = routes();
    p.flows.insert(
        "duplicate",
        FlowSpec {
            coefficients: [("ore", -1.), ("science", 1.)].into_iter().collect(),
            cost: 1000.,
            fixed: None,
        },
    );
    let m = Model::new(p).unwrap();
    let (x, _) = axes(&m);
    let y = m.metric(
        |id, s| if *id == "duplicate" { 5. } else { s.cost },
        |_, _| 0.,
    );
    let mut steps = Vec::new();
    let f = m
        .frontier(
            &x,
            &y,
            FrontierOptions {
                budget: 10,
                tolerance: 1e-7,
            },
            |step, _| steps.push(step),
        )
        .unwrap();
    assert_eq!(f.pending, 0);
    assert_eq!(f.points.len(), 3);
    assert_eq!(f.solves, 10);
    assert_eq!(steps, (1..=10).collect::<Vec<_>>());
    close(f.points[0].solution.cost, 8.);
    assert!(
        m.activities(&f.points[0].solution)
            .any(|(r, n)| *r == "duplicate" && n.abs() < 1e-7)
    );
}

#[cfg(feature = "microlp")]
#[test]
fn a_native_dual_limit_prices_both_the_alternative_and_the_excess_column() {
    // One extra unit of cheap production avoids 3 cost units, unless
    // buying the excess is cheaper. The user quotes the cap in MW.
    let data = SolverData::new_simple(
        Flow::from_iter([("out", 100.)]),
        [("cheap", 1.), ("alternative", 4.)]
            .into_iter()
            .map(|(id, cost)| (id, (Flow::from_iter([("out", 1.)]), cost)))
            .collect(),
    )
    .with_solver(LpSolver::Microlp);
    let mw = 1e-6;
    for (penalty, avoided_cost) in [(None, 3.), (Some(5.), 3.), (Some(2.), 2.)] {
        let mut m = Model::new(data.clone()).unwrap();
        let power = m.metric(|&id, _| if id == "cheap" { mw } else { 0. }, |_, _| 0.);
        m.limit(&power, false, 60. * mw, penalty.map(|p| p / mw))
            .unwrap();
        assert_ne!(power.scale, 1.);
        let rows = m.explicit_dual(true).unwrap();
        close(-rows[m.limits_start] * power.scale * mw, avoided_cost);
        let dual: f64 = m.base.rows.iter().zip(rows).map(|(r, p)| r.rhs * p).sum();
        close(dual, 100. + 40. * avoided_cost);
        close(m.solve(None).unwrap().cost, dual);
    }
}
