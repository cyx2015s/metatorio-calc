use super::*;
use metatorio_tasks::CancellationToken;

fn plant(capacity: f64) -> Program<&'static str, &'static str> {
    let mut b = ActivityTable::new();
    b.row("ore", Row::AtLeast(0.)).unwrap();
    b.row("goods", Row::Equal(3.)).unwrap();
    b.row("stress", Row::AtMost(capacity)).unwrap();
    b.activity("fast", 1., [("ore", -1.), ("goods", 2.), ("stress", 4.)])
        .unwrap();
    b.activity("slow", 2., [("goods", 1.), ("ore", -1.), ("stress", 1.)])
        .unwrap();
    b.activity("wrong", 1., [("ore", -1.), ("goods", 2.), ("stress", 5.)])
        .unwrap();
    b.activity("mine", 1., [("ore", 1.)]).unwrap();
    b.finish().unwrap()
}

#[test]
fn plans_belong_to_one_frozen_program_even_after_it_moves() {
    let original = plant(4.);
    let plan = original.solve(LpSolver::default()).unwrap();
    let moved = Box::new(original);
    assert!(moved.owns_plan(&plan));
    assert!(!plant(4.).owns_plan(&plan));
    assert_eq!(plan.solver, LpSolver::default());
    assert!(!plan.column_generation);
    #[cfg(feature = "highs")]
    {
        let generated = moved.solve_generated().unwrap();
        assert!(moved.owns_plan(&generated));
        assert_eq!(generated.solver, LpSolver::Highs);
        assert!(generated.column_generation);
    }
    drop(moved);
    assert!(!plant(5.).owns_plan(&plan));
    let values = plan.into_values();
    near(values.totals["goods"], 3.);
}

#[test]
fn check_declarations_and_aggregate_without_a_cutoff() {
    let mut b = ActivityTable::<_, u8>::new();
    assert!(b.row("unknown", Row::Equal(f64::NAN)).is_err());
    b.row("a", Row::Equal(1.)).unwrap();
    assert!(b.row("a", Row::Equal(2.)).is_err());
    b.row("b", Row::AtMost(1.)).unwrap();
    b.row("c", Row::AtLeast(-1.)).unwrap();
    assert!(b.activity(1, f64::INFINITY, []).is_err());
    assert!(b.activity(1, 1., [("a", 2.), ("unknown", 0.)]).is_err());
    assert!(
        b.activity(1, 1., [("a", f64::MAX), ("a", f64::MAX)])
            .is_err()
    );
    b.activity(
        1,
        2.,
        [("a", -1.), ("b", 1.), ("a", 2.), ("c", 1e-14), ("b", -1.)],
    )
    .unwrap();
    assert!(b.activity(1, 9., [("a", 12.)]).is_err());
    let p = b.finish().unwrap();
    assert_eq!(p.rows()["a"], Row::Equal(1.));
    let a = p.activities().next().unwrap();
    assert_eq!(a.cost, 2.);
    assert_eq!(a.terms().collect::<Vec<_>>(), [(&"a", 1.), (&"c", 1e-14)]);
    assert_eq!(p.activities().len(), 1);
    assert!(ActivityTable::<u8, u8>::new().finish().is_err());
}

#[test]
fn upper_bound_prices_and_phase_one_are_not_optional() {
    let p = plant(4.);
    let mut prices = Sparse::from_iter([("stress", -2.), ("ore", 1.), ("goods", 5.)]);
    assert_eq!(p.quote(&prices, Phase::Cost).unwrap(), [0., 0., 2., 0.]);
    assert_eq!(
        p.quote(&prices, Phase::Feasibility).unwrap(),
        [-1., -2., 1., -1.]
    );
    prices.shift_remove("stress");
    assert!(p.quote(&prices, Phase::Cost).is_err());
    prices.insert("other", 0.);
    assert!(p.quote(&prices, Phase::Cost).is_err());
    prices.shift_remove("other");
    prices.insert("stress", f64::NAN);
    assert!(p.quote(&prices, Phase::Cost).is_err());
}

fn near(a: f64, b: f64) {
    assert!((a - b).abs() < 1e-6, "{a} != {b}");
}

