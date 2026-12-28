//! Public adapter tests with totals obtained independently of its port rules.
#![cfg(any(feature = "highs", feature = "microlp"))]
#[cfg(feature = "highs")]
use metatorio_production::column_gen::{HighsColumnGenMaster, MasterSolveState, SideRow};
use metatorio_production::{BalanceModel, FailureReason, ProductionSolution};
#[cfg(feature = "highs")]
use metatorio_production::{TargetSpec, analysis::Model};
#[cfg(feature = "highs")]
use metatorio_solver::Error;
use metatorio_solver::LpSolver;

type Data = BalanceModel<&'static str, u64>;
const SOLVER: LpSolver = if cfg!(feature = "highs") {
    LpSolver::Highs
} else {
    LpSolver::Microlp
};

fn missing(plan: Data, inputs: &[&str], outputs: &[&str]) {
    let ProductionSolution::NotSolved {
        reason: FailureReason::Infeasible,
        no_provider,
        no_consumer,
        ..
    } = plan.solve()
    else {
        panic!("must not solve")
    };
    assert_eq!(no_provider, inputs);
    assert_eq!(no_consumer, outputs);
}

#[test]
fn diagnostics_describe_active_balance_requirements() {
    let mut data = Data::new_simple(
        [("T", 1.)].into_iter().collect(),
        [(
            7,
            (
                [
                    ("T", 1.),
                    ("ore", -1.),
                    ("cooling", -1.),
                    ("open", -2.),
                    ("ash", 1.),
                    ("waste", 1.),
                ]
                .into_iter()
                .collect(),
                1.,
            ),
        )]
        .into_iter()
        .collect(),
    )
    .with_solver(SOLVER)
    .with_strict_source(true);
    // Only cooling is exempt. A zero weight cannot open the second
    // inlet, even when it appears on the same line as the target.
    data.target[0].coefficients.insert("open", 0.);
    data.unconstrained.insert("cooling");
    data.exact_balance.extend(["ash", "T", "open", "cooling"]);
    // A signed price alone is insufficient. Only a missing direction
    // at a constrained material port may produce a structural hint.
    let prices = [
        ("T", 1.),
        ("ore", 1.),
        ("cooling", 1.),
        ("open", 1.),
        ("ash", -1.),
        ("waste", -1.),
    ]
    .into_iter()
    .collect();
    let (providers, consumers) = data.phase_one_gaps(&prices).unwrap();
    assert_eq!(providers.as_slice(), &["ore", "open"]);
    assert_eq!(consumers.as_slice(), &["ash"]);
    missing(data.clone(), &["ore", "open"], &["ash"]);
    data.unconstrained.insert("open");
    let (providers, consumers) = data.phase_one_gaps(&prices).unwrap();
    assert_eq!(providers.as_slice(), &["ore"]);
    assert_eq!(consumers.as_slice(), &["ash"]);
    missing(data.clone(), &["ore"], &["ash"]);
    data.sinks.insert("ash", 3.);
    let loose = data.clone().with_strict_source(false);
    assert_eq!(loose.solve().get_cost(), Some(4.));
    missing(data.clone(), &["ore"], &[]);
    data.sources.insert("ore", 2.);
    assert_eq!(data.solve().get_cost(), Some(6.));
}

#[test]
fn opposite_ports_cannot_cover_a_signed_demand() {
    let mut plan = Data::new_simple(
        [("a", 1.), ("b", -1.), ("c", 1.), ("d", -1.), ("idle", 0.)]
            .into_iter()
            .collect(),
        Default::default(),
    )
    .with_solver(SOLVER)
    .with_strict_source(true)
    .with_strict_sink(true);
    plan.target[2].coefficients.insert("c", -2.);
    plan.target[3].coefficients.insert("d", -2.);
    plan.target[3].coefficients.insert("idle", 0.);
    plan.unconstrained.extend(["a", "c"]);
    plan.sinks = [("a", 1.), ("d", 1.), ("idle", 1.)].into_iter().collect();
    plan.sources = [("b", 1.), ("c", 1.)].into_iter().collect();
    let partial = [("a", 0.), ("c", -1.), ("d", 1.), ("idle", -1.)]
        .into_iter()
        .collect();
    let (providers, consumers) = plan.phase_one_gaps(&partial).unwrap();
    assert_eq!(providers.as_slice(), &["d"]);
    assert_eq!(consumers.as_slice(), &["c"]);
    missing(plan, &["a", "d"], &["b", "c"]);
}

