//! An MCP command can fail to save a plan already committed to the World.
//! Only a failure before that commit may run the same request again.
use super::*;
use metatorio_runtime::{
    AppDocument, HistoryAction, LpSolver, Runtime, ScopeAction, SolveAction, UniverseId,
};

const P: ProjectId = ProjectId(1);
const F: FactoryId = FactoryId(2);
const FACTORY: AnalysisScope = AnalysisScope::Factory(F);
const UNIVERSE: AnalysisScope = AnalysisScope::Universe(UniverseId(2));

fn fixture(supply_plate: bool) -> MetatorioMcp {
    let mut dump: Value = serde_json::from_str(DEMO_DUMP).unwrap();
    dump["planet"] = json!({"nauvis":{}});
    dump["assembling-machine"]["assembling-machine-1"]["collision_box"] = json!([[0, 0], [1, 1]]);
    let gear = json!({"Item": IdWithQuality::from("iron-gear-wheel")});
    let plate = json!({"Item": IdWithQuality::from("iron-plate")});
    let nauvis = |flow: &Value| json!({"location":{"kind":"planet","name":"nauvis"},"flow":flow});
    let mut doc: AppDocument = serde_json::from_value(json!({"projects":[{
        "id":P, "context_id":"game", "settings":{"all_accessible":true,"solver":LpSolver::Highs},
        "factories":[{"id":F, "settings":{"planet":"nauvis"},
            "targets":[{"id":3,"flow":gear,"amount":1}],
            "external_inputs":[{"id":4,"flow":"Electricity","penalty":0},
                               {"id":5,"flow":plate,"penalty":1}]}],
        "universes":[{"id":2,
            "targets":[{"id":6,"flow":nauvis(&gear),"amount":1}],
            "external_inputs":[{"id":7,"flow":nauvis(&json!("Electricity")),"penalty":0},
                               {"id":8,"flow":nauvis(&plate),"penalty":1}]}]
    }]}))
    .unwrap();
    if !supply_plate {
        doc.projects[0].factories[0].external_inputs.pop().unwrap();
    }
    let mut runtime = Runtime::from_document(doc).unwrap();
    runtime.install_context("game".into(), PrototypeStore::load(&dump).unwrap());
    let state = AppState::default();
    *state.runtime.lock().unwrap() = runtime;
    MetatorioMcp {
        host: Arc::new(TestHost { state }),
    }
}

// No edit guard here. A stale guard must not mask an accidentally repeated write.
async fn plan(mcp: &MetatorioMcp, target: AnalysisScope) -> CallToolResult {
    let message = AppMessage::edit(P, target, ScopeAction::Solve(SolveAction::AutoPlan));
    mcp.dispatch(Parameters(
        serde_json::from_value(json!({
            "message":message,"request_id":"gear-line"
        }))
        .unwrap(),
    ))
    .await
    .unwrap()
}

fn failed(result: CallToolResult) -> Value {
    assert_eq!(result.is_error, Some(true), "{result:?}");
    let reply = result.structured_content.unwrap();
    assert!(!reply["errors"].as_array().unwrap().is_empty(), "{reply}");
    reply
}

fn assert_line(reply: &Value, target: AnalysisScope) {
    let (solve, cost) = match target {
        AnalysisScope::Factory(_) => {
            assert!(reply["universe_solve"].is_null());
            let s = &reply["solve"];
            assert_eq!(s["factory"], F.0);
            (s, &s["status"]["solved"]["cost"])
        }
        AnalysisScope::Universe(_) => {
            assert!(reply["solve"].is_null());
            let s = &reply["universe_solve"];
            assert_eq!(s["universe"], 2);
            assert_eq!(s["status"]["status"], "solved");
            (s, &s["status"]["cost"])
        }
    };
    assert_eq!(solve["project"], P.0);
    assert_eq!(solve["revision"], reply["revision"]);
    assert!(solve["report"]["plan"]["candidates_used"].as_u64().unwrap() > 0);
    // One 1x1 assembler crafts one gear/s from two plates at unit price.
    assert!((cost.as_f64().unwrap() - 3.0).abs() < 1e-8, "{solve}");
}

