//! A restricted row can read the entire native objective, including columns
//! that do not have activity IDs. Compare against the closed production LP.
#![cfg(feature = "highs")]

use metatorio_production::{
    BalanceModel,
    analysis::{Limit as Bound, Model},
    column_gen::{HighsColumnGenMaster, MasterSolveState, SideRow},
};
use metatorio_solver::{Error, LpSolver, Sparse};

type Data = BalanceModel<&'static str, u64>;
type Master = HighsColumnGenMaster<&'static str, u64>;
type Limit = SideRow<&'static str, u64>;

fn seed(terms: &[(&'static str, f64)], cost: f64) -> Data {
    Data::new_simple(
        Sparse::from_iter([("T", 1.)]),
        [(7, (terms.iter().copied().collect(), cost))]
            .into_iter()
            .collect(),
    )
    .with_solver(LpSolver::Highs)
    .with_strict_source(true)
    .with_strict_sink(true)
}

#[test]
fn ceiling_includes_all_trades_and_both_soft_directions_in_any_order() {
    // The only unit needs one purchase and one disposal. Its signed cost
    // is 3 + 4 - 2. A shortfall of one and excess of one add 3 + 2.
    let mut p = seed(&[("T", 1.), ("feed", -1.), ("waste", 1.)], 3.);
    p.sources.insert("feed", 4.);
    p.sinks.insert("waste", -2.);
    for cap in [9., 10.] {
        let mut full = Model::new(p.clone()).unwrap();
        let work = full.metric(|_, _| 1., |_, _| 0.).unwrap();
        for lower in [true, false] {
            full.limit(&work, lower, 2., Some(3.)).unwrap();
            full.limit(&work, lower, 0., Some(2.)).unwrap();
        }
        full.limit(&full.cost(), false, cap, None).unwrap();
        let expected = match full.solve(None) {
            Ok(s) => Some(s.cost),
            Err(Error::Infeasible) => None,
            Err(e) => panic!("{e}"),
        };
        assert_eq!(expected, (cap == 10.).then_some(10.));
        for position in 0..3 {
            // A game can supply these in document order. Compare the batch
            // to an independently assembled, explicit slack-first model.
            let mut closed = Model::new(p.clone()).unwrap();
            let work = closed.metric(|_, _| 1., |_, _| 0.).unwrap();
            let interval = |v, price| Bound::Linear {
                metric: work.clone(),
                min: Some(v),
                max: Some(v),
                penalty: Some(price),
            };
            let mut batch = vec![interval(2., 3.), interval(0., 2.)];
            batch.insert(
                position,
                Bound::Cost {
                    min: None,
                    max: Some(cap),
                },
            );
            let rows = closed.constrain_all(batch).unwrap();
            assert_eq!((rows[position].min, rows[position].max), (None, Some(4)));
            match closed.solve(None) {
                Ok(s) => {
                    assert_eq!(Some(s.cost), expected);
                    assert_eq!(rows[position].metric.value(&s), s.cost);
                }
                Err(Error::Infeasible) => assert_eq!(expected, None),
                Err(err) => panic!("{err}"),
            }
            let soft = |value, penalty| Limit {
                min: Some(value),
                max: Some(value),
                penalty: Some(penalty),
                activities: Sparse::from_iter([(7, 1.)]),
                ..Default::default()
            };
            let mut limits = vec![soft(2., 3.), soft(0., 2.)];
            limits.insert(
                position,
                Limit {
                    max: Some(cap),
                    cost_weight: 1.,
                    ..Default::default()
                },
            );
            let mut master = Master::from_seed_with_side_rows(&p, &limits).unwrap();
            master.use_compact_phase_one();
            let actual = match master.solve_phase2_sparse().unwrap() {
                MasterSolveState::Infeasible => {
                    let phase = master.solve_phase1().unwrap();
                    assert!(phase.artificial_sum > 0. && phase.side_duals[position] < 0.);
                    None
                }
                MasterSolveState::Optimal {
                    cost,
                    primal_flows,
                    num_cols,
                    nonzero_cols,
                    ..
                } => {
                    assert_eq!(primal_flows, Sparse::from_iter([(7, 1.)]));
                    // Three physical columns plus two pairs of slacks.
                    assert_eq!((num_cols, nonzero_cols), (7, 5));
                    Some(cost)
                }
                other => panic!("{other:?}"),
            };
            assert_eq!(actual, expected, "cap at {position}");
        }
    }
}

#[test]
fn phase_one_prices_late_costs_and_combines_the_explicit_supply_term() {
    // One T from one purchase. 2C - purchases - activity <= 4 permits
    // the route costing 1, but routes costing 2 or 3 are too expensive.
    let make = [("T", 1.), ("feed", -1.)];
    let mut p = seed(&make, 3.);
    p.sources.insert("feed", 2.);
    let row = Limit {
        max: Some(4.),
        cost_weight: 2.,
        supplies: Sparse::from_iter([("feed", -1.)]),
        activities: Sparse::from_iter([(7, -1.)]),
        ..Default::default()
    };
    let mut m = Master::from_seed_with_side_rows(&p, &[row]).unwrap();
    m.add_flow_with_side_rows(41, Sparse::from_iter(make), 2., &[-1.])
        .unwrap();
    assert!(matches!(
        m.solve_phase2().unwrap(),
        MasterSolveState::Infeasible
    ));
    let phase = m.solve_phase1().unwrap();
    assert!(phase.artificial_sum > 0. && phase.side_duals[0] < 0.);
    // Phase I has no direct charge. The ceiling still sees 2*1 - 1.
    let rc = phase
        .effective_duals
        .get("feed")
        .copied()
        .unwrap_or_default()
        - phase.effective_duals["T"]
        - phase.side_duals[0];
    assert!(rc < 0.);
    m.add_flow_with_side_rows(93, Sparse::from_iter(make), 1., &[-1.])
        .unwrap();
    let MasterSolveState::Optimal {
        cost, primal_flows, ..
    } = m.solve_phase2_sparse().unwrap()
    else {
        panic!("a tight ceiling must admit the cheaper route");
    };
    assert_eq!(cost, 3.);
    assert_eq!(primal_flows, Sparse::from_iter([(93, 1.)]));
}

#[test]
fn phase_two_preserves_raw_prices_when_cost_and_explicit_coefficients_cancel() {
    let p = seed(&[("T", 1.)], 4.);
    for sign in [1., -1.] {
        // x + y = 1, C = 4x + y, 2C - 8x + 2y = 4y <= 2.
        let row = Limit {
            max: (sign > 0.).then_some(2.),
            min: (sign < 0.).then_some(-2.),
            cost_weight: 2. * sign,
            activities: Sparse::from_iter([(7, -8. * sign)]),
            ..Default::default()
        };
        let mut m = Master::from_seed_with_side_rows(&p, &[row]).unwrap();
        m.add_flow_with_side_rows(13, Sparse::from_iter([("T", 1.)]), 1., &[2. * sign])
            .unwrap();
        let MasterSolveState::Optimal {
            cost,
            primal_flows,
            effective_duals,
            side_duals,
            ..
        } = m.solve_phase2().unwrap()
        else {
            panic!()
        };
        assert_eq!(primal_flows, Sparse::from_iter([(7, 0.5), (13, 0.5)]));
        assert_eq!(cost, 2.5);
        assert_eq!(effective_duals["T"], 4.);
        assert_eq!(side_duals, [-0.75 * sign]);
    }
}

#[test]
fn an_unrepresentable_cost_projection_cannot_leave_rows_or_ids_behind() {
    let p = seed(&[("T", 1.)], 0.);
    let limit = |cost_weight| Limit {
        max: Some(1.),
        cost_weight,
        ..Default::default()
    };
    for w in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
        assert!(Master::from_seed_with_side_rows(&p, &[limit(w)]).is_err());
    }
    for (w, cost, explicit) in [
        (f64::from_bits(1), 0.5, 1.), // nonzero product underflows before addition
        (f64::MAX, 2., 1.),
        (1., 1. + f64::EPSILON, -1.), // cancellation leaves an unsupported nonzero term
    ] {
        let mut m = Master::from_seed_with_side_rows(&p, &[limit(w)]).unwrap();
        let shape = (m.num_cols(), m.num_rows());
        let late = Sparse::from_iter([("new", 1.)]);
        assert!(
            m.add_flow_with_side_rows(100, late.clone(), cost, &[explicit])
                .is_err()
        );
        assert_eq!((m.num_cols(), m.num_rows()), shape);
        assert!(m.flow_ids().copied().eq([7]));
        m.add_flow_with_side_rows(100, late, 0., &[1.]).unwrap();
        assert_eq!((m.num_cols(), m.num_rows()), (shape.0 + 1, shape.1 + 1));
        assert!(
            matches!(m.solve_phase2().unwrap(), MasterSolveState::Optimal { cost, .. } if cost == 0.)
        );
    }
}

#[test]
fn a_failed_batch_restores_penalties_indices_and_ability_to_extend_cost() {
    let p = seed(&[("T", 1.)], 4.);
    let mut model = Model::new(p).unwrap();
    let work = model.metric(|_, _| 1., |_, _| 0.).unwrap();
    model.limit(&work, true, 0., None).unwrap();
    let original = model.cost();
    let before = model.size();
    let soft = || Bound::Linear {
        metric: work.clone(),
        min: None,
        max: Some(0.),
        penalty: Some(2.),
    };
    let cap = |v| Bound::Cost {
        min: None,
        max: Some(v),
    };
    // Stage a charge, bind one cost row, then fail on the second bound.
    assert!(
        model
            .constrain_all(vec![cap(6.), soft(), cap(f64::NAN)])
            .is_err()
    );
    assert_eq!(model.size().variables, before.variables);
    assert_eq!(model.size().constraints, before.constraints);
    let first = model.sensitivity().unwrap();
    assert_eq!((first.solution.cost, first.limits.len()), (4., 1));
    // The original metric still describes this point. Only the good batch
    // contributes a penalty and both row positions include the earlier row.
    assert_eq!(original.value(&first.solution), 4.);
    let rows = model.constrain_all(vec![cap(6.), soft()]).unwrap();
    assert_eq!(rows[0].max, Some(2));
    assert_eq!(rows[1].max, Some(1));
    assert!(model.limit(&work, false, 0., Some(1.)).is_err());
    assert!(model.constrain_all(vec![soft()]).is_err());
    let second = model.sensitivity().unwrap();
    assert_eq!((second.solution.cost, second.limits.len()), (6., 3));
    assert_eq!(rows[0].metric.value(&second.solution), 6.);
}

#[test]
fn incremental_calls_cannot_cap_an_outdated_objective() {
    let p = seed(&[("T", 1.)], 4.);
    let mut model = Model::new(p.clone()).unwrap();
    let work = model.metric(|_, _| 1., |_, _| 0.).unwrap();
    let original = model.cost();
    model.limit(&work, false, 0., Some(2.)).unwrap();
    assert!(model.limit(&original, false, 5., None).is_err());
    assert_eq!(model.solve(None).unwrap().cost, 6.);
    let mut early = Model::new(p).unwrap();
    let work = early.metric(|_, _| 1., |_, _| 0.).unwrap();
    early.limit(&early.cost(), false, 5., None).unwrap();
    assert!(early.limit(&work, false, 0., Some(2.)).is_err());
    early.limit(&work, false, 2., None).unwrap();
    assert_eq!(early.solve(None).unwrap().cost, 4.);
}

#[test]
fn native_orders_share_study_prices_and_exact_parallel_reduction() {
    use metatorio_production::{ActivityTable, Row};
    use metatorio_solver::EditSession;
    // The two lines look identical at backend precision. Their difference
    // forces at least half a unit of fine material even in the relaxed order.
    let d = 2f64.powi(-35);
    let order = 1. + d / 2.;
    let base = [("mass", 1.), ("grade", 1.)];
    let fine = [("mass", 1.), ("grade", 1. + d)];
    let data = BalanceModel::new_simple(
        [("mass", 1.), ("grade", order)].into_iter().collect(),
        [
            ("base", (base.into_iter().collect(), 0.)),
            ("fine", (fine.into_iter().collect(), 1.)),
        ]
        .into_iter()
        .collect(),
    )
    .with_solver(LpSolver::Highs);
    let mut b = ActivityTable::new();
    b.row("mass", Row::Equal(1.)).unwrap();
    b.row("grade", Row::AtLeast(order)).unwrap();
    b.activity("base", 0., base).unwrap();
    b.activity("fine", 1., fine).unwrap();
    let program = b.finish().unwrap();
    let (mut study, keys) = program.into_study(LpSolver::Highs).unwrap();
    let work = study.metric([(keys.column("fine").unwrap(), 1.)]).unwrap();
    study.constrain(&work, Row::AtMost(0.25), Some(2.)).unwrap();
    let mut production = Model::new(data.clone()).unwrap();
    let meter = production
        .metric(|name, _| if *name == "fine" { 1. } else { 0. }, |_, _| 0.)
        .unwrap();
    production.limit(&meter, false, 0.25, Some(2.)).unwrap();

    let s = study.sensitivity().unwrap();
    let p = production.sensitivity().unwrap();
    // y=1/2, cost y + 2(y-1/4)=1. Increasing grade by d costs 3,
    // increasing the fixed total by d saves 3. Check native dual signs.
    let close = |actual: f64, expected: f64| {
        assert!((actual - expected).abs() < 1e-8, "{actual} != {expected}")
    };
    close(work.value(s.solution()), 0.5);
    for cost in [
        s.solution().cost,
        p.solution.cost,
        s.dual_cost(),
        p.dual_cost,
    ] {
        close(cost, 1.);
    }
    for (name, expected) in [("mass", -3.), ("grade", 3.)] {
        close(s.price(keys.row(name).unwrap()).unwrap() * d, expected);
        close(p.prices[name] * d, expected);
    }
    // Retarget the exact order, without a penalty. The readout must give
    // the original physical total, never the transformed difference row.
    let session = EditSession::default();
    let mut prepared = None;
    let first = data.solve_and_prepare(Some(&session), |_| {}, Some(&mut prepared));
    close(first.get_cost().unwrap(), 0.5);
    let revised = 1. + 0.75 * d;
    let edited = prepared.unwrap().resolve(&[1., revised], &session).unwrap();
    close(edited.get_cost().unwrap(), 0.75);
    assert_eq!(edited.get_sum_of(&"grade"), Some(revised));
}
