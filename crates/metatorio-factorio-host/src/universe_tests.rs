use crate::{
    app::{self, FactorioEditor},
    events::{SolutionEvent, observe},
    solve_jobs::SolveJobs,
};
use metatorio_factorio_engine::{SolveResult, SolveStatus};
use metatorio_factorio_model::{FactoryId, ProjectId};
use metatorio_factorio_project::FactoryDocument;
use metatorio_factorio_project::document::AppDocument;
use metatorio_runtime::{FactorySnapshot, Runtime};
use serde_json::{Value, json};
use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering},
};

fn checked(
    solved: &std::sync::mpsc::Receiver<SolutionEvent>,
    revision: u64,
    scope: FactoryId,
) -> SolveResult {
    let result = solved
        .try_recv()
        .expect("missing solution")
        .result
        .into_result();
    assert!(
        solved.try_recv().is_err(),
        "unexpected sibling or duplicate solution"
    );
    assert_eq!(result.revision, revision);
    assert_eq!((result.project, result.scope), (ProjectId(1), scope));
    result
}
fn scenario() -> AppDocument {
    let local = |flow: Value| json!({"location":{"kind":"planet","name":"nauvis"},"flow":flow});
    AppDocument::from_projects(serde_json::from_value(json!([{
        "id":1,"settings":{"all_accessible":true},
        "scopes":[{"id":2}, {"discover_sites":true,
            "id":3,
            "targets":[{"id":10,"flow":local(json!({"Item":{"id":"plate","quality":"normal"}})),"amount":1}],
            "external_inputs":[
                {"id":11,"flow":local(json!({"Item":{"id":"ore","quality":"normal"}})),"penalty":0},
                {"id":12,"flow":local(json!("Electricity")),"penalty":0}
            ]
        }]
    }])).unwrap())
}
fn host(doc: AppDocument) -> Arc<FactorioEditor> {
    let mut runtime = Runtime::from_document(doc).unwrap();
    runtime.install_context("test".into(),metatorio_data::store::PrototypeStore::load(&json!({
 "item":{"ore":{"stack_size":100},"plate":{"stack_size":100}},"module":{"speed":{"stack_size":50,"category":"speed","tier":1,"effect":{"speed":0.2}}},
 "planet":{"nauvis":{}},"quality":{"normal":{"level":0,"next":"rare"},"rare":{"level":2}},
 "recipe":{"smelt":{"category":"crafting","energy_required":1,"ingredients":[{"type":"item","name":"ore","amount":1}],"results":[{"type":"item","name":"plate","amount":1}]},"advanced":{"category":"advanced","energy_required":1,"ingredients":[{"type":"item","name":"ore","amount":1}],"results":[{"type":"item","name":"plate","amount":1}]}},
 "assembling-machine":{"big":{"crafting_categories":["crafting"],"crafting_speed":1,"module_slots":2,"allowed_effects":["speed"],"energy_usage":"100W","energy_source":{"type":"electric"},"collision_box":[[0,0],[1,1]]},"small":{"crafting_categories":["crafting"],"crafting_speed":1,"module_slots":0,"energy_usage":"100W","energy_source":{"type":"electric"},"collision_box":[[0,0],[1,1]]},"advanced":{"crafting_categories":["advanced"],"crafting_speed":2,"module_slots":1,"allowed_effects":["speed"],"energy_usage":"100W","energy_source":{"type":"electric"},"collision_box":[[0,0],[1,1]]}}
 })).unwrap()).unwrap();
    runtime.set_active_context(Some("test".into()));
    Arc::new(FactorioEditor::default().with_workspace(runtime).unwrap())
}
fn add_configured(doc: &mut AppDocument) {
    let table:FactoryDocument=serde_json::from_value(json!({"mechanics":[{"id":20,"enabled":true,"mechanic":{"location":{"kind":"planet","name":"nauvis"},"activity":{"type":"recipe","recipe":{"id":"smelt","quality":"normal"},"machine":{"id":"big","quality":"normal"},"module_config":{"modules":[{"id":"speed","quality":"normal"},{"id":"speed","quality":"normal"}]}}}}]})).unwrap();
    doc.projects[0]
        .factories_mut()
        .nth(1)
        .unwrap()
        .mechanics
        .push(table.mechanics[0].clone());
}
#[cfg(feature = "highs")]
mod plan_persist;

