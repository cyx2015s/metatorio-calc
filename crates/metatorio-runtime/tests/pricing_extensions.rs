//! Black-box host injection. No access to runtime group indices or solver internals.
#![cfg(feature = "highs")]

#[path = "../../../tests/support/order.rs"]
mod order;
#[path = "support/planner.rs"]
mod planner;
use metatorio_core::mechanic::MechanicKind;
use metatorio_factorio_engine::{PlanMethod, SolveStatus};
use metatorio_factorio_model::{
    Diagnostic, ExternalInputId, FactoryId, MechanicId, RuntimeError, TargetId,
};
use metatorio_factorio_project::{
    AppDocument, AppMessage, BudgetEdit, MechanicListAction, PlanningAction, ProjectDocument,
    RuntimeState, ScopeAction, SettingAction, SolveAction, TargetAction, settings,
};
use metatorio_solver::LpSolver;
use order::{F, P, U};
use planner::PlanMode;

use ecs_app::App;
use metatorio_core::{DualVar, LocalActivity, Location};
use metatorio_data::store::PrototypeStore;
use metatorio_factorio_candidates::equipment::*;
use metatorio_factorio_engine::analysis::{AnalysisQuery, AnalysisResult};
use metatorio_factorio_engine::column_gen::{Algorithm, Decision, Pricing, Round, Scan};
use metatorio_factorio_model::budget::{Budget, Indicator};
use metatorio_games::{Games, Preference, Provider};
use metatorio_runtime::solve::factory_candidates;
use metatorio_runtime::*;
use metatorio_solver::matrix::Phase;
use serde_json::json;
use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering},
};

#[path = "pricing_extensions/budget_proof.rs"]
mod budget_proof;
#[path = "pricing_extensions/machine_rank.rs"]
mod machine_rank;
#[path = "pricing_extensions/planning.rs"]
mod planning;

// A third party chooses compact machines first. The high-throughput
// line is preferred by the stock generator (4/2 > 1/1). Its area costs
// two units per machine, so 12/s costs 2 at full speed (4 * (1 + 2)).
struct Compact;
impl Generator for Compact {
    fn generate(&self, request: Request<'_>, choices: &mut [Machine<'_>]) {
        assert_eq!(request.operation.name, "press");
        assert!(choices.iter().all(|m| m.record().name != "unrelated"));
        choices.sort_by_key(|m| m.record().name != "compact");
    }
}

#[derive(Default)]
struct First {
    feasibility: AtomicUsize,
    cost: AtomicUsize,
}

// Try just one feasible improvement in declaration order. It need not be
// the best column, but an empty answer requires a complete scan.
impl Algorithm for First {
    fn price<'a>(&self, round: &'a Round<'_>) -> Result<Decision<'a>, String> {
        if round.family_count() == 0 {
            return Err("this equipment policy requires a machine family".into());
        }
        for i in 0..round.family_count() {
            let mut first = None;
            round.scan(i, Scan::Expanded, |offer| {
                first.get_or_insert(offer);
            })?;
            if let Some(offer) = first {
                let m = offer.mechanic();
                assert_eq!(
                    m.components().recipe.expect("unexpected non-recipe").id,
                    "press"
                );
                assert!(offer.reduced_cost() < 0.);
                match round.phase() {
                    Phase::Feasibility => &self.feasibility,
                    Phase::Cost => &self.cost,
                }
                .fetch_add(1, Ordering::SeqCst);
                return Ok(Decision::Admit(vec![offer]));
            }
        }
        Ok(Decision::NoImprovement)
    }
}

fn custom(pricer: Arc<dyn Algorithm>) -> Games {
    custom_with(Arc::new(Compact), pricer)
}

fn custom_with(candidates: Arc<dyn Generator>, pricer: Arc<dyn Algorithm>) -> Games {
    let mut app = App::new();
    // Providers can be installed before contracts. Neither standard
    // implementation is installed in this host.
    app.provide::<Provider>(
        Provider::new::<Candidates>("mini", "Mini", "Compact", candidates).preferred(),
    );
    app.provide::<Provider>(Provider::new::<Pricing>("other", "Other", "Test", pricer).preferred());
    factorio::install_game(&mut app);
    factorio::install_services(&mut app);
    // Keep the loaded process catalog while replacing just candidate
    // generation and pricing. Changing the catalog requires a fresh import.
    metatorio_factorio_catalog::processes::install_providers(&mut app);
    metatorio_factorio_engine::planning::install_providers(&mut app);
    app.try_finish(Games::assemble).unwrap()
}

