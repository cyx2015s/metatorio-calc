//! Independent checks on the production adapter's projection of a closed LP.
#![cfg(any(feature = "highs", feature = "microlp"))]
#[cfg(feature = "highs")]
use metatorio_production::column_gen::{HighsColumnGenMaster, MasterSolveState};
use metatorio_production::{BalanceModel, ProductionSolution, analysis::Model};
use metatorio_solver::{EditSession, LpSolver, matrix::Row};

const SOLVER: LpSolver = if cfg!(feature = "highs") {
    LpSolver::Highs
} else {
    LpSolver::Microlp
};

// In the mixed-port test the simplex divides by the soft-row coefficients.
// Check IDs and order exactly, allowing roundoff only on computed values.
fn near(x: f64, expected: f64) {
    assert!(
        (x - expected).abs() <= 32. * f64::EPSILON * expected.abs().max(1.),
        "{x} != {expected}"
    );
}

fn assert_ports<K: PartialEq + std::fmt::Debug, const N: usize>(
    mut actual: impl Iterator<Item = (K, f64)>,
    expected: [(K, f64); N],
) {
    for (id, amount) in expected {
        let (key, value) = actual.next().unwrap();
        assert_eq!(key, id);
        near(value, amount);
    }
    assert!(actual.next().is_none());
}

#[test]
fn consumption_can_be_satisfied_by_an_explicit_sink_alone() {
    let data = BalanceModel::<_, u64>::new_simple(
        [("waste", -2.)].into_iter().collect(),
        Default::default(),
    )
    .with_solver(SOLVER)
    .with_strict_source(true)
    .with_strict_sink(true)
    .with_sinks([("waste", 3.)].into_iter().collect());
    let study = Model::new(data.clone()).unwrap();
    let reference = study.solve(None).unwrap();
    assert_eq!(reference.cost, 6.);
    let other = Model::new(data.clone()).unwrap();
    assert!(matches!(
        other.decode(study.solve(None).unwrap()),
        ProductionSolution::NotSolved { .. }
    ));
    #[cfg(feature = "highs")]
    {
        let mut restricted = HighsColumnGenMaster::from_seed(&data).unwrap();
        let MasterSolveState::Optimal {
            cost,
            primal_flows,
            nonzero_cols,
            num_cols,
            ..
        } = restricted.solve_phase2().unwrap()
        else {
            panic!()
        };
        assert_eq!(cost, reference.cost);
        assert_eq!(
            (nonzero_cols, num_cols, restricted.flow_ids().len()),
            (1, 1, 0)
        );
        assert!(primal_flows.is_empty());
    }
    let mut prepared = None;
    let first = data.solve_and_prepare(None, |_| {}, Some(&mut prepared));
    assert_eq!(first.get_cost(), Some(reference.cost));
    let session = EditSession::default();
    let table = prepared.unwrap();
    assert!(table.resolve(&[1.], &session).is_none());
    assert_eq!(
        table.resolve(&[-3.], &session).unwrap().get_cost(),
        Some(9.)
    );
}

#[test]
fn a_zero_column_equality_depends_on_its_rhs() {
    for weight in [1., 0., -0.] {
        let mut data = BalanceModel::<_, u64>::new_simple(
            [("idle", 0.)].into_iter().collect(),
            Default::default(),
        )
        .with_solver(SOLVER)
        .with_strict_source(true);
        data.target[0].coefficients.insert("idle", weight);
        let session = EditSession::default();
        let mut prepared = None;
        let first = data
            .clone()
            .solve_and_prepare(Some(&session), |_| {}, Some(&mut prepared));
        assert_eq!(first.get_cost(), Some(0.));
        let template = prepared.unwrap();
        for rhs in [0., 1e-18, -1e-18, 0.] {
            let mut trial = data.clone();
            trial.target[0].constant = rhs;
            let expected = (rhs == 0.).then_some(0.);
            let repeated = template.resolve(&[rhs], &session);
            assert_eq!(repeated.as_ref().and_then(|p| p.get_cost()), expected);
            assert_eq!(trial.clone().solve().get_cost(), expected);
            assert_eq!(
                Model::new(trial.clone())
                    .unwrap()
                    .solve(None)
                    .ok()
                    .map(|p| p.cost),
                expected
            );
            #[cfg(feature = "highs")]
            {
                let mut master = HighsColumnGenMaster::from_seed(&trial).unwrap();
                let cost = match master.solve_phase2().unwrap() {
                    MasterSolveState::Optimal { cost, .. } => Some(cost),
                    MasterSolveState::Infeasible => None,
                    MasterSolveState::Unbounded => panic!(),
                };
                assert_eq!(cost, expected);
            }
        }
    }
}