async fn conflict(target: AnalysisScope) {
    let mcp = fixture(true);
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("gear.metatorio");
    crate::app::prepare_test_destination(&mcp.host, P, &path).await;
    let outside: &[u8] = br#"{"schema_version":2,"projects":[{"id":1,"name":"other editor"}]}"#;
    std::fs::write(&path, outside).unwrap();

    let runtime = &mcp.host.state().runtime;
    let before = runtime.lock().unwrap().state().revision;
    let mut first = failed(plan(&mcp, target).await);
    assert!(
        first["errors"].as_array().unwrap().iter().any(|error| error
            .as_str()
            .is_some_and(|s| s.contains("gear.metatorio") && s.contains("另存"))),
        "{first}"
    );
    assert_eq!(first["changed"], true);
    assert_eq!(first["revision"], before + 1);
    assert_eq!(first["history"]["can_undo"], true);
    assert_line(&first, target);

    // Repeating the same plan could otherwise look like a successful no-op.
    // Undo first so a second execution would actually restore the line.
    let undone = {
        let mut runtime = runtime.lock().unwrap();
        let state = runtime.state();
        assert!(state.dirty_projects.contains(&P));
        assert!(!state.read_scope(P, target).unwrap().is_empty());
        runtime
            .dispatch(AppMessage::History(HistoryAction::Undo))
            .unwrap()
            .revision
    };
    assert_eq!(undone, before + 2);
    let replay = failed(plan(&mcp, target).await);
    first["idempotent_replay"] = json!(true);
    assert_eq!(replay, first);
    assert_eq!(std::fs::read(path).unwrap().as_slice(), outside);
    let runtime = runtime.lock().unwrap();
    assert_eq!(runtime.state().revision, undone);
    assert!(runtime.state().history_status().can_redo);
    assert!(runtime.state().read_scope(P, target).unwrap().is_empty());
}

#[tokio::test]
async fn factory_save_failure_replays_the_committed_plan_without_reapplying() {
    conflict(FACTORY).await;
}

#[tokio::test]
async fn universe_save_failure_replays_the_committed_plan_without_reapplying() {
    conflict(UNIVERSE).await;
}

#[tokio::test]
async fn failed_plan_without_a_commit_can_retry_with_the_same_key() {
    let mcp = fixture(false);
    let failure = failed(plan(&mcp, FACTORY).await);
    assert_eq!(failure["changed"], false);
    assert_eq!(failure["history"]["can_undo"], false);
    let repaired = {
        let mut runtime = mcp.host.state().runtime.lock().unwrap();
        assert_eq!(failure["revision"], runtime.state().revision);
        let input = ExternalInputAction::add(DualVar::Item(IdWithQuality::from("iron-plate")), 1.);
        runtime
            .dispatch(AppMessage::Factory {
                project: P,
                factory: F,
                action: FactoryAction::Table(TableAction::ExternalInput(input)),
            })
            .unwrap()
            .revision
    };
    let success = payload(plan(&mcp, FACTORY).await);
    assert_ne!(success["idempotent_replay"], true);
    assert_eq!(success["changed"], true);
    assert_eq!(success["revision"], repaired + 1);
    assert_line(&success, FACTORY);
}

#[tokio::test]
async fn background_poll_keeps_its_committed_solution_and_reports_a_save_conflict() {
    let mcp = fixture(true);
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("busy.metatorio");
    crate::app::prepare_test_destination(&mcp.host, P, &path).await;
    let outside = br#"{"schema_version":2,"projects":[{"id":1,"name":"another editor"}]}"#;
    std::fs::write(&path, outside).unwrap();
    let guard = mcp
        .host
        .state()
        .runtime
        .lock()
        .unwrap()
        .edit_guard(P)
        .unwrap();
    let revision = guard.revision;
    spawn_auto_plan(mcp.host.clone(), F, guard);
    let ids = json!({"project":P, "factory":F});
    let state = tokio::time::timeout(Duration::from_secs(20), async {
        loop {
            let state = poll(&mcp, &ids, 100, 0).await;
            if state["auto_plan"]["status"] != "running" {
                break state;
            }
            tokio::time::sleep(Duration::from_millis(2)).await;
        }
    })
    .await
    .unwrap();
    assert_eq!(std::fs::read(&path).unwrap(), outside);
    let status = &state["auto_plan"];
    assert_eq!(status["status"], "done", "{status}");
    assert_eq!(status["current"], true);
    assert_eq!(status["changed"], true);
    assert_eq!(status["revision"], revision + 1);
    let solved = &status["result"];
    assert_eq!(solved["revision"], revision + 1);
    assert!(
        solved["report"]["plan"]["candidates_used"]
            .as_u64()
            .unwrap()
            > 0
    );
    assert!((solved["status"]["solved"]["cost"].as_f64().unwrap() - 3.).abs() < 1e-8);
    assert!(status["diagnostics"].as_array().unwrap().iter().any(|d| {
        d["message"]
            .as_str()
            .is_some_and(|s| s.contains("busy.metatorio") && s.contains("另存"))
    }));
    assert!(
        mcp.host
            .state()
            .runtime
            .lock()
            .unwrap()
            .state()
            .dirty_projects
            .contains(&P)
    );
}