fn fixture(games: Games, cap: bool, pinned: bool) -> Runtime {
    fixture_slots(games, cap, pinned, 2)
}

fn fixture_slots(games: Games, cap: bool, pinned: bool, slots: u16) -> Runtime {
    let boost = 2. / f64::from(slots);
    let craft = |speed, width| {
        json!({
            "crafting_speed":speed,"crafting_categories":["press"], "module_slots":slots,
            "allowed_effects":["speed"], "allowed_module_categories":["boost"],
            "energy_source":{"type":"void"}, "collision_box":[[0,0],[width,1]]
        })
    };
    let data = json!({
        "planet":{"nauvis":{}}, "quality":{"normal":{"level":0}},
        "item":{"plate":{"stack_size":20}},
        "module":{"speed":{"stack_size":50,"tier":1,"category":"boost","effect":{"speed":boost}}},
        "assembling-machine":{
            "compact":craft(1,1), "line":craft(4,2),
            "unrelated":{"crafting_speed":100,"crafting_categories":["other"]}
        },
        "recipe":{"press":{"enabled":true, "category":"press", "energy_required":1,
            "ingredients":[], "results":[{"type":"item","name":"plate","amount":1}]}}
    });
    let mut p = order::project(
        "press",
        [(
            [TargetId(4), TargetId(5)],
            DualVar::item("plate".into()),
            12.,
        )],
        [],
    );
    if cap {
        let budget = Budget {
            metric: Indicator::Machines,
            min: None,
            max: Some(4.),
            penalty: None,
        };
        let (local, universe) = crate::planner::paired(&mut p);
        local.budgets.push(budget.clone());
        universe.budgets.push(budget);
    }
    p.planning.alternative_count = Some(1);
    p.planning.enumerate_modules = vec!["speed".into()];
    if pinned {
        p.planning.machine_preferences.push("line".into());
    }
    let mut rt = order::install(&data, p);
    rt.install_games(games).unwrap();
    rt
}

fn verify(rt: &mut Runtime, machine: &str, expected: f64) {
    let rows = factory_candidates(&rt.factory_snapshot(P, F).unwrap()).unwrap();
    assert_eq!(
        rows.iter()
            .filter(|m| m.components().kind == MechanicKind::Recipe
                && m.components().machine.unwrap().id == machine)
            .count(),
        3
    );
    for target in [F, U] {
        let SolveStatus::Solved { cost, .. } = rt.auto_plan(P, target).unwrap().status else {
            panic!("{target:?}")
        };
        assert!(
            (cost - expected).abs() < 1e-8,
            "{target:?} {cost} expected {expected}"
        );
        let snap = rt.factory_snapshot(P, target).unwrap();
        for (candidates, query) in [
            (true, AnalysisQuery::RecipeLoss),
            (false, AnalysisQuery::RecipeQuotes),
        ] {
            let report = snap.analyze(candidates, &query, |_, _| {}).unwrap();
            let AnalysisResult::RecipeLoss(r) = report.result else {
                panic!()
            };
            assert!(!r.recipes.is_empty());
            assert!(r.recipes.iter().all(|row| row.machine.id == machine));
            assert!(
                (r.cost - expected).abs() < 1e-8,
                "{target:?}: {} expected {expected}",
                r.cost
            );
        }
    }
}