#[test]
fn duplicate_contributions_keep_a_small_net_consumption() {
    let mut b = ActivityTable::new();
    b.row("out", Row::Equal(1.)).unwrap();
    b.row("fuel", Row::Equal(0.)).unwrap();
    b.activity(
        0,
        1.,
        [("out", 1.), ("fuel", 1e16), ("fuel", -1.), ("fuel", -1e16)],
    )
    .unwrap();
    let p = b.finish().unwrap();
    assert_eq!(
        p.activities().next().unwrap().terms().last(),
        Some((&"fuel", -1.))
    );
    for backend in LpSolver::ALL.into_iter().filter(|s| s.is_available()) {
        assert_eq!(p.solve(backend).unwrap_err(), Error::Infeasible);
    }
}

#[test]
fn a_small_unit_price_can_choose_the_winner_or_prove_unboundedness() {
    for costs in [[1e-9, 2e-9], [2e-9, 1e-9]] {
        let mut b = ActivityTable::new();
        b.row(0, Row::Equal(1e9)).unwrap();
        for (i, cost) in costs.into_iter().enumerate() {
            b.activity(i, cost, [(0, 1.)]).unwrap();
        }
        let p = b.finish().unwrap();
        for backend in LpSolver::ALL.into_iter().filter(|s| s.is_available()) {
            near(p.solve(backend).unwrap().cost, 1.);
        }
        #[cfg(feature = "highs")]
        for batch_size in [1, 256] {
            near(
                p.solve_generated_with(GenerationLimits {
                    max_passes: 10,
                    batch_size,
                })
                .unwrap()
                .cost,
                1.,
            );
        }
    }
    let mut b = ActivityTable::new();
    b.row(0, Row::AtLeast(0.)).unwrap();
    b.activity(0, -1e-12, [(0, 1.)]).unwrap();
    let p = b.finish().unwrap();
    for backend in LpSolver::ALL.into_iter().filter(|s| s.is_available()) {
        assert_eq!(p.solve(backend).unwrap_err(), Error::Unbounded);
    }
    #[cfg(feature = "highs")]
    assert_eq!(p.solve_generated().unwrap_err(), Error::Unbounded);
}

#[cfg(feature = "highs")]
#[test]
fn small_terms_next_to_large_cancelling_flows_are_not_free() {
    for provide in [true, false] {
        let mut b = ActivityTable::new();
        for (i, rhs) in [1., 1., 1e12, 0.].into_iter().enumerate() {
            b.row(i, Row::Equal(rhs)).unwrap();
        }
        b.activity(0, 0., [(0, 1.), (3, 1e8)]).unwrap();
        b.activity(1, 0., [(1, 1.), (3, -1e8)]).unwrap();
        b.activity(2, 0., [(2, 1.), (3, -1e-14)]).unwrap();
        if provide {
            b.activity(3, 100., [(3, 1.)]).unwrap();
        }
        let p = b.finish().unwrap();
        for result in [
            p.solve(LpSolver::Highs),
            p.solve_generated(),
            p.solve_generated_with(GenerationLimits {
                batch_size: 1,
                max_passes: 10,
            }),
        ] {
            if provide {
                let plan = result.unwrap();
                near(plan.cost, 1.);
                near(plan.amounts[&3], 0.01);
            } else {
                assert_eq!(result.unwrap_err(), Error::Infeasible);
            }
        }
    }
}

#[test]
fn large_quantities_and_near_zero_profit_are_not_optimality_certificates() {
    let mut b = ActivityTable::new();
    b.row(0, Row::Equal(1e13)).unwrap();
    b.activity(0, 1., [(0, 1.)]).unwrap();
    b.activity(1, 2., [(0, 1.)]).unwrap();
    let p = b.finish().unwrap();
    for solver in LpSolver::ALL.into_iter().filter(|s| s.is_available()) {
        near(p.solve(solver).unwrap().cost / 1e13, 1.);
    }
    let mut b = ActivityTable::new();
    b.row(0, Row::Equal(0.)).unwrap();
    b.activity(0, 1., [(0, 1.)]).unwrap();
    b.activity(1, -1.00000001, [(0, -1.)]).unwrap();
    let p = b.finish().unwrap();
    for solver in LpSolver::ALL.into_iter().filter(|s| s.is_available()) {
        assert_eq!(p.solve(solver).unwrap_err(), Error::Unbounded, "{solver}");
    }
    #[cfg(feature = "highs")]
    assert_eq!(p.solve_generated().unwrap_err(), Error::Unbounded);
}

fn check_plan(plan: &Plan<&str, &str>) {
    near(plan.cost, 7.);
    near(plan.amounts["fast"], 0.5);
    near(plan.amounts["slow"], 2.);
    near(plan.amounts["mine"], 2.5);
    near(plan.totals["goods"], 3.);
    near(plan.totals["ore"], 0.);
    near(plan.totals["stress"], 4.);
    near(plan.max_violation, 0.);
    assert!(plan.amounts.values().all(|x| *x > 0.));
}

