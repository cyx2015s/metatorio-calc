use crate::{
    Host,
    app::{self, AppState},
    solve_jobs::SolveJobs,
};
use metatorio_runtime::{
    ProjectId, Runtime, ScopedSolution, UniverseId, document::AppDocument, solve::Calculation,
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
impl TestHost {
    fn located_result(&self, revision: u64) -> metatorio_runtime::UniverseSolveResult {
        let events = self.events.lock().unwrap();
        let mut published = events.iter().filter(|(name, _, _)| name == "solve-result");
        let (_, payload, unlocked) = published.next().expect("missing published solution");
        assert!(*unlocked && published.next().is_none());
        let ScopedSolution::Universe(result) = serde_json::from_value(payload.clone()).unwrap()
        else {
            panic!("wrong scope")
        };
        assert_eq!(result.revision, revision);
        assert_eq!(
            (result.project, result.universe),
            (ProjectId(1), UniverseId(3))
        );
        result.into_result()
    }
}
impl Host for TestHost {
    fn state(&self) -> &AppState {
        &self.state
    }
    fn app_data_dir(&self) -> PathBuf {
        panic!("universe fixture accessed an application directory")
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
    let local = |flow: Value| json!({"location":{"kind":"planet","name":"nauvis"},"flow":flow});
    AppDocument::from_projects(serde_json::from_value(json!([{
        "id":1,"settings":{"all_accessible":true},
        "scopes":[{"factory":{"id":2}}, {"universe":{
            "id":3,
            "targets":[{"id":10,"flow":local(json!({"Item":{"id":"plate","quality":"normal"}})),"amount":1}],
            "external_inputs":[
                {"id":11,"flow":local(json!({"Item":{"id":"ore","quality":"normal"}})),"penalty":0},
                {"id":12,"flow":local(json!("Electricity")),"penalty":0}
            ]
        }}]
    }])).unwrap())
}
fn host(doc: AppDocument) -> Arc<TestHost> {
    let host = Arc::new(TestHost::default());
    let mut runtime = Runtime::from_document(doc).unwrap();
    runtime.install_context("test".into(),metatorio_data::store::PrototypeStore::load(&json!({
 "item":{"ore":{"stack_size":100},"plate":{"stack_size":100}},"module":{"speed":{"stack_size":50,"category":"speed","tier":1,"effect":{"speed":0.2}}},
 "planet":{"nauvis":{}},"quality":{"normal":{"level":0,"next":"rare"},"rare":{"level":2}},
 "recipe":{"smelt":{"category":"crafting","energy_required":1,"ingredients":[{"type":"item","name":"ore","amount":1}],"results":[{"type":"item","name":"plate","amount":1}]},"advanced":{"category":"advanced","energy_required":1,"ingredients":[{"type":"item","name":"ore","amount":1}],"results":[{"type":"item","name":"plate","amount":1}]}},
 "assembling-machine":{"big":{"crafting_categories":["crafting"],"crafting_speed":1,"module_slots":2,"allowed_effects":["speed"],"energy_usage":"100W","energy_source":{"type":"electric"},"collision_box":[[0,0],[1,1]]},"small":{"crafting_categories":["crafting"],"crafting_speed":1,"module_slots":0,"energy_usage":"100W","energy_source":{"type":"electric"},"collision_box":[[0,0],[1,1]]},"advanced":{"crafting_categories":["advanced"],"crafting_speed":2,"module_slots":1,"allowed_effects":["speed"],"energy_usage":"100W","energy_source":{"type":"electric"},"collision_box":[[0,0],[1,1]]}}
 })).unwrap()).unwrap();
    runtime.set_active_context(Some("test".into()));
    *host.state.runtime.lock().unwrap() = runtime;
    host
}
fn add_configured(doc: &mut AppDocument) {
    let entry=serde_json::from_value(json!({"id":20,"enabled":true,"mechanic":{"type":"local","location":{"kind":"planet","name":"nauvis"},"mechanic":{"type":"recipe","recipe":{"id":"smelt","quality":"normal"},"machine":{"id":"big","quality":"normal"},"module_config":{"modules":[{"id":"speed","quality":"normal"},{"id":"speed","quality":"normal"}]}}}})).unwrap();
    doc.projects[0]
        .universes_mut()
        .next()
        .unwrap()
        .mechanics
        .push(entry);
}
#[cfg(feature = "highs")]
mod plan_persist;

#[cfg(feature = "highs")]
#[tokio::test]
async fn cleanup_publishes_one_complete_result_and_does_not_annotate_the_cache() {
    use metatorio_runtime::{
        AppMessage, FactoryId, ScopeAction, SolveAction, analysis::AnalysisScope,
        message::CleanupAction,
    };
    // In relaxed supply mode the idle row is the only declaration of 165°C
    // steam that can be borrowed and converted to the requested interval.
    let row = json!({"type":"fluid-heat","fluid":"steam","temperature":165});
    let steam = json!({"Fluid":{"name":"steam","temperature":[120,200]}});
    let site = json!({"kind":"planet","name":"nauvis"});
    let doc = AppDocument::from_projects(
        serde_json::from_value(json!([{
            "id":1,"context_id":"test","settings":{"all_accessible":true},
            "scopes":[{"factory":{"id":2,"strict_source":false,"settings":{"planet":"nauvis"},
                "mechanics":[{"id":3,"mechanic":row}],
                "targets":[{"id":4,"flow":steam,"amount":1}]}},
            {"universe":{"id":2,"strict_source":false,
                "mechanics":[{"id":5,"mechanic":{"type":"local","location":site,"mechanic":row}}],
                "targets":[{"id":6,"flow":{"location":site,"flow":steam},"amount":1}]}}]
        }]))
        .unwrap(),
    );
    let mut runtime = Runtime::from_document(doc).unwrap();
    runtime.install_context("test".into(), metatorio_data::store::PrototypeStore::load(&json!({
        "planet":{"nauvis":{}}, "quality":{"normal":{"level":0}},
        "fluid":{"steam":{"default_temperature":15,"max_temperature":500,"heat_capacity":"200J"}}
    })).unwrap()).unwrap();
    let revision = runtime.state().revision();
    let host = Arc::new(TestHost {
        state: AppState::default().with_workspace(runtime).unwrap(),
        events: Mutex::default(),
    });
    // Mounting installs the host's loader and may replace the document
    // instance. Capture the session once, before any cleanup or solve.
    let session = host
        .state
        .runtime
        .lock()
        .unwrap()
        .workspace_id()
        .wire_session();
    let app: Arc<dyn Host> = host.clone();
    for scope in [
        AnalysisScope::Factory(FactoryId(2)),
        AnalysisScope::Universe(UniverseId(2)),
    ] {
        for (action, expected) in [
            (ScopeAction::Cleanup(CleanupAction::RemoveUnused), Some(1)),
            (ScopeAction::Solve(SolveAction::Recompute), None),
            (ScopeAction::Cleanup(CleanupAction::RemoveUnused), Some(1)),
        ] {
            let message = AppMessage::edit(ProjectId(1), scope, action);
            let receipt = app::dispatch(&app, message).await.unwrap();
            assert!(!receipt.changed);
            assert_eq!(receipt.revision, revision);
            let events = std::mem::take(&mut *host.events.lock().unwrap());
            let mut solves = events.iter().filter(|(name, ..)| name == "solve-result");
            let (_, payload, unlocked) = solves.next().expect("missing solve after cleanup");
            assert!(*unlocked && solves.next().is_none(), "{events:?}");
            assert_eq!(payload["session"], session);
            let result: ScopedSolution = serde_json::from_value(payload.clone()).unwrap();
            assert_eq!(result.scope_key(), (ProjectId(1), scope));
            assert_eq!(result.revision(), revision);
            assert_eq!(result.report().conversion_witnesses, expected);
        }
    }
}

#[cfg(feature = "highs")]
#[tokio::test]
async fn universe_planning_runs_unlocked_persists_and_emits_scoped_progress() {
    let concrete = host(scenario());
    let app: Arc<dyn Host> = concrete.clone();
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("parity.metatorio");
    app::prepare_test_destination(&app, ProjectId(1), &path).await;
    let receipt = app::dispatch_edit(
        &app,
        None,
        metatorio_runtime::AppMessage::edit(
            ProjectId(1),
            UniverseId(3),
            metatorio_runtime::ScopeAction::Solve(metatorio_runtime::SolveAction::AutoPlan),
        ),
    )
    .await
    .unwrap();
    let result = concrete.located_result(receipt.revision);
    assert!(matches!(
        result.status,
        metatorio_runtime::universe::UniverseSolveStatus::Solved { .. }
    ));
    assert_eq!(result.report.solver, metatorio_solver::LpSolver::Highs);
    assert!(result.report.plan.as_ref().unwrap().candidates > 0);
    let disk: AppDocument = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
    let universe = disk.projects[0].universes().next().unwrap();
    assert!(universe.strict_source);
    assert!(!universe.mechanics.is_empty());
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
            .workspace
            .undo
            .is_some()
    );
}
#[tokio::test]
async fn universe_dispatch_repairs_compatibility_and_clamps_before_recompute() {
    for (action, expected_machine, slots) in [
        (
            json!({"select":{"role":"machine","value":{"id":"small","quality":"normal"}}}),
            "small",
            0,
        ),
        (
            json!({"select":{"role":"recipe","value":{"id":"advanced","quality":"normal"}}}),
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
            concrete.located_result(response.revision).status,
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
        AppMessage, ScopeAction, TargetAction, TargetId, analysis::AnalysisScope,
    };

    let project = ProjectId(1);
    let universe = UniverseId(3);
    let key = (project, AnalysisScope::Universe(universe));
    // Keep coverage of revision-based jobs and also drive the scheduling
    // path used by a live universe solve.
    for numerical in [false, true] {
        // Price one unit of ore explicitly so the numeric answer
        // proves which frozen RHS the worker read. No access to a DTO.
        let mut doc = scenario();
        let table = doc.projects[0].universes_mut().next().unwrap();
        table.strict_source = true;
        table.external_inputs[0].penalty = 1.;
        table.targets[0].flow = table.external_inputs[0].flow.clone();
        let concrete = host(doc);
        let jobs = SolveJobs::<f64, String, Calculation>::default();
        let calls = Arc::new(AtomicUsize::new(0));
        for _ in 0..2 {
            let take = || {
                concrete
                    .state
                    .runtime
                    .lock()
                    .unwrap()
                    .calculation(project, key.1)
                    .map_err(|e| e.to_string())
            };
            let compute = concrete.clone();
            let calls = calls.clone();
            let calculate = move |snapshot: &Calculation| {
                let count = calls.fetch_add(1, Ordering::SeqCst);
                let mut runtime = compute
                    .state
                    .runtime
                    .try_lock()
                    .expect("compute must not hold runtime");
                if count == 0 {
                    runtime
                        .dispatch(AppMessage::edit(
                            project,
                            key.1,
                            ScopeAction::Target(TargetAction::SetAmount {
                                target: TargetId(10),
                                amount: 2.,
                            }),
                        ))
                        .unwrap();
                }
                let live = runtime.state().read_scope(project, key.1).unwrap();
                assert_eq!(live.target_id(0), Some(TargetId(10)));
                assert_eq!(live.target(0).2, 2.);
                drop(runtime);
                let ScopedSolution::Universe(result) =
                    snapshot.solve().map_err(|e| e.to_string())?
                else {
                    panic!("wrong scope")
                };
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
                assert_eq!(jobs.run(key, take, calculate).await.unwrap(), 2.);
            }
        }
        assert_eq!(calls.load(Ordering::SeqCst), 2);
    }
}
#[test]
fn quality_limit_covers_ordinary_expressions_and_universe_sources() {
    use metatorio_runtime::{AppMessage, SettingAction, settings::fields};
    for universe in [false, true] {
        let mut doc = scenario();
        let project = &mut doc.projects[0];
        project.settings.all_accessible = false;
        project.settings.quality_limit = Some("normal".into());
        if universe {
            project.universes_mut().next().unwrap().external_inputs.push(serde_json::from_value(json!({"id":99,"flow":{"location":{"kind":"planet","name":"nauvis"},"flow":{"Item":{"id":"plate","quality":"rare"}}},"penalty":0})).unwrap());
        } else {
            project.factories_mut().next().unwrap().target_expressions.push(serde_json::from_value(json!({"id":98,"constant":1,"terms":[{"id":99,"flow":{"Item":{"id":"plate","quality":"rare"}},"coefficient":1}]})).unwrap());
        }
        let concrete = host(doc);
        let mut runtime = concrete.state.runtime.lock().unwrap();
        // The quality check runs in the edit itself, without host commands.
        runtime
            .dispatch(AppMessage::Settings {
                project: ProjectId(1),
                target: None,
                action: SettingAction::replace::<fields::QualityLimit>(None),
            })
            .unwrap();
        assert_eq!(
            runtime
                .state()
                .read_project(ProjectId(1))
                .unwrap()
                .setting::<fields::QualityLimit>()
                .unwrap()
                .as_deref(),
            Some("rare")
        );
    }
}