#[test]
fn projection_retains_net_flow_and_overlapping_target_prices() {
    // Target equations each require one independent producer. An absent
    // marginal input could contribute to all three at their stated weights.
    // Evaluate its price and an independent signed coproduct in either order.
    let large = 2f64.powi(40);
    let trace = 2f64.powi(-16);
    for weights in [[large, trace, -large], [large, -large, trace]] {
        let mut data = BalanceModel::new_simple(
            [("a", 1.), ("b", 1.), ("c", 1.)].into_iter().collect(),
            [u64::MAX, 2, 900]
                .into_iter()
                .zip(["a", "b", "c"])
                .zip(weights)
                .map(|((id, name), w)| (id, ([(name, 1.), ("net", w)].into_iter().collect(), 1.)))
                .collect(),
        )
        .with_solver(SOLVER)
        .with_strict_source(true);
        data.unconstrained.insert("net");
        for (target, w) in data.target.iter_mut().zip(weights) {
            target.coefficients.insert("marginal", w);
        }
        let model = Model::new(data.clone()).unwrap();
        let s = model.sensitivity().unwrap();
        assert_eq!(s.targets, [1., 1., 1.]);
        assert_eq!(s.prices["marginal"], trace);
        #[cfg(feature = "highs")]
        {
            let mut master = HighsColumnGenMaster::from_seed(&data).unwrap();
            let MasterSolveState::Optimal {
                effective_duals,
                cost,
                ..
            } = master.solve_phase2().unwrap()
            else {
                panic!()
            };
            assert_eq!(cost, s.solution.cost);
            assert_eq!(effective_duals["marginal"], trace);
        }
        assert_eq!(model.decode(s.solution).get_sum_of(&"net"), Some(trace));
        assert_eq!(data.solve().get_sum_of(&"net"), Some(trace));
    }
}

#[cfg(feature = "highs")]
#[test]
fn an_invalid_projection_cannot_become_an_empty_late_column() {
    let mut data = BalanceModel::<_, u64>::new_simple(
        [("real", 1.)].into_iter().collect(),
        [(77, ([("real", 1.)].into_iter().collect(), 3.))]
            .into_iter()
            .collect(),
    )
    .with_strict_source(true);
    data.target[0].coefficients.insert("late", f64::NAN);
    assert!(Model::new(data.clone()).is_err());
    assert!(HighsColumnGenMaster::from_seed(&data).is_err());
    data.target[0]
        .coefficients
        .insert("late", f64::from_bits(1));
    let mut master = HighsColumnGenMaster::from_seed(&data).unwrap();
    let dimensions = (master.num_cols(), master.num_rows());
    let invalid = [("more", -1.), ("late", 0.25)].into_iter().collect();
    assert!(master.add_flow(88, invalid, 0.).is_err());
    assert_eq!((master.num_cols(), master.num_rows()), dimensions);
    master
        .add_flow(88, [("real", 1.)].into_iter().collect(), 1.)
        .unwrap();
    let MasterSolveState::Optimal { cost, .. } = master.solve_phase2().unwrap() else {
        panic!()
    };
    assert_eq!(cost, 1.);
    data.flows.insert(
        88,
        metatorio_production::FlowSpec {
            coefficients: [("more", -1.), ("late", 0.25)].into_iter().collect(),
            fixed: None,
            cost: 0.,
        },
    );
    assert!(Model::new(data.clone()).is_err());
    assert!(HighsColumnGenMaster::from_seed(&data).is_err());
}