#[cfg(feature = "highs")]
#[tokio::test]
async fn cleanup_publishes_one_complete_result_and_does_not_annotate_the_cache() {
    use metatorio_factorio_model::FactoryId;
    use metatorio_factorio_project::{
        AppMessage, ScopeAction, SolveAction, message::CleanupAction,
    };
    // In relaxed supply mode the idle row is the only declaration of 165°C
    // steam that can be borrowed and converted to the requested interval.
    let row = json!({"type":"fluid-heat","fluid":"steam","temperature":165});
    let steam = json!({"Fluid":{"name":"steam","temperature":[120,200]}});
    let site = json!({"kind":"planet","name":"nauvis"});
    let doc = AppDocument::from_projects(
        serde_json::from_value(json!([{
            "id":1,"context_id":"test","settings":{"all_accessible":true},
            "scopes":[{"id":2,"strict_source":false,"settings":{"planet":"nauvis"},
                "mechanics":[{"id":3,"mechanic":{"activity":row}}],
                "targets":[{"id":4,"flow":{"flow":steam},"amount":1}]},
            {"discover_sites":true,"id":9,"strict_source":false,
                "mechanics":[{"id":5,"mechanic":{"location":site,"activity":row}}],
                "targets":[{"id":6,"flow":{"location":site,"flow":steam},"amount":1}]}]
        }]))
        .unwrap(),
    );
    let mut runtime = Runtime::from_document(doc).unwrap();
    runtime.install_context("test".into(), metatorio_data::store::PrototypeStore::load(&json!({
        "planet":{"nauvis":{}}, "quality":{"normal":{"level":0}},
        "fluid":{"steam":{"default_temperature":15,"max_temperature":500,"heat_capacity":"200J"}}
    })).unwrap()).unwrap();
    let revision = runtime.state().revision();
    let app = Arc::new(FactorioEditor::default().with_workspace(runtime).unwrap());
    let (_watch, solved) = observe(&app.events.solution);
    let session = app.runtime.lock().unwrap().workspace_id();
    for scope in [FactoryId(2), FactoryId(9)] {
        for (action, expected) in [
            (ScopeAction::Cleanup(CleanupAction::RemoveUnused), Some(1)),
            (ScopeAction::Solve(SolveAction::Recompute), None),
            (ScopeAction::Cleanup(CleanupAction::RemoveUnused), Some(1)),
        ] {
            let message = AppMessage::edit(ProjectId(1), scope, action);
            let receipt = app::dispatch(&app, message).await.unwrap();
            assert!(!receipt.changed);
            assert_eq!(receipt.revision, revision);
            let event = solved.try_recv().expect("missing solve after cleanup");
            assert!(solved.try_recv().is_err());
            assert_eq!(event.session, session);
            let result = event.result;
            assert_eq!((result.project, result.scope), (ProjectId(1), scope));
            assert_eq!(result.revision, revision);
            assert_eq!(result.report.conversion_witnesses, expected);
        }
    }
}