// With one speed module kind, declaration order is 0, 1, …, 128 copies.
// Every extra module raises throughput by 1/64, so First has one real
// improvement per page. The optimum meets 12/s on four full presses.
// With the machine cap even the 127-module column is still infeasible.
fn check_single_column_pages(scope: FactoryId, cap: bool) {
    let pricer = Arc::new(First::default());
    let mut rt = fixture_slots(custom(pricer.clone()), cap, false, 128);
    PlanMode::Physical.install(&mut rt);
    let (_, reference) = rt.factory_snapshot(P, scope).unwrap().plan(|_| {}).unwrap();
    assert_eq!(reference.plan.method, PlanMethod::Enumerated);
    assert_eq!(reference.plan.objective, 4.);
    assert_eq!(pricer.cost.load(Ordering::SeqCst), 0);
    assert_eq!(pricer.feasibility.load(Ordering::SeqCst), 0);

    PlanMode::Optimized.install(&mut rt);
    let result = rt.auto_plan(P, scope).unwrap().into_result();
    let SolveStatus::Solved { cost: replayed, .. } = result.status else {
        panic!("{scope:?} replay failed")
    };
    let report = result.report;
    let plan = report.plan.as_ref().unwrap();
    assert_eq!(plan.objective, reference.plan.objective);
    assert_eq!(replayed, reference.plan.objective);
    let PlanMethod::ColumnGeneration {
        pricing,
        added_columns,
        phase1_rounds,
        phase2_rounds,
    } = &plan.method
    else {
        panic!("a budget fallback is not a pricing certificate: {report:?}")
    };
    assert_eq!(pricing, "other");
    assert!(*added_columns >= 128);
    if cap {
        assert!(pricer.feasibility.load(Ordering::SeqCst) >= 128);
        assert!(*phase1_rounds >= 128);
    } else {
        assert!(pricer.cost.load(Ordering::SeqCst) >= 128);
        assert!(*phase2_rounds > 128);
    }
}

#[test]
fn single_column_pages_factory_cost() {
    check_single_column_pages(F, false);
}

#[test]
fn single_column_pages_factory_feasibility() {
    check_single_column_pages(F, true);
}

#[test]
fn single_column_pages_universe_cost() {
    check_single_column_pages(U, false);
}

#[test]
fn single_column_pages_universe_feasibility() {
    check_single_column_pages(U, true);
}

#[test]
fn cancelling_single_column_pages_cannot_publish_or_trigger_a_budget_fallback() {
    use metatorio_tasks::CancellationToken;

    #[derive(Default)]
    struct Cancel {
        first: First,
        token: CancellationToken,
    }
    impl Algorithm for Cancel {
        fn price<'a>(&self, round: &'a Round<'_>) -> Result<Decision<'a>, String> {
            let decision = self.first.price(round)?;
            if self.first.feasibility.load(Ordering::SeqCst) == 4 {
                self.token.cancel();
            }
            Ok(decision)
        }
    }
    for universe in [false, true] {
        let pricer = Arc::new(Cancel::default());
        let mut rt = fixture_slots(custom(pricer.clone()), true, false, 128);
        let version = rt.state().revision();
        let error = pricer.token.scope(|| {
            if universe {
                rt.auto_plan(P, U).unwrap_err()
            } else {
                rt.auto_plan(P, F).unwrap_err()
            }
        });
        assert!(matches!(error, RuntimeError::SolveCancelled));
        assert_eq!(pricer.first.feasibility.load(Ordering::SeqCst), 4);
        assert_eq!(rt.state().revision(), version);
    }
}

#[test]
fn registered_families_feed_both_scopes_quotes_and_both_phases() {
    let p = Arc::new(First::default());
    let games = custom(p.clone());
    let mut reference = fixture(games.clone(), true, false);
    PlanMode::Physical.install(&mut reference);
    verify(&mut reference, "compact", 4.);
    assert_eq!(
        p.feasibility.load(Ordering::SeqCst) + p.cost.load(Ordering::SeqCst),
        0
    );
    // The 4-machine cap needs a delayed speed load in Phase I.
    let mut optimized = fixture(games.clone(), true, false);
    PlanMode::Optimized.install(&mut optimized);
    verify(&mut optimized, "compact", 4.);
    assert!(p.feasibility.load(Ordering::SeqCst) >= 2);
    // Without a cap the empty seed is feasible. Only Phase II can improve it.
    let before = p.cost.load(Ordering::SeqCst);
    verify(&mut fixture(games.clone(), false, false), "compact", 4.);
    assert!(p.cost.load(Ordering::SeqCst) >= before + 2);
    verify(&mut fixture(games, true, true), "line", 2.);
    verify(&mut fixture(factorio::bundled(), false, false), "line", 2.);
}

