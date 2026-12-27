use crate::{
    Host,
    app::{self, AppState},
    solve_jobs::SolveJobs,
};
use metatorio_runtime::{
    FactoryId, ProjectId, Runtime, UniverseId, document::AppDocument, solve::UniverseCalculation,
};
use serde_json::{Value, json};
use std::{
    path::PathBuf,
    sync::{
        Arc, Mutex,
        atomic::{AtomicUsize, Ordering},
    },
};

#[derive(Default)]
struct TestHost {
    state: AppState,
    events: Mutex<Vec<(String, Value, bool)>>,
}
impl Host for TestHost {
    fn state(&self) -> &AppState {
        &self.state
    }
    fn app_data_dir(&self) -> PathBuf {
        std::env::temp_dir()
    }
    fn emit(&self, event: &str, payload: Value) {
        let unlocked = self.state.runtime.try_lock().is_ok();
        self.events
            .lock()
            .unwrap()
            .push((event.into(), payload, unlocked));
    }
}
fn scenario() -> AppDocument {
    serde_json::from_value(json!({"projects":[{"id":1,"settings":{"all_accessible":true},"factories":[{"id":2}],"universes":[{"id":3,"targets":[{"id":10,"flow":{"location":{"kind":"planet","name":"nauvis"},"flow":{"Item":{"id":"plate","quality":"normal"}}},"amount":1}],"external_inputs":[{"id":11,"flow":{"location":{"kind":"planet","name":"nauvis"},"flow":{"Item":{"id":"ore","quality":"normal"}}},"penalty":0},{"id":12,"flow":{"location":{"kind":"planet","name":"nauvis"},"flow":"Electricity"},"penalty":0}]}]}]})).unwrap()
}
fn host(doc: AppDocument) -> Arc<TestHost> {
    let host = Arc::new(TestHost::default());
    let mut runtime = Runtime::from_document(doc).unwrap();
    runtime.install_context("test".into(),metatorio_data::store::PrototypeStore::load(&json!({
 "item":{"ore":{"stack_size":100},"plate":{"stack_size":100}},"module":{"speed":{"stack_size":50,"category":"speed","tier":1,"effect":{"speed":0.2}}},
 "planet":{"nauvis":{}},"quality":{"normal":{"level":0,"next":"rare"},"rare":{"level":2}},
 "recipe":{"smelt":{"category":"crafting","energy_required":1,"ingredients":[{"type":"item","name":"ore","amount":1}],"results":[{"type":"item","name":"plate","amount":1}]},"advanced":{"category":"advanced","energy_required":1,"ingredients":[{"type":"item","name":"ore","amount":1}],"results":[{"type":"item","name":"plate","amount":1}]}},
 "assembling-machine":{"big":{"crafting_categories":["crafting"],"crafting_speed":1,"module_slots":2,"energy_usage":"100W","energy_source":{"type":"electric"},"collision_box":[[0,0],[1,1]]},"small":{"crafting_categories":["crafting"],"crafting_speed":1,"module_slots":0,"energy_usage":"100W","energy_source":{"type":"electric"},"collision_box":[[0,0],[1,1]]},"advanced":{"crafting_categories":["advanced"],"crafting_speed":2,"module_slots":1,"energy_usage":"100W","energy_source":{"type":"electric"},"collision_box":[[0,0],[1,1]]}}
 })).unwrap());
    runtime.set_active_context(Some("test".into()));
    *host.state.runtime.lock().unwrap() = runtime;
    host
}
fn add_configured(doc: &mut AppDocument) {
    let entry=serde_json::from_value(json!({"id":20,"enabled":true,"mechanic":{"type":"local","location":{"kind":"planet","name":"nauvis"},"mechanic":{"type":"recipe","recipe":{"id":"smelt","quality":"normal"},"machine":{"id":"big","quality":"normal"},"module_config":{"modules":[{"id":"speed","quality":"normal"},{"id":"speed","quality":"normal"}]}}}})).unwrap();
    doc.projects[0].universes[0].mechanics.push(entry);
}
#[cfg(feature = "highs")]
mod plan_persist;