#[test]
fn mixed_ports_and_later_penalties_preserve_sparse_application_ids() {
    let mut data = BalanceModel::new_simple(
        [("deliver", 3.)].into_iter().collect(),
        [
            (
                u64::MAX,
                ([("absent", -1.), ("deliver", 1.)].into_iter().collect(), 0.),
            ),
            (
                42,
                (
                    [("ore", -2.), ("fuel", -3.), ("waste", 1.), ("deliver", 1.)]
                        .into_iter()
                        .collect(),
                    2.,
                ),
            ),
            (0, ([("deliver", 1.)].into_iter().collect(), 20.)),
        ]
        .into_iter()
        .collect(),
    )
    .with_solver(SOLVER)
    .with_strict_source(true)
    .with_strict_sink(true)
    .with_sources(
        [("fuel", 1.), ("waste", 50.), ("ore", 2.)]
            .into_iter()
            .collect(),
    )
    .with_sinks([("waste", 4.)].into_iter().collect());
    data.flows[&42].fixed = Some(1.);
    #[cfg(feature = "highs")]
    {
        let mut master = HighsColumnGenMaster::from_seed(&data).unwrap();
        master
            .add_flow(128, [("deliver", 1.)].into_iter().collect(), 30.)
            .unwrap();
        assert_eq!(
            master.flow_ids().copied().collect::<Vec<_>>(),
            [u64::MAX, 42, 0, 128]
        );
        let MasterSolveState::Optimal {
            cost,
            nonzero_cols,
            num_cols,
            ..
        } = master.solve_phase2().unwrap()
        else {
            panic!()
        };
        // Two activities, two supplies, one sink. Neither idle recipe contributes.
        assert_eq!((cost, nonzero_cols, num_cols), (53., 5, 8));
    }
    let mut model = Model::new(data.clone()).unwrap();
    assert_eq!(model.size().variables, 7);
    let cancelled = model.try_metric(
        |key, _| if *key == 42 { Err("cancelled") } else { Ok(1.) },
        |_, _| panic!("visited sources after cancellation"),
        |_| "invalid",
    );
    assert!(matches!(cancelled, Err("cancelled")));
    assert!(model.metric(|_, _| 1., |_, _| f64::NAN).is_err());
    let metric = model
        .metric(
            |key, _| match *key {
                42 => 11.,
                0 => 17.,
                _ => 0.,
            },
            |item, _| match *item {
                "fuel" => 5.,
                "ore" => 7.,
                _ => 0.,
            },
        )
        .unwrap();
    let usage = model
        .activity_row(Row::AtLeast(0.), [(0, 1.), (42, 3.)])
        .unwrap();
    assert!(model.activity_row(Row::AtLeast(0.), [(1, 1.)]).is_err());
    model.limit(&metric, true, 75., Some(3.)).unwrap();
    assert_eq!(model.size().variables, 8);
    let point = model.solve(None).unwrap();
    assert_ports(
        model.activities(&point).map(|(&k, v)| (k, v)),
        [(u64::MAX, 0.), (42, 1.), (0, 2.)],
    );
    assert_ports(
        model.supplies(&point).map(|(&k, v)| (k, v)),
        [("fuel", 3.), ("waste", 0.), ("ore", 2.)],
    );
    near(metric.value(&point), 74.);
    near(usage.value(&point), 5.);
    // One 13-cost producer, two 20-cost producers and one penalty unit.
    near(point.cost, 56.);
    let mut prepared = None;
    let session = EditSession::default();
    let first = data.solve_and_prepare(Some(&session), |_| {}, Some(&mut prepared));
    near(first.get_cost().unwrap(), 53.);
    let table = prepared.unwrap();
    for target in [4., 1., 3.] {
        let out = table.resolve(&[target], &session).unwrap();
        let ProductionSolution::Solved {
            prim, sum, cost, ..
        } = out
        else {
            panic!()
        };
        assert_ports(
            prim.into_iter(),
            [(u64::MAX, 0.), (42, 1.), (0, target - 1.)],
        );
        near(sum["deliver"], target);
        // These are physical quantities before the external transactions.
        // Readback from a balanced row must not include the purchases/sale.
        near(sum["ore"], -2.);
        near(sum["fuel"], -3.);
        near(sum["waste"], 1.);
        near(cost, 13. + 20. * (target - 1.));
    }
}