#[test]
fn a_declared_but_fixed_zero_provider_is_not_an_implicit_supply() {
    let mut plan = Data::new_simple(
        [("T", 1.)].into_iter().collect(),
        [
            (1, ([("raw", -1.), ("T", 1.)].into_iter().collect(), 1.)),
            (2, ([("ore", 1.)].into_iter().collect(), 1.)),
        ]
        .into_iter()
        .collect(),
    )
    .with_solver(SOLVER);
    plan.flows[&2].fixed = Some(0.);
    plan.flows[&1].coefficients.insert("ore", -1.);
    // raw has no provider, so it can enter freely. ore is a closed port
    // even though the only declared producer is fixed out of service.
    missing(plan.clone(), &["ore"], &[]);
    plan.flows[&2].fixed = Some(1.);
    assert_eq!(plan.solve().get_cost(), Some(2.));
}

#[cfg(feature = "highs")]
type Master = HighsColumnGenMaster<&'static str, u64>;

#[cfg(feature = "highs")]
#[test]
fn a_positive_repair_price_on_a_capped_purchase_is_not_a_missing_supply() {
    let mut plan = Data::new_simple([("T", 1.)].into_iter().collect(), Default::default())
        .with_solver(SOLVER)
        .with_strict_source(true);
    plan.sources.insert("T", 2.);
    let row = SideRow {
        cost_weight: 0.,
        min: None,
        max: Some(1.),
        penalty: None,
        supplies: [("T", 2.)].into_iter().collect(),
        activities: Default::default(),
    };
    let mut master = Master::from_seed_with_side_rows(&plan, &[row]).unwrap();
    assert!(matches!(
        master.solve_phase2().unwrap(),
        MasterSolveState::Infeasible
    ));
    let repair = master.solve_phase1().unwrap();
    assert!(repair.artificial_sum > 0.);
    assert!(repair.effective_duals["T"] > 0.);
    let (providers, consumers) = plan.phase_one_gaps(&repair.effective_duals).unwrap();
    assert!(providers.is_empty() && consumers.is_empty());

    // An unavailable member has a positive effective price too, but the
    // target permits substitution. Neither member is individually required.
    plan.target[0].coefficients.insert("substitute", 1.);
    let prices = [("T", 1.), ("substitute", 1.)].into_iter().collect();
    let (providers, consumers) = plan.phase_one_gaps(&prices).unwrap();
    assert!(providers.is_empty() && consumers.is_empty());
}

#[cfg(feature = "highs")]
fn optimum(m: &mut Master) -> f64 {
    let MasterSolveState::Optimal { cost, .. } = m.solve_phase2().unwrap() else {
        panic!()
    };
    cost
}

#[cfg(feature = "highs")]
fn seed() -> Data {
    Data::new_simple(
        [("T", 1.)].into_iter().collect(),
        [(77, ([("T", 1.)].into_iter().collect(), 9.))]
            .into_iter()
            .collect(),
    )
    .with_solver(SOLVER)
    .with_strict_source(true)
}

#[cfg(feature = "highs")]
#[test]
fn a_late_consumer_cannot_depend_on_surplus_omitted_by_an_invalid_cone() {
    use metatorio_production::FlowSpec;
    for origin in ["purchase", "seed", "delayed"] {
        let mut data = seed();
        let producer = FlowSpec {
            coefficients: [("ore", 1.)].into_iter().collect(),
            cost: 1.,
            fixed: None,
        };
        match origin {
            "purchase" => {
                data.sources.insert("ore", 1.);
            }
            "seed" => {
                data.flows.insert(0, producer.clone());
            }
            _ => {}
        }
        let mut pruned =
            Master::from_seed_with_useful_rows(&data, Some(["T"].into_iter().collect())).unwrap();
        let mut exact = Master::from_seed(&data).unwrap();
        if origin == "delayed" {
            data.flows.insert(0, producer.clone());
            for m in [&mut pruned, &mut exact] {
                m.add_flow(0, producer.coefficients.clone(), 1.).unwrap();
            }
        }
        let process = FlowSpec {
            coefficients: [("new", 1.), ("ore", -1.), ("T", 1.)].into_iter().collect(),
            cost: 1.,
            fixed: None,
        };
        data.flows.insert(1, process.clone());
        assert_eq!(data.solve().get_cost(), Some(2.));
        exact.add_flow(1, process.coefficients.clone(), 1.).unwrap();
        assert_eq!(optimum(&mut exact), 2.);
        assert_eq!(pruned.num_rows(), 1);
        let dims = (pruned.num_rows(), pruned.num_cols());
        let result = pruned.add_flow(1, process.coefficients, 1.);
        if result.is_ok() {
            panic!(
                "a false cone ({origin}) admitted a price of {} instead of 2",
                optimum(&mut pruned)
            );
        }
        assert!(matches!(result, Err(Error::UnsupportedModel(reason)) if reason.contains("ore")));
        assert_eq!((pruned.num_rows(), pruned.num_cols()), dims);
        // Rejection is atomic. The ID and the earlier "new" surplus from
        // that same invalid column must not be remembered.
        pruned
            .add_flow(1, [("new", -1.), ("T", 1.)].into_iter().collect(), 1.)
            .unwrap();
        pruned
            .add_flow(2, [("new", 1.)].into_iter().collect(), 2.)
            .unwrap();
        assert_eq!(optimum(&mut pruned), 3.);
    }
}

