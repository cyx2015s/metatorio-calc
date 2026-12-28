//! External planners get no write handle. Choose physical configurations
//! in one batch, subject to the game's own eligibility and persisted limits.
use super::*;
use metatorio_core::LocatedMechanic;
use metatorio_runtime::solve::planning::{Candidates as Batch, Job, Planner, Planning, Verified};

struct NoModules;
fn empty_slots(row: &Mechanic) -> bool {
    matches!(row, Mechanic::Recipe(r) if r.module_config.modules.is_empty())
}

impl Planner for NoModules {
    fn plan<'a>(&self, mut job: Job<'a>) -> Result<Verified<'a>, RuntimeError> {
        // Independently compare unrestricted and restricted physical plans.
        // An operator wants empty sockets even if that costs more machines.
        let best = job.minimize()?;
        assert_eq!(best.cost(), 2.0);
        let plan = job.select(|available| {
            Ok(match available {
                Batch::Factory(rows) => rows
                    .iter()
                    .enumerate()
                    .filter_map(|(i, m)| empty_slots(m).then_some(i))
                    .collect(),
                Batch::Universe(rows) => rows
                    .iter()
                    .enumerate()
                    .filter_map(|(i, row)| {
                        let LocatedMechanic::Local(m) = &row.mechanic else {
                            return None;
                        };
                        empty_slots(&m.mechanic).then_some(i)
                    })
                    .collect(),
            })
        })?;
        assert_eq!(plan.cost(), 6.0);
        Ok(plan)
    }
}

fn planner(strategy: impl Planner + 'static) -> Games {
    let mut app = App::new().add(factorio::install);
    app.provide::<Provider>(Provider::new::<Planning>(
        "community",
        "Operator",
        "Independent planning policy",
        Arc::new(strategy),
    ));
    let mut games = app.try_finish(Games::assemble).unwrap();
    games
        .set_preference("factorio", "plan", Preference::Provider("community".into()))
        .unwrap();
    games
}

#[test]
fn custom_subset_runs_through_both_commits_and_keeps_its_scope_notice() {
    let mut rt = fixture(planner(NoModules), true, false);
    let snapshot = rt.solve_snapshot_inputs(P, F).unwrap();
    let (rows, report) = snapshot.plan(|_| {}).unwrap();
    assert_eq!(rows.len(), 1);
    assert!(empty_slots(&rows[0]));
    assert_eq!(report.plan.objective, 6.);
    assert!(
        report
            .planning_notices
            .iter()
            .any(|s| s.contains("最优性只针对所选集合"))
    );
    let result = rt.auto_plan(P, F).unwrap();
    assert!(matches!(result.status,SolveStatus::Solved {cost,..} if cost==6.));
    assert!(
        matches!(rt.auto_plan_universe(P,U).unwrap().status,UniverseSolveStatus::Solved{cost,..} if cost==6.)
    );
}

struct Indices(Vec<usize>);
impl Planner for Indices {
    fn plan<'a>(&self, mut job: Job<'a>) -> Result<Verified<'a>, RuntimeError> {
        job.select(|_| Ok(self.0.clone()))
    }
}

#[test]
fn invalid_duplicate_and_infeasible_subsets_are_rejected_before_mutation() {
    for indices in [vec![], vec![0, 0], vec![usize::MAX]] {
        let mut rt = fixture(planner(Indices(indices)), true, false);
        let revision = rt.state().revision;
        assert!(rt.auto_plan(P, F).is_err());
        assert!(rt.auto_plan_universe(P, U).is_err());
        assert_eq!(rt.state().revision, revision);
    }
}

#[test]
fn planning_is_optional_and_cannot_revive_a_prepared_result() {
    let original = factorio::bundled();
    let mut rt = fixture(original.clone(), true, false);
    let task = rt.analysis_task(P, F.into()).unwrap().resolve().unwrap();
    let prepared = task.prepare_auto_plan(|_| {}).unwrap();
    let version = rt.state().revision;
    let mut off = original.clone();
    off.set_preference("factorio", "plan", Preference::Disabled)
        .unwrap();
    rt.install_games(off);
    let error = rt.auto_plan(P, F).unwrap_err();
    assert!(error.to_string().contains("factorio/plan"));
    assert!(
        rt.dispatch(AppMessage::edit(
            P,
            F,
            ScopeAction::Solve(SolveAction::AutoPlan)
        ))
        .is_err()
    );
    assert!(
        !factory_candidates(&rt.solve_snapshot_inputs(P, F).unwrap())
            .unwrap()
            .is_empty()
    );
    assert!(rt.solve_factory(P, F).is_ok());
    rt.install_games(original);
    assert!(prepared.publish(&mut rt).is_err());
    assert_eq!(rt.state().revision, version);
}

#[test]
fn explicit_physical_provider_does_not_call_the_pricer() {
    let counter = Arc::new(First::default());
    let mut rt = fixture(custom(counter.clone()), true, false);
    PlanMode::Physical.install(&mut rt);
    let factory = rt.analysis_task(P, F.into()).unwrap();
    let universe = rt.analysis_task(P, U.into()).unwrap();
    let version = rt.state().revision;

    // Freeze before switching the live host. A worker may complete its
    // physical plan independently but cannot publish into the new host.
    PlanMode::Optimized.install(&mut rt);
    for task in [factory, universe] {
        let prepared =
            std::thread::spawn(move || task.resolve().unwrap().prepare_auto_plan(|_| {}).unwrap())
                .join()
                .unwrap();
        assert!(prepared.publish(&mut rt).is_err());
        assert_eq!(rt.state().revision, version);
    }
    PlanMode::Physical.install(&mut rt);
    verify(&mut rt, "compact", 4.);
    assert_eq!(counter.cost.load(Ordering::SeqCst), 0);
    assert_eq!(counter.feasibility.load(Ordering::SeqCst), 0);
}