#[test]
fn warm_totals_keep_physical_order_zero_entries_and_unsubmitted_ports() {
    let large = 2f64.powi(40);
    let trace = 2f64.powi(-16);
    let mut data = BalanceModel::new_simple(
        [("a", 1.), ("b", 1.), ("c", 1.)].into_iter().collect(),
        [
            (
                u64::MAX,
                (
                    [
                        ("later", -0.),
                        ("a", 1.),
                        ("implicit", -3.),
                        ("indicator", large),
                        ("nil", 0.),
                        ("ordinary", large),
                    ]
                    .into_iter()
                    .collect(),
                    1.,
                ),
            ),
            (
                0,
                (
                    [
                        ("b", 1.),
                        ("later", 5.),
                        ("nil", -0.),
                        ("indicator", trace),
                        ("ordinary", trace),
                    ]
                    .into_iter()
                    .collect(),
                    2.,
                ),
            ),
            (
                42,
                (
                    [
                        ("c", 1.),
                        ("indicator", -large),
                        ("ordinary", -large),
                        ("grain", 1e-18),
                        ("tail", 0.),
                        ("tail-with-sale", -0.),
                    ]
                    .into_iter()
                    .collect(),
                    3.,
                ),
            ),
        ]
        .into_iter()
        .collect(),
    )
    .with_solver(SOLVER)
    .with_strict_source(false);
    data.unconstrained.insert("indicator");
    data.unconstrained.insert("grain");
    // A single row may contain a zero weight, an overlap and a non-unit
    // weight. Those equations cannot stand in for an individual item.
    data.target[0].coefficients.insert("b", -0.5);
    data.target[0].coefficients.insert("later", 0.);
    data.target[0].constant = 0.5;
    data.target[1].coefficients.insert("b", 2.);
    data.target[1].constant = 2.;
    data.sources.insert("outside-only", 3.);
    data.sinks.insert("tail-with-sale", 3.);
    data.sources.insert("a", 9.);
    let session = EditSession::default();
    let mut prepared = None;
    let first = data
        .clone()
        .solve_and_prepare(Some(&session), |_| {}, Some(&mut prepared));
    let template = prepared.unwrap();
    let mut first = Some(first);
    for q in [1., 2., 4., 1.] {
        let rhs = [0.5 * q, 2. * q, q];
        for (target, b) in data.target.iter_mut().zip(rhs) {
            target.constant = b;
        }
        let warm = template.resolve(&rhs, &session).unwrap();
        let cold = data.clone().solve();
        for point in [cold, warm].into_iter().chain(first.take()) {
            let ProductionSolution::Solved {
                prim, sum, cost, ..
            } = point
            else {
                panic!("{point:?}")
            };
            assert_eq!(cost, 6. * q);
            assert_eq!(
                prim.into_iter().collect::<Vec<_>>(),
                [(u64::MAX, q), (0, q), (42, q)]
            );
            let entries: Vec<_> = sum.into_iter().map(|(k, v)| (k, v.to_bits())).collect();
            assert_eq!(
                entries,
                [
                    ("later", 5. * q),
                    ("a", q),
                    ("implicit", -3. * q),
                    ("indicator", trace * q),
                    ("nil", 0.),
                    ("ordinary", trace * q),
                    ("b", q),
                    ("c", q),
                    ("grain", 1e-18 * q),
                    ("tail", 0.),
                    ("tail-with-sale", 0.),
                ]
                .map(|(k, v)| (k, v.to_bits()))
            );
        }
    }
}

#[test]
fn support_omits_idle_activities_without_losing_trace_loads_or_declared_sources() {
    // The first activity is the only producer of "gate". Although it
    // costs too much to run, its declaration prevents a free import.
    let mut data = BalanceModel::new_simple(
        [("part", 1.)].into_iter().collect(),
        [
            (
                9_u64,
                ([("gate", 1.), ("idle", -1.)].into_iter().collect(), 100.),
            ),
            (0, ([("gate", -1.), ("part", 1.)].into_iter().collect(), 1.)),
            (
                u64::MAX,
                ([("bar", 1.), ("feed", -1.)].into_iter().collect(), 2.),
            ),
            (7, ([("part", 1.), ("bar", -1.)].into_iter().collect(), 3.)),
            (1, ([("trace", 1.)].into_iter().collect(), 0.)),
        ]
        .into_iter()
        .collect(),
    )
    .with_solver(SOLVER);
    data.flows[&1].fixed = Some(1e-18);
    data.unconstrained.insert("trace");
    let full = data.clone().solve();
    let support = data.clone().solve_support_with_progress(|_| {});
    let model = Model::new(data).unwrap();
    let point = model.solve(None).unwrap();
    assert_eq!(full.get_prim_of(&9), Some(0.));
    assert_eq!(full.get_prim_of(&1), Some(1e-18));
    for solution in [support, model.decode_support(point)] {
        let ProductionSolution::Solved {
            prim,
            sum,
            cost,
            open_inputs,
            ..
        } = solution
        else {
            panic!("missing candidate solution: {solution:?}")
        };
        assert_eq!(cost, 5.);
        assert_eq!(
            prim.into_iter().collect::<Vec<_>>(),
            [(u64::MAX, 1.), (7, 1.), (1, 1e-18)]
        );
        assert_eq!(
            sum.into_iter().collect::<Vec<_>>(),
            [("bar", 0.), ("feed", -1.), ("part", 1.), ("trace", 1e-18)]
        );
        assert_eq!(open_inputs, ["idle", "feed"]);
    }
}
