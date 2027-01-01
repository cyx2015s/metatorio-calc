use super::*;
use crate::TargetSpec;
use metatorio_solver::LpSolver;
use metatorio_tasks::CancellationToken;

type Fixture = BalanceModel<&'static str, &'static str>;
const ROUTES: [(&str, f64, f64); 4] = [
    ("slow", 1., 5.),
    ("mixed", 2., 2.),
    ("fast", 4., 1.),
    ("worse", 4., 8.),
];
fn routes() -> Fixture {
    plant(ROUTES)
}
fn plant(choices: impl IntoIterator<Item = (&'static str, f64, f64)>) -> Fixture {
    BalanceModel::new_simple(
        [("science", 1.)].into_iter().collect(),
        choices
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
        m.metric(|_, _| 0., |_, _| 1.).unwrap(),
        m.metric(|_, s| s.cost, |_, _| 0.).unwrap(),
    )
}
fn close(a: f64, b: f64) {
    assert!((a - b).abs() < 1e-5, "{a} != {b}");
}

#[test]
fn column_offsets_do_not_survive_rebuilding_a_model() {
    let before = Model::new(routes()).unwrap();
    let (ore, power) = axes(&before);
    let mut after = Model::new(plant(ROUTES.into_iter().rev())).unwrap();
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
    let data = BalanceModel::new_simple(
        [("out", 1e9)].into_iter().collect(),
        [("x", 0.), ("y", 5e-9), ("z", 1e4)]
            .into_iter()
            .map(|(id, c)| (id, ([("out", 1.)].into_iter().collect(), c)))
            .collect(),
    )
    .with_solver(LpSolver::Highs);
    for unit in [1e-12, 1e-9, 1., 1e-8] {
        let mut m = Model::new(data.clone()).unwrap();
        let axis = m
            .metric(|&id, _| if id == "y" { 0. } else { unit }, |_, _| 0.)
            .unwrap();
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
    let axis = m
        .metric(
            |&id, _| match id {
                "x" => -1e-11,
                "y" => -1.,
                _ => 1e12,
            },
            |_, _| 0.,
        )
        .unwrap();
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
            let data = BalanceModel::new_simple(
                [("out", target)].into_iter().collect(),
                [0., premium, 1e4]
                    .into_iter()
                    .enumerate()
                    .map(|(i, c)| (i, ([("out", 1.)].into_iter().collect(), c)))
                    .collect(),
            )
            .with_solver(backend);
            let mut m = Model::new(data).unwrap();
            let axis = m.metric(|&i, _| factors[i], |_, _| 0.).unwrap();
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
    problem.activities.revise(|a| {
        Some(
            a.terms()
                .map(|(&k, v)| (k, v))
                .chain([("watts", -1e9 * a.cost)])
                .collect(),
        )
    });
    let model = Model::new(problem).unwrap();
    let ore = model
        .metric(|_, _| 0., |id, _| f64::from(*id == "ore"))
        .unwrap();
    let power = model
        .metric(
            |_, a| -a.terms().find(|(k, _)| **k == "watts").unwrap().1 / 1e9,
            |_, _| 0.,
        )
        .unwrap();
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
}

#[test]
fn recycling_and_purchase_limits_only_charge_the_supply_column() {
    let mut problem = routes();
    problem.activities.revise(|a| {
        (*a.key == "fast").then(|| {
            a.terms()
                .map(|(&k, v)| (k, v))
                .chain([("scrap", 3.)])
                .collect()
        })
    });
    problem
        .activities
        .activity(
            "recycle",
            0.,
            [("ore", 1.), ("scrap", -1.)].into_iter().collect(),
        )
        .unwrap();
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
    p.activities.revise(|a| {
        Some(
            a.terms()
                .map(|(&k, v)| (k, v))
                .chain([("waste", 1.)])
                .collect(),
        )
    });
    p.activities
        .activity("sink", 4., [("waste", -1.)].into_iter().collect())
        .unwrap();
    let s = Model::new(p).unwrap().sensitivity().unwrap();
    close(s.prices["waste"], -4.);
    close(s.prices["science"], 12.);
    close(s.reduced["mixed"], 0.);
}

#[test]
fn lexicographic_ties_single_point_unbounded_infeasible_and_cancelled() {
    let p = plant([("slow", 1., 1.), ("fast", 4., 1.)]);
    let mut m = Model::new(p).unwrap();
    let (x, y) = axes(&m);
    let f = m.frontier(&x, &y, Default::default(), |_, _| {}).unwrap();
    assert_eq!(f.points.len(), 1);
    close(f.points[0].x, 1.);
    close(f.points[0].y, 1.);
    let negative = m.metric(|_, _| 0., |_, _| -1.).unwrap();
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
        p.activities.fix(&"fast", Some(0.25)).unwrap();
        p.activities
            .activity("lab", 3., [("lab", 1.)].into_iter().collect())
            .unwrap();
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
    p.activities
        .activity(
            "duplicate",
            1000.,
            [("ore", -1.), ("science", 1.)].into_iter().collect(),
        )
        .unwrap();
    let m = Model::new(p).unwrap();
    let (x, _) = axes(&m);
    let y = m
        .metric(
            |id, s| if *id == "duplicate" { 5. } else { s.cost },
            |_, _| 0.,
        )
        .unwrap();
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
    let data = BalanceModel::new_simple(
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
        let power = m
            .metric(|&id, _| if id == "cheap" { mw } else { 0. }, |_, _| 0.)
            .unwrap();
        m.limit(&power, false, 60. * mw, penalty.map(|p| p / mw))
            .unwrap();
        let result = m.sensitivity().unwrap();
        close(-result.limits[0] * mw, avoided_cost);
        close(result.dual_cost, 100. + 40. * avoided_cost);
        close(m.solve(None).unwrap().cost, result.dual_cost);
    }
}
fn rays(rows: &[(&'static str, f64, f64)], target: f64) -> Model<&'static str, &'static str> {
    Model::new(BalanceModel::new_simple(
        [("x", target)].into_iter().collect(),
        rows.iter()
            .map(|&(id, a, c)| (id, ([("x", a)].into_iter().collect(), c)))
            .collect(),
    ))
    .unwrap()
}

#[test]
fn an_unbounded_relaxation_can_have_a_bounded_physical_optimum() {
    let mut m = rays(&[("a", 1., -2.), ("b", -1., 1.)], 1.);
    assert!(matches!(m.solve(None), Err(Error::Unbounded)));
    let solution = m.select_face(&[["a", "b"]], None).unwrap();
    assert_eq!(solution.cost, -2.);
    assert_eq!(m.solve(None).unwrap().cost, -2.);
    let mut with_other_ray = rays(&[("a", 1., -2.), ("b", -1., 1.), ("c", -1., 1.)], 1.);
    assert!(matches!(
        with_other_ray.select_face(&[["a", "b"]], None),
        Err(Error::Unbounded)
    ));
}

#[test]
fn each_direction_preserves_existing_limits_and_local_marginals() {
    let mut m = rays(&[("a", 1., 1.), ("b", 1., 2.), ("c", 1., 4.)], 1.);
    for id in ["a", "b"] {
        m.activity_row(Row::AtMost(0.6), [(id, 1.)]).unwrap();
    }
    let cost = m.solve(None).unwrap().cost;
    assert!((cost - 1.4).abs() < 1e-8);
    let solution = m.select_face(&[["a", "b"]], None).unwrap();
    assert!((solution.cost - 2.2).abs() < 1e-8);
    let prices = m.sensitivity().unwrap();
    assert!((prices.dual_cost - 2.2).abs() < 1e-8);
    assert!((prices.targets[0] - 4.).abs() < 1e-8);
}

#[test]
fn overlapping_pairs_can_close_every_face_without_affecting_the_base() {
    let mut m = rays(&[("a", 1., 1.), ("b", 1., 2.), ("c", 1., 4.)], 1.);
    for id in ["a", "b", "c"] {
        m.activity_row(Row::AtMost(0.6), [(id, 1.)]).unwrap();
    }
    assert!(m.select_face(&[["absent", "b"]], None).is_err());
    assert!(m.select_face(&[["a", "a"]], None).is_err());
    assert!(matches!(
        m.select_face(&[["a", "b"], ["b", "c"], ["c", "a"]], None),
        Err(Error::Infeasible)
    ));
    assert!((m.solve(None).unwrap().cost - 1.4).abs() < 1e-8);
}
