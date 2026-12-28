//! A cost ceiling can be checked against the complete minimum, including
//! the price of a soft limit. Rejecting a seed before pricing is unsound.
use super::*;
use metatorio_runtime::column_gen::{
    solve_autoplan_column_gen, solve_universe_autoplan_column_gen,
};
use metatorio_runtime::solve::{FailureReason, PlanMethod};

pub(super) fn install(rt: &mut Runtime, budgets: Vec<Budget>) {
    for target in [F.into(), U.into()] {
        rt.dispatch(AppMessage::Edit {
            project: P,
            target,
            action: ScopeAction::SetBudgets(BudgetEdit {
                expected: None,
                budgets: budgets.clone(),
            }),
        })
        .unwrap();
    }
}

fn upper(metric: Indicator, max: f64) -> Budget {
    Budget {
        metric,
        min: None,
        max: Some(max),
        penalty: None,
    }
}

fn soft_cap() -> Budget {
    Budget {
        penalty: Some(2.),
        ..upper(Indicator::Machines, 3.)
    }
}

#[test]
fn a_tight_cost_ceiling_includes_later_soft_limits_and_survives_publication() {
    // The empty press costs 12 + 9*2, the best one 4 + 1*2.
    // Put Cost first to catch a row built before the soft variables.
    let mut rt = fixture(custom(Arc::new(First::default())), false, false);
    install(&mut rt, vec![upper(Indicator::Cost, 6.), soft_cap()]);
    for (cost, stats) in [
        solve_autoplan_column_gen(&rt.solve_snapshot_inputs(P, F).unwrap(), |_, _| {})
            .map(|(_, cost, stats)| (cost, stats))
            .unwrap(),
        solve_universe_autoplan_column_gen(&rt.universe_snapshot_inputs(P, U).unwrap(), |_, _| {})
            .map(|(_, cost, stats)| (cost, stats))
            .unwrap(),
    ] {
        assert!(stats.added_columns > 0);
        assert_eq!(cost, 6.);
    }
    for mode in [PlanMode::Physical, PlanMode::Optimized] {
        mode.install(&mut rt);
        let factory = rt.auto_plan(P, F).unwrap();
        let universe = rt.auto_plan_universe(P, U).unwrap();
        assert!(matches!(factory.status, SolveStatus::Solved { cost, .. } if cost == 6.));
        assert!(matches!(universe.status, UniverseSolveStatus::Solved { cost, .. } if cost == 6.));
        for report in [factory.report, universe.report] {
            let plan = report.plan.as_ref().unwrap();
            assert_eq!(plan.objective, 6.);
            match mode {
                PlanMode::Physical => assert_eq!(plan.method, PlanMethod::Enumerated),
                PlanMode::Optimized => assert!(
                    matches!(&plan.method, PlanMethod::ColumnGeneration { pricing, added_columns, .. }
                        if pricing == "other" && *added_columns > 0),
                    "{report:?}"
                ),
            }
            let [cost, machines] = report.budgets.as_slice() else {
                panic!("{report:?}")
            };
            assert!(cost.tight && cost.value == 6. && cost.excess == 0. && cost.charge == 0.);
            assert_eq!(
                (machines.value, machines.excess, machines.charge),
                (4., 1., 2.)
            );
        }
    }
}

#[derive(Default)]
struct CountedCompact(AtomicUsize);

impl Generator for CountedCompact {
    fn generate(&self, request: Request<'_>, choices: &mut [Machine<'_>]) {
        self.0.fetch_add(1, Ordering::SeqCst);
        Compact.generate(request, choices);
    }
}

fn infeasible_without_reenumerating(budgets: Vec<Budget>) {
    for universe in [false, true] {
        let generator = Arc::new(CountedCompact::default());
        let pricer = Arc::new(First::default());
        let mut rt = fixture(custom_with(generator.clone(), pricer.clone()), false, false);
        install(&mut rt, budgets.clone());
        let attempt = |rt: &mut Runtime| {
            let revision = rt.state().revision();
            let error = if universe {
                rt.auto_plan_universe(P, U).unwrap_err()
            } else {
                rt.auto_plan(P, F).unwrap_err()
            };
            let failure = Diagnostic::from(error);
            assert_eq!(
                failure.reason,
                Some(FailureReason::Infeasible),
                "{failure:?}"
            );
            let plate = DualVar::Item("plate".into());
            assert!(!failure.no_provider.contains(&plate));
            assert!(
                !failure
                    .located_no_provider
                    .contains(&LocatedDualVar::new(Location::planet("nauvis"), plate))
            );
            assert_eq!(rt.state().revision(), revision);
            generator.0.swap(0, Ordering::SeqCst)
        };
        PlanMode::Physical.install(&mut rt);
        assert!(attempt(&mut rt) > 0);
        PlanMode::Optimized.install(&mut rt);
        // Count one direct CG search as the baseline. This deliberately
        // makes no assumption about the number of sites or closure passes.
        if universe {
            solve_universe_autoplan_column_gen(
                &rt.universe_snapshot_inputs(P, U).unwrap(),
                |_, _| {},
            )
            .unwrap_err();
        } else {
            solve_autoplan_column_gen(&rt.solve_snapshot_inputs(P, F).unwrap(), |_, _| {})
                .unwrap_err();
        }
        let direct = generator.0.swap(0, Ordering::SeqCst);
        let improvements =
            || pricer.feasibility.load(Ordering::SeqCst) + pricer.cost.load(Ordering::SeqCst);
        let before = improvements();
        assert!(direct > 0 && before > 0);
        let automatic = attempt(&mut rt);
        assert!(improvements() > before);
        assert_eq!(
            automatic, direct,
            "second catalog pass, universe={universe}"
        );
    }
}

#[test]
fn a_cost_ceiling_below_the_minimum_paid_cost_is_infeasible() {
    // Cost alone must not disappear when there are no independent side rows.
    infeasible_without_reenumerating(vec![upper(Indicator::Cost, 3.)]);
    // 4 in machine charges alone fits. Total cost 6 violates the first cap.
    infeasible_without_reenumerating(vec![
        upper(Indicator::Cost, 5.),
        soft_cap(),
        upper(Indicator::Cost, 7.),
    ]);
}

#[test]
fn a_priced_phase_one_infeasibility_with_a_budget_is_final() {
    // Even the last two-slot configuration makes at most 3/s per machine.
    infeasible_without_reenumerating(vec![upper(Indicator::Machines, 3.)]);
}