#[cfg(feature = "highs")]
#[tokio::test]
async fn universe_planning_runs_unlocked_persists_and_emits_scoped_progress() {
    let app = host(scenario());
    let (_watch, solved) = observe(&app.events.solution);
    let (_progress, progress) = observe(&app.events.planning);
    let probe = app.clone();
    let _unlocked = app
        .events
        .solution
        .listen(move |_| assert!(probe.runtime.try_lock().is_ok()));
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("parity.metatorio");
    app::prepare_test_destination(&app, ProjectId(1), &path).await;
    let receipt = app::dispatch_edit(
        &app,
        None,
        metatorio_factorio_project::AppMessage::edit(
            ProjectId(1),
            FactoryId(3),
            metatorio_factorio_project::ScopeAction::Solve(
                metatorio_factorio_project::SolveAction::AutoPlan,
            ),
        ),
    )
    .await
    .unwrap();
    let result = checked(&solved, receipt.revision, FactoryId(3));
    assert!(matches!(result.status, SolveStatus::Solved { .. }));
    assert_eq!(result.report.solver, metatorio_solver::LpSolver::Highs);
    assert!(result.report.plan.as_ref().unwrap().candidates > 0);
    let disk: AppDocument = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
    let universe = disk.projects[0].factories().nth(1).unwrap();
    assert!(universe.strict_source);
    assert!(!universe.mechanics.is_empty());
    let updates: Vec<_> = progress.try_iter().collect();
    assert!(
        updates
            .iter()
            .all(|e| e.target == FactoryId(3) && e.project == ProjectId(1))
    );
    assert!(
        updates
            .iter()
            .any(|e| e.progress.variables.is_some_and(|n| n > 0))
    );
    assert!(!updates.last().unwrap().running);
    assert!(
        app.runtime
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
        let app = host(doc);
        let (_watch, solved) = observe(&app.events.solution);
        let message = serde_json::from_value(json!({
            "scope":"edit", "action":{
                "project":1, "target":3,
                "action":{"mechanic":{"mechanic":20,"action":action}}
            }
        }))
        .unwrap();
        let response = app::dispatch(&app, message).await.unwrap();
        assert!(matches!(
            checked(&solved, response.revision, FactoryId(3)).status,
            SolveStatus::Solved { .. }
        ));
        let runtime = app.runtime.lock().unwrap();
        let factory = runtime
            .state()
            .read_scope(ProjectId(1), FactoryId(3))
            .unwrap();
        let recipe = factory.row(0).content;
        assert_eq!(recipe.kind, metatorio_core::mechanic::MechanicKind::Recipe);
        assert_eq!(recipe.machine.unwrap().id, expected_machine);
        assert_eq!(recipe.modules.unwrap().modules.len(), slots);
    }
}
#[tokio::test]
async fn universe_jobs_reuse_and_retry_latest_snapshot_without_holding_runtime_lock() {
    use metatorio_factorio_model::TargetId;
    use metatorio_factorio_project::{AppMessage, ScopeAction, TargetAction};

    let project = ProjectId(1);
    let universe = FactoryId(3);
    let key = (project, universe);
    // Price one unit of ore explicitly so the numeric answer
    // proves which frozen RHS the worker read. No access to a DTO.
    let mut doc = scenario();
    let table = doc.projects[0].factories_mut().nth(1).unwrap();
    table.strict_source = true;
    table.external_inputs[0].penalty = 1.;
    table.targets[0].flow = table.external_inputs[0].flow.clone();
    let concrete = host(doc);
    let jobs = SolveJobs::<f64>::default();
    let calls = Arc::new(AtomicUsize::new(0));
    for _ in 0..2 {
        let take = || {
            concrete
                .runtime
                .lock()
                .unwrap()
                .factory_task(project, key.1)
                .map_err(|e| e.to_string())
        };
        let compute = concrete.clone();
        let calls = calls.clone();
        let calculate = move |snapshot: &FactorySnapshot| {
            let count = calls.fetch_add(1, Ordering::SeqCst);
            let mut runtime = compute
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
            assert_eq!(live.target(0).1, 2.);
            drop(runtime);
            let result = snapshot.solve().map_err(|e| e.to_string())?;
            assert_eq!(result.scope_key(), key);
            let SolveStatus::Solved { cost: amount, .. } = result.status else {
                panic!("expected a priced unit of ore")
            };
            assert_eq!(amount, if count == 0 { 1. } else { 2. });
            Ok(amount)
        };
        assert_eq!(
            jobs.run_numeric(key, take, calculate).await.unwrap(),
            (2., 1)
        );
    }
    assert_eq!(calls.load(Ordering::SeqCst), 2);
}
#[test]
fn quality_limit_covers_ordinary_expressions_and_universe_sources() {
    use metatorio_factorio_project::{AppMessage, SettingAction, settings::fields};
    for universe in [false, true] {
        let mut doc = scenario();
        let project = &mut doc.projects[0];
        project.settings.all_accessible = false;
        project.settings.quality_limit = Some("normal".into());
        if universe {
            project.factories_mut().nth(1).unwrap().external_inputs.push(serde_json::from_value(json!({"id":99,"flow":{"location":{"kind":"planet","name":"nauvis"},"flow":{"Item":{"id":"plate","quality":"rare"}}},"penalty":0})).unwrap());
        } else {
            project.factories_mut().next().unwrap().target_expressions.push(serde_json::from_value(json!({"id":98,"constant":1,"terms":[{"id":99,"flow":{"flow":{"Item":{"id":"plate","quality":"rare"}}},"coefficient":1}]})).unwrap());
        }
        let concrete = host(doc);
        let mut runtime = concrete.runtime.lock().unwrap();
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