#[test]
fn full_lp_preserves_caps_on_all_enabled_backends() {
    for solver in LpSolver::ALL {
        let result = plant(4.).solve(solver);
        if !solver.is_available() {
            assert!(result.unwrap_err().to_string().contains("unavailable"));
            continue;
        }
        check_plan(&result.unwrap());
        near(plant(7.).solve(solver).unwrap().cost, 3.);
        assert_eq!(plant(2.).solve(solver).unwrap_err(), Error::Infeasible);
    }
}

#[test]
fn cancellation_is_not_infeasibility() {
    let token = CancellationToken::default();
    let p = plant(4.);
    token.cancel();
    token.scope(|| {
        let mut b = ActivityTable::new();
        b.row(1, Row::Equal(1.)).unwrap();
        b.activity(1, 1., [(1, 1.)]).unwrap();
        assert!(b.finish().unwrap_err().contains("cancelled"));
        let prices = Sparse::from_iter([("ore", 0.), ("goods", 0.), ("stress", 0.)]);
        assert!(
            p.quote(&prices, Phase::Cost)
                .unwrap_err()
                .to_string()
                .contains("cancelled")
        );
        assert!(
            p.solve(LpSolver::default())
                .unwrap_err()
                .to_string()
                .contains("cancelled")
        );
        #[cfg(feature = "highs")]
        assert!(
            p.solve_generated()
                .unwrap_err()
                .to_string()
                .contains("cancelled")
        );
    });
}

#[test]
fn a_large_circulating_flow_does_not_buy_a_large_residual() {
    // Inject a counterfeit primal directly, independently of any backend.
    // A relative tolerance on gross volume used to allow a flow of 20 here.
    let mut b = ActivityTable::new();
    b.row(0, Row::Equal(0.)).unwrap();
    b.activity(0, 0., [(0, 1e8)]).unwrap();
    b.activity(1, 0., [(0, -1e8)]).unwrap();
    b.activity(2, 0., [(0, -0.01)]).unwrap();
    let p = b.finish().unwrap();
    let solver = LpSolver::default();
    assert!(
        p.decode(0., [(0, 1.), (1, 1.), (2, 1.)], 3, 0, solver, false)
            .is_err()
    );
    assert!(
        p.decode(0., [(0, 1.), (1, 1.)], 3, 0, solver, false)
            .is_ok()
    );
}

#[test]
fn an_unbounded_ray_is_not_an_equipment_plan() {
    let mut builder = ActivityTable::new();
    builder.row("product", Row::AtLeast(0.)).unwrap();
    builder
        .activity("profitable", -1., [("product", 1.)])
        .unwrap();
    let program = builder.finish().unwrap();
    for solver in LpSolver::ALL.into_iter().filter(|s| s.is_available()) {
        let result = program.solve(solver);
        assert!(
            matches!(result, Err(Error::Unbounded)),
            "{solver}: {result:?}"
        );
    }
    #[cfg(feature = "highs")]
    assert_eq!(program.solve_generated().unwrap_err(), Error::Unbounded);
}

#[cfg(feature = "highs")]
#[test]
fn generated_columns_obey_capacity_and_distinguish_incomplete_search() {
    let p = plant(4.);
    let limits = GenerationLimits {
        max_passes: 20,
        batch_size: 1,
    };
    let plan = p.solve_generated_with(limits).unwrap();
    check_plan(&plan);
    assert_eq!(plant(2.).solve_generated().unwrap_err(), Error::Infeasible);
    let err = p
        .solve_generated_with(GenerationLimits {
            max_passes: 1,
            ..limits
        })
        .unwrap_err();
    assert_eq!(err, Error::IncompletePricing { passes: 1 });

    // Mine sets ore = 1. The two active plants give 2g + 4s = 2
    // and g + s = 3. These prices certify the minimum independently
    // of the backend and leave the high-stress alternative 2 too dear.
    let prices: Sparse<_> = [("ore", 1.), ("goods", 5.), ("stress", -2.)]
        .into_iter()
        .collect();
    near(plan.cost, 3. * prices["goods"] + 4. * prices["stress"]);
    let quotes = p.quote(&prices, Phase::Cost).unwrap();
    for (activity, rc) in p.activities().zip(quotes) {
        near(rc, if *activity.key == "wrong" { 2. } else { 0. });
    }
}