fn demand() -> Parameters<DispatchParams> {
    let add = metatorio_runtime::TargetAction::add(DualVar::Electricity, 1.);
    let message = AppMessage::Factory {
        project: P,
        factory: F,
        action: FactoryAction::Table(TableAction::Target(add)),
    };
    Parameters(
        serde_json::from_value(json!({"message":message, "request_id":"load-power"})).unwrap(),
    )
}

#[tokio::test]
async fn losing_the_dispatch_waiter_after_commit_does_not_repeat_the_demand() {
    let mcp = fixture(true);
    let state = mcp.host.state();
    let before = state.runtime.lock().unwrap().state().revision;
    let (started, ready) = tokio::sync::oneshot::channel();
    let (release, wait) = tokio::sync::oneshot::channel();
    let block = state.solve_jobs.run_once((P, F), move || {
        started.send(()).unwrap();
        wait.blocking_recv().map_err(|e| e.to_string())
    });
    // Occupy the numerical queue so the World has changed but the
    // requester cannot possibly have received the completed answer yet.
    let interrupted = async {
        ready.await.unwrap();
        let mut request = Box::pin(mcp.dispatch(demand()));
        let published = async {
            while state.runtime.lock().unwrap().state().revision == before {
                tokio::task::yield_now().await;
            }
        };
        tokio::select! {
            result = &mut request => panic!("unexpected reply before verification: {result:?}"),
            () = published => (),
        }
        drop(request);
        release.send(()).unwrap();
    };
    tokio::time::timeout(Duration::from_secs(15), async {
        let (result, ()) = tokio::join!(block, interrupted);
        result.unwrap();
        let replay = payload(mcp.dispatch(demand()).await.unwrap());
        assert_eq!(state.runtime.lock().unwrap().state().revision, before + 1);
        assert_eq!(replay["revision"], before + 1);
        assert_eq!(replay["idempotent_replay"], true);
        assert_eq!(replay["created"]["targets"].as_array().unwrap().len(), 1);
        assert_eq!(replay["solve"]["revision"], before + 1);
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn a_dispatch_key_never_claims_a_different_tools_result_or_launches_a_second_write() {
    let mcp = fixture(true);
    let first = payload(mcp.dispatch(demand()).await.unwrap());
    let other = mcp.auto_plan(Parameters(serde_json::from_value(json!({"targets":[{"item":"iron-gear-wheel","amount":1.0}],"request_id":"load-power"})).unwrap())).await.unwrap_err();
    assert_eq!(other.data.unwrap()["code"], "request-id-conflict");
    let replay = payload(mcp.dispatch(demand()).await.unwrap());
    assert_eq!(replay["created"], first["created"]);
    assert_eq!(replay["idempotent_replay"], true);
    assert_eq!(
        mcp.host
            .state()
            .runtime
            .lock()
            .unwrap()
            .state()
            .project_rows()
            .len(),
        1
    );
}

#[tokio::test]
async fn a_request_from_an_identically_numbered_replacement_cannot_reuse_a_completed_key() {
    let mcp = fixture(true);
    let first = payload(mcp.dispatch(demand()).await.unwrap());
    {
        let mut r = mcp.host.state().runtime.lock().unwrap();
        let replacement = r.state().clone();
        r.replace_workspace(replacement).unwrap();
    }
    let stale = mcp.dispatch(demand()).await.unwrap_err();
    assert_eq!(stale.data.unwrap()["code"], "request-id-conflict");
    assert_eq!(
        mcp.host.state().runtime.lock().unwrap().state().revision,
        first["revision"].as_u64().unwrap()
    );
}