#[cfg(feature = "highs")]
#[tokio::test]
async fn universe_planning_runs_unlocked_persists_and_emits_scoped_progress() {
    let concrete = host(scenario());
    let app: Arc<dyn Host> = concrete.clone();
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("parity.metatorio");
    app::prepare_test_destination(&app, ProjectId(1), &path).await;
    let result = app::dispatch_edit(
        &app,
        None,
        metatorio_runtime::AppMessage::edit(
            ProjectId(1),
            UniverseId(3),
            metatorio_runtime::ScopeAction::Solve(metatorio_runtime::SolveAction::AutoPlan),
        ),
    )
    .await
    .unwrap()
    .universe_solve
    .unwrap();
    assert!(matches!(
        result.status,
        metatorio_runtime::universe::UniverseSolveStatus::Solved { .. }
    ));
    assert_eq!(result.report.solver, metatorio_solver::LpSolver::Highs);
    assert!(result.report.candidates_total > 0);
    let disk: AppDocument = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
    assert!(disk.projects[0].universes[0].strict_source);
    assert!(!disk.projects[0].universes[0].mechanics.is_empty());
    let events = concrete.events.lock().unwrap();
    assert!(
        events
            .iter()
            .any(|(name, p, unlocked)| name == "auto-plan-progress"
                && p["stage"] == "enumerating"
                && *unlocked
                && p["target"] == json!({"universe":3}))
    );
    assert!(
        events
            .iter()
            .any(|(name, p, unlocked)| name == "auto-plan-progress"
                && p["stage"] == "solving"
                && p["variables"].as_u64().unwrap_or(0) > 0
                && *unlocked)
    );
    assert!(
        events
            .iter()
            .any(|(name, p, _)| name == "auto-plan-progress" && p["running"] == false)
    );
    drop(events);
    assert!(
        concrete
            .state
            .runtime
            .lock()
            .unwrap()
            .state()
            .history_status()
            .can_undo
    );
}
#[tokio::test]
async fn universe_dispatch_repairs_compatibility_and_clamps_before_recompute() {
    for (action, expected_machine, slots) in [
        (
            json!({"set-machine":{"id":"small","quality":"normal"}}),
            "small",
            0,
        ),
        (
            json!({"set-recipe":{"id":"advanced","quality":"normal"}}),
            "advanced",
            1,
        ),
    ] {
        let mut doc = scenario();
        add_configured(&mut doc);
        let concrete = host(doc);
        let app: Arc<dyn Host> = concrete.clone();
        let message = serde_json::from_value(json!({
            "scope":"edit", "action":{
                "project":1, "target":{"universe":3},
                "action":{"mechanic":{"mechanic":20,"action":action}}
            }
        }))
        .unwrap();
        let response = app::dispatch(&app, message).await.unwrap();
        assert!(matches!(
            response.universe_solve.unwrap().status,
            metatorio_runtime::universe::UniverseSolveStatus::Solved { .. }
        ));
        let runtime = concrete.state.runtime.lock().unwrap();
        let factory = runtime
            .state()
            .read_scope(
                ProjectId(1),
                metatorio_runtime::analysis::AnalysisScope::Universe(UniverseId(3)),
            )
            .unwrap();
        let metatorio_runtime::state::read::ReadContent::Local(recipe) = factory.row(0).content
        else {
            panic!("expected a local mechanic")
        };
        assert_eq!(
            recipe.kind,
            metatorio_runtime::document::MechanicKind::Recipe
        );
        assert_eq!(recipe.machine.unwrap().id, expected_machine);
        assert_eq!(recipe.modules.unwrap().modules.len(), slots);
    }
}
#[tokio::test]
async fn universe_jobs_reuse_and_retry_latest_snapshot_without_holding_runtime_lock() {
    use metatorio_runtime::{
        AppMessage, TableAction, TargetAction, TargetId, UniverseAction, analysis::AnalysisScope,
    };

    let project = ProjectId(1);
    let universe = UniverseId(3);
    let key = (project, universe);
    // Keep coverage of revision-based jobs and also drive the scheduling
    // path used by a live universe solve.
    for numerical in [false, true] {
        // Price one unit of ore explicitly so the numeric answer
        // proves which frozen RHS the worker read. No access to a DTO.
        let mut doc = scenario();
        let table = &mut doc.projects[0].universes[0];
        table.strict_source = true;
        table.external_inputs[0].penalty = 1.;
        table.targets[0].flow = table.external_inputs[0].flow.clone();
        let concrete = host(doc);
        let jobs = SolveJobs::<f64, String, UniverseCalculation, UniverseId>::default();
        let calls = Arc::new(AtomicUsize::new(0));
        for _ in 0..2 {
            let take = || {
                concrete
                    .state
                    .runtime
                    .lock()
                    .unwrap()
                    .universe_calculation(project, universe)
                    .map_err(|e| e.to_string())
            };
            let compute = concrete.clone();
            let calls = calls.clone();
            let calculate = move |snapshot: &UniverseCalculation| {
                let count = calls.fetch_add(1, Ordering::SeqCst);
                let mut runtime = compute
                    .state
                    .runtime
                    .try_lock()
                    .expect("compute must not hold runtime");
                if count == 0 {
                    runtime
                        .dispatch(AppMessage::Universe {
                            project,
                            universe,
                            action: UniverseAction::Table(TableAction::Target(
                                TargetAction::SetAmount {
                                    target: TargetId(10),
                                    amount: 2.,
                                },
                            )),
                        })
                        .unwrap();
                }
                let live = runtime
                    .state()
                    .read_scope(project, AnalysisScope::Universe(universe))
                    .unwrap();
                assert_eq!(live.target_id(0), Some(TargetId(10)));
                assert_eq!(live.target(0).2, 2.);
                drop(runtime);
                let result = snapshot.solve_with(&snapshot.resolve_accessibility())?;
                let metatorio_runtime::UniverseSolveStatus::Solved { cost: amount, .. } =
                    result.status
                else {
                    panic!("expected a priced unit of ore")
                };
                assert_eq!(amount, if count == 0 { 1. } else { 2. });
                Ok(amount)
            };
            if numerical {
                assert_eq!(
                    jobs.run_numeric(key, take, calculate).await.unwrap(),
                    (2., 1)
                );
            } else {
                let full = || {
                    take()?
                        .resolve()
                        .map(|s| s.into_inner())
                        .map_err(|e| e.to_string())
                };
                assert_eq!(jobs.run(key, full, calculate).await.unwrap(), 2.);
            }
        }
        assert_eq!(calls.load(Ordering::SeqCst), 2);
    }
}
#[test]
fn quality_limit_covers_ordinary_expressions_and_universe_sources() {
    for universe in [false, true] {
        let mut doc = scenario();
        let project = &mut doc.projects[0];
        project.settings.all_accessible = false;
        project.settings.quality_limit = Some("normal".into());
        if universe {
            project.universes[0].external_inputs.push(serde_json::from_value(json!({"id":99,"flow":{"location":{"kind":"planet","name":"nauvis"},"flow":{"Item":{"id":"plate","quality":"rare"}}},"penalty":0})).unwrap());
        } else {
            project.factories[0].target_expressions.push(serde_json::from_value(json!({"id":98,"constant":1,"terms":[{"id":99,"flow":{"Item":{"id":"plate","quality":"rare"}},"coefficient":1}]})).unwrap());
        }
        let concrete = host(doc);
        let mut runtime = concrete.state.runtime.lock().unwrap();
        // The quality check runs in the edit itself, without host commands.
        runtime
            .dispatch(metatorio_runtime::AppMessage::Project {
                project: ProjectId(1),
                action: metatorio_runtime::ProjectAction::SetQualityLimit { quality: None },
            })
            .unwrap();
        assert_eq!(
            runtime
                .state()
                .read_project(ProjectId(1))
                .unwrap()
                .setting::<metatorio_runtime::settings::fields::QualityLimit>()
                .unwrap()
                .as_deref(),
            Some("rare")
        );
    }
}