#[cfg(feature = "highs")]
#[test]
fn delayed_and_direct_inequality_models_agree_on_signed_rows() {
    // Independent oracle: direct LP expressions, no target/slack transform,
    // with opposing signs, oversupply, infeasible and degenerate cases.
    use metatorio_solver::lp_model::{Expression, ProblemVariables, variable};
    let mut state = 57_u32;
    let mut sample = |n| {
        state = state.wrapping_mul(1664525).wrapping_add(1013904223);
        ((state >> 8) % n) as f64
    };
    for case in 0..96 {
        let target = sample(9) + 1.;
        let capacity = sample(14) - 3.;
        let minimum = sample(8) - 2.;
        let mut b = ActivityTable::new();
        b.row(0, Row::Equal(target)).unwrap();
        b.row(1, Row::AtMost(capacity)).unwrap();
        b.row(2, Row::AtLeast(minimum)).unwrap();
        let mut vars = ProblemVariables::new();
        let mut objective = Expression::default();
        let mut delivery = Expression::default();
        let mut usage = Expression::default();
        let mut return_flow = Expression::default();
        for i in 0..8 {
            let c = sample(10) - 2.;
            let rate = sample(4) + 1.;
            let used = sample(7) - 1.;
            let returned = sample(6) - 2.;
            b.activity(i, c, [(0, rate), (1, used), (2, returned)])
                .unwrap();
            let x = vars.add(variable().min(0.));
            objective += c * x;
            delivery += rate * x;
            usage += used * x;
            return_flow += returned * x;
        }
        let reference = metatorio_solver::solve_lp_with_solver(
            objective,
            vec![
                delivery.eq(target),
                usage.leq(capacity),
                return_flow.geq(minimum),
            ],
            vars,
            LpSolver::Highs,
        );
        let p = b.finish().unwrap();
        let delayed = p.solve_generated_with(GenerationLimits {
            max_passes: 16,
            batch_size: 1 + case % 3,
        });
        for result in [p.solve(LpSolver::Highs), delayed] {
            match (&reference, &result) {
                (Ok(oracle), Ok(plan)) => near(oracle.cost, plan.cost),
                (Err(Error::Infeasible), Err(Error::Infeasible)) => {}
                _ => panic!(
                    "case {case}: reference={:?}, result={result:?}",
                    reference.as_ref().map(|lp| lp.cost)
                ),
            }
        }
    }
}

#[test]
fn rekey_shares_the_matrix_but_never_plan_identity_or_colliding_labels() {
    let p = plant(4.);
    let identity = |k: &&'static str| *k;
    let alias = |_: &&'static str| "ambiguous";
    assert!(p.rekey(alias, identity).is_err());
    assert!(p.rekey(identity, alias).is_err());
    let q = p.rekey(identity, identity).unwrap();
    assert!(Arc::ptr_eq(&p.columns, &q.columns));
    let plan = q.solve(LpSolver::default()).unwrap();
    assert!(q.owns_plan(&plan));
    assert!(!p.owns_plan(&plan));
    let renamed = p
        .rekey(|k| format!("port/{k}"), |k| format!("unit/{k}"))
        .unwrap();
    drop(p);
    drop(q);
    assert_eq!(renamed.activity_index("unit/wrong"), Some(2));
    assert_eq!(renamed.activity_index("absent"), None);
    let renamed_plan = renamed.solve(LpSolver::default()).unwrap();
    assert_eq!(renamed_plan.cost, plan.cost);
    for (k, v) in &plan.totals {
        assert_eq!(renamed_plan.totals[&format!("port/{k}")], *v);
    }
}

#[test]
#[cfg(feature = "highs")]
fn a_tiny_cheap_direction_survives_full_and_delayed_submission() {
    for a in [1e-10, 1e-9, 1e-13] {
        let mut b = ActivityTable::new();
        b.row(0, Row::AtLeast(1.)).unwrap();
        b.row(1, Row::AtMost(1. / a)).unwrap();
        b.activity(0, 0.01 * a, [(0, a), (1, 1.)]).unwrap();
        b.activity(1, 1., [(0, 1.)]).unwrap();
        let program = b.finish().unwrap();
        for p in [
            program.solve(LpSolver::Highs).unwrap(),
            program.solve_generated().unwrap(),
        ] {
            near(p.cost, 0.01);
            near(p.amounts[&0], 1. / a);
        }
    }
}