#[cfg(feature = "highs")]
#[test]
fn a_surplus_filter_is_harmless_if_the_seed_contains_a_consumer() {
    use metatorio_production::FlowSpec;
    let mut data = seed();
    data.sources.insert("ore", 1.);
    data.flows.insert(
        0,
        FlowSpec {
            coefficients: [("T", 1.), ("ore", -1.)].into_iter().collect(),
            cost: 1.,
            fixed: None,
        },
    );
    data.flows.insert(
        1,
        FlowSpec {
            coefficients: [("spare", 1.)].into_iter().collect(),
            cost: 0.,
            fixed: Some(0.),
        },
    );
    let mut model =
        Master::from_seed_with_useful_rows(&data, Some(["T"].into_iter().collect())).unwrap();
    assert_eq!(optimum(&mut model), 2.);
    model
        .add_flow(2, [("spare", -1.), ("T", 1.)].into_iter().collect(), 0.)
        .unwrap();
    model
        .add_flow(3, [("spare", 1.)].into_iter().collect(), 1.)
        .unwrap();
    assert_eq!(optimum(&mut model), 1.);
}

#[cfg(feature = "highs")]
#[test]
fn profitable_resale_is_a_real_direction_of_the_linear_model() {
    let mut data = seed().with_strict_sink(true);
    data.sinks.insert("feed", -3.);
    // With no feed provider the strict balance prevents a free sale.
    assert_eq!(data.clone().solve().get_cost(), Some(9.));
    assert_eq!(optimum(&mut Master::from_seed(&data).unwrap()), 9.);
    data.sources.insert("feed", 2.);
    // An unused outlet has no provider. It cannot explain the unbounded
    // direction from buying and selling feed.
    data.sinks.insert("unused", 1.);
    let mut m = Master::from_seed(&data).unwrap();
    assert!(matches!(
        m.solve_phase2().unwrap(),
        MasterSolveState::Unbounded
    ));
    let model = Model::new(data.clone()).unwrap();
    let Err(error @ Error::Unbounded) = model.solve(None) else {
        panic!("the production study must preserve the resale direction")
    };
    assert_eq!(model.into_missing_directions(&error), (vec![], vec![]));
    let ProductionSolution::NotSolved {
        reason: FailureReason::Unbounded,
        description,
        no_provider,
        no_consumer,
    } = data.solve()
    else {
        panic!("arbitrage has no finite optimum")
    };
    assert!(description.contains("无界") && description.contains("降低"));
    assert!(no_provider.is_empty() && no_consumer.is_empty());
}