#[test]
fn candidate_service_is_optional_and_captured_per_snapshot() {
    let mut rt = fixture(custom(Arc::new(First::default())), false, false);
    let frozen = [F, U].map(|scope| rt.factory_snapshot(P, scope).unwrap());
    let previous = rt.games().clone();
    let revision = rt.state().revision();
    rt.install_games(factorio::bundled()).unwrap();
    // Both old tasks still use the community machine. Reinstalling the
    // original providers cannot revive either proposal.
    let plans = frozen.each_ref().map(|snapshot| {
        let (rows, report) = snapshot.plan(|_| {}).unwrap();
        let [row] = rows.as_slice() else {
            panic!("{rows:?}")
        };
        assert_eq!(row.components().machine.unwrap().id, "compact");
        assert_eq!(report.plan.objective, 4.);
        rows
    });
    rt.install_games(previous).unwrap();
    for (snapshot, plan) in frozen.iter().zip(plans) {
        assert!(snapshot.publish(&mut rt, &plan).is_err());
    }
    assert_eq!(rt.state().revision(), revision);
    rt.install_games(factorio::bundled()).unwrap();
    verify(&mut rt, "line", 2.);
    let mut games = rt.games().clone();
    games
        .set_preference("factorio", "candidates", Preference::Disabled)
        .unwrap();
    rt.install_games(games).unwrap();
    let version = rt.state().revision();
    assert!(rt.auto_plan(P, F).is_err());
    assert!(rt.auto_plan(P, U).is_err());
    assert_eq!(rt.state().revision(), version);
    assert!(matches!(
        rt.solve(P, F).unwrap().status,
        SolveStatus::Solved { .. }
    ));
    assert!(matches!(
        rt.solve(P, U).unwrap().status,
        SolveStatus::Solved { .. }
    ));
    for target in [F, U] {
        let snap = rt.factory_snapshot(P, target).unwrap();
        assert!(
            snap.analyze(true, &AnalysisQuery::RecipeLoss, |_, _| {})
                .is_err()
        );
        assert!(
            snap.analyze(false, &AnalysisQuery::RecipeQuotes, |_, _| {})
                .is_err()
        );
        snap.analyze(false, &AnalysisQuery::RecipeLoss, |_, _| {})
            .unwrap();
    }
}

#[test]
fn purchasing_an_entire_order_needs_no_equipment_pricing_in_either_scope() {
    let data = json!({
        "planet":{"nauvis":{}}, "quality":{"normal":{"level":0}}
    });
    let flow = DualVar::custom("credit".into());
    let project = order::project(
        "trade",
        [([TargetId(4), TargetId(6)], flow.clone(), 3.)],
        [([ExternalInputId(5), ExternalInputId(7)], flow.clone(), 2.)],
    );
    let mut rt = order::install(&data, project);
    rt.install_games(custom(Arc::new(First::default())))
        .unwrap();
    for scope in [F, U] {
        let receipt = rt.auto_plan(P, scope).unwrap().into_result().report;
        let plan = receipt.plan.unwrap();
        assert!(
            matches!(&plan.method, PlanMethod::ColumnGeneration { pricing, .. } if pricing == "other"),
            "{plan:?}"
        );
        assert_eq!(plan.objective, 6.);
        assert_eq!(plan.candidates_used, 0);
        let [purchase] = receipt.supplies.as_slice() else {
            panic!("{:?}", receipt.supplies);
        };
        assert_eq!(purchase.resource.flow, flow);
        assert_eq!(purchase.resource.location, Some(Location::planet("nauvis")));
        assert_eq!(purchase.amount, 3.);
        assert_eq!(purchase.cost, 6.);
    }
}

#[test]
fn absence_allows_complete_planning_but_invalid_pricer_output_is_never_success() {
    struct Broken;
    impl Algorithm for Broken {
        fn price<'a>(&self, _: &'a Round<'_>) -> Result<Decision<'a>, String> {
            Ok(Decision::Admit(Vec::new()))
        }
    }
    let mut games = custom(Arc::new(Broken));
    let mut rt = fixture(games.clone(), true, false);
    let version = rt.state().revision();
    for reason in [
        rt.auto_plan(P, F).unwrap_err(),
        rt.auto_plan(P, U).unwrap_err(),
    ] {
        assert!(reason.to_string().contains("定价未完成"), "{reason:?}");
    }
    assert_eq!(rt.state().revision(), version);
    games
        .set_preference("factorio", "pricing", Preference::Disabled)
        .unwrap();
    rt.install_games(games).unwrap();
    for report in [
        rt.auto_plan(P, F).unwrap().into_result().report,
        rt.auto_plan(P, U).unwrap().into_result().report,
    ] {
        assert!(
            report
                .planning_notices
                .iter()
                .any(|msg| msg.contains("定价")),
            "{report:?}"
        );
    }
}

#[test]
fn incomplete_scans_do_not_certify_optimality_or_infeasibility() {
    #[derive(Clone, Copy)]
    enum FalseCertificate {
        Unscanned,
        IgnoreImprovement,
        GuessNoImprovements,
        Partial,
    }
    impl Algorithm for FalseCertificate {
        fn price<'a>(&self, round: &'a Round<'_>) -> Result<Decision<'a>, String> {
            for index in 0..round.family_count() {
                match self {
                    Self::Unscanned => {}
                    Self::IgnoreImprovement => round.scan(index, Scan::Expanded, |_| {})?,
                    Self::GuessNoImprovements => round.probe(index, |_| false, |_| {})?,
                    Self::Partial => {
                        round.probe(index, |p| p.effect.is_some_and(|e| e.speed < 2.), |_| {})?
                    }
                }
            }
            Ok(Decision::NoImprovement)
        }
    }
    for cap in [false, true] {
        use FalseCertificate::*;
        for strategy in [Unscanned, IgnoreImprovement, GuessNoImprovements, Partial] {
            let mut rt = fixture(custom(Arc::new(strategy)), cap, false);
            let revision = rt.state().revision();
            for reason in [
                rt.auto_plan(P, F).unwrap_err(),
                rt.auto_plan(P, U).unwrap_err(),
            ] {
                assert!(reason.to_string().contains("定价未完成"), "{reason:?}");
            }
            assert_eq!(rt.state().revision(), revision);
        }
    }
}

#[test]
fn third_party_can_propose_only_the_full_speed_load_from_an_independent_formula() {
    struct TwoSlotPress(AtomicUsize);
    impl Algorithm for TwoSlotPress {
        fn price<'a>(&self, round: &'a Round<'_>) -> Result<Decision<'a>, String> {
            let plate = round.price(&DualVar::item("plate".into())).output;
            let cost = round.cost_factor();
            let mut selected = Vec::new();
            for family in 0..round.family_count() {
                let mut predicted = None;
                round.probe(
                    family,
                    |proposal| {
                        assert_eq!(proposal.machine().map(|m| m.id.as_str()), Some("compact"));
                        let Some(adjustment) = proposal.effect else {
                            return false;
                        };
                        if adjustment.speed != 2. {
                            return false;
                        }
                        let rc = cost + proposal.budget_adjustment - 3. * plate;
                        predicted = Some(rc);
                        rc < 0.
                    },
                    |offer| selected.push(offer),
                )?;
                if let Some(offer) = selected.first() {
                    self.0.fetch_add(1, Ordering::Relaxed);
                    assert!((predicted.unwrap() - offer.reduced_cost()).abs() < 1e-9);
                    return Ok(Decision::Admit(selected));
                }
            }
            // A heuristic miss never proves optimality, including when this
            // particular provider no longer sees its two-slot loadout.
            for family in 0..round.family_count() {
                round.scan(family, Scan::Compiled, |offer| selected.push(offer))?;
            }
            Ok(if selected.is_empty() {
                Decision::NoImprovement
            } else {
                Decision::Admit(selected)
            })
        }
    }
    let provider = Arc::new(TwoSlotPress(AtomicUsize::new(0)));
    for cap in [false, true] {
        let before = provider.0.load(Ordering::Relaxed);
        verify(
            &mut fixture(custom(provider.clone()), cap, false),
            "compact",
            4.,
        );
        assert!(provider.0.load(Ordering::Relaxed) >= before + 2);
    }
}