#[cfg(feature = "highs")]
#[test]
fn independent_hard_budgets_count_purchases_once_even_when_surplus_is_sold() {
    // Two production routes draw 1 and 3 units. The second must run 1/4,
    // the buyer must purchase 2..3, and every unused unit sells for 2.
    let mut p = Data::new_simple(
        [("T", 1.)].into_iter().collect(),
        [
            (1, ([("T", 1.), ("feed", -1.)].into_iter().collect(), 2.)),
            (9, ([("T", 1.), ("feed", -3.)].into_iter().collect(), 3.)),
        ]
        .into_iter()
        .collect(),
    )
    .with_solver(SOLVER)
    .with_strict_source(true)
    .with_strict_sink(true);
    p.sources.insert("feed", 4.);
    p.sinks.insert("feed", -2.);
    assert_eq!(p.clone().solve().get_cost(), Some(6.));
    let mut analysis = Model::new(p.clone()).unwrap();
    let buys = analysis.metric(|_, _| 0., |_, _| 1.).unwrap();
    let required = analysis
        .metric(|r, _| if *r == 9 { 1. } else { 0. }, |_, _| 0.)
        .unwrap();
    analysis.limit(&buys, true, 2., None).unwrap();
    analysis.limit(&buys, false, 3., None).unwrap();
    analysis.limit(&required, true, 0.25, None).unwrap();
    let x = analysis.solve(None).unwrap();
    assert_eq!((buys.value(&x), required.value(&x)), (2., 0.25));
    assert_eq!(x.cost, 9.25); // 2.25 + 4×2 − 2×0.5
    // Eliminating the sale and first route gives 4*T + 2*buys + 5*required.
    let closed = analysis.sensitivity().unwrap();
    assert_eq!(closed.dual_cost, x.cost);
    assert_eq!(closed.prices["feed"], 2.);
    assert_eq!(closed.targets, [4.]);
    assert_eq!(closed.limits, [-2., 0., -5.]);
    let row = SideRow {
        cost_weight: 0.,
        min: Some(2.),
        max: Some(3.),
        penalty: None,
        supplies: [("feed", 1.)].into_iter().collect(),
        activities: Default::default(),
    };
    let required = SideRow {
        cost_weight: 0.,
        min: Some(0.25),
        max: None,
        penalty: None,
        supplies: Default::default(),
        activities: Default::default(),
    };
    let late = p.flows.shift_remove(&9).unwrap();
    let mut m = Master::from_seed_with_side_rows(&p, &[row, required]).unwrap();
    assert!(matches!(
        m.solve_phase2().unwrap(),
        MasterSolveState::Infeasible
    ));
    m.add_flow_with_side_rows(9, late.coefficients, late.cost, &[0., 1.])
        .unwrap();
    let MasterSolveState::Optimal {
        cost,
        effective_duals,
        side_duals,
        ..
    } = m.solve_phase2().unwrap()
    else {
        panic!()
    };
    assert_eq!(cost, x.cost);
    assert_eq!(effective_duals["T"], closed.targets[0]);
    assert_eq!(effective_duals["feed"], closed.prices["feed"]);
    // The master exposes one signed marginal per ranged row. The study
    // records each canonical upper bound (−buys ≤ −2, buys ≤ 3) separately.
    assert_eq!(
        side_duals,
        [closed.limits[1] - closed.limits[0], -closed.limits[2]]
    );
}

#[cfg(feature = "highs")]
#[test]
fn both_signs_of_an_external_port_have_the_same_precedence_in_all_assemblies() {
    // Enumerate two process directions × loose/exact, indicator, strict,
    // explicit trade and membership in an independent equation. The cheap
    // line costs 1 and the alternative 7. At most one outside transaction is
    // needed when the port is closed. Thus 1, 3, 4 or 7 are the only optima.
    for mask in 0..32 {
        let positive = mask & 1 == 0;
        let exact = mask & 2 != 0;
        let indicator = mask & 4 != 0;
        let strict = mask & 8 != 0;
        let trade = mask & 16 != 0;
        let sign = if positive { 1. } else { -1. };
        for member in ["none", "zero", "balanced"] {
            let mut p = Data::new_simple(
                [("T", sign)].into_iter().collect(),
                [
                    (1, ([("T", sign)].into_iter().collect(), 7.)),
                    (8, ([("T", sign), ("side", sign)].into_iter().collect(), 1.)),
                ]
                .into_iter()
                .collect(),
            )
            .with_solver(SOLVER)
            .with_strict_source(true)
            .with_strict_sink(strict);
            if exact {
                p.exact_balance.insert("side");
            }
            if indicator {
                p.unconstrained.insert("side");
            }
            if trade {
                p.sources.insert("side", 2.);
                p.sinks.insert("side", 3.);
            }
            let must_balance = match member {
                "none" | "zero" => {
                    if member == "zero" {
                        p.target[0].coefficients.insert("side", 0.);
                    }
                    !indicator && (exact || strict || !positive)
                }
                _ => {
                    p.target.push(TargetSpec {
                        constant: 0.,
                        coefficients: [("side", -1.)].into_iter().collect(),
                    });
                    true
                }
            };
            let expected = if !must_balance {
                1.
            } else if !trade {
                7.
            } else if positive {
                4.
            } else {
                3.
            };
            assert_eq!(p.clone().solve().get_cost(), Some(expected));
            assert_eq!(
                Model::new(p.clone()).unwrap().solve(None).unwrap().cost,
                expected
            );
            let full = Master::from_seed(&p).unwrap();
            let late = p.flows.shift_remove(&8).unwrap();
            let mut delayed = Master::from_seed(&p).unwrap();
            delayed.add_flow(8, late.coefficients, late.cost).unwrap();
            for mut m in [full, delayed] {
                assert_eq!(optimum(&mut m), expected, "conditions {mask:b}, {member}");
            }
        }
    }
}
