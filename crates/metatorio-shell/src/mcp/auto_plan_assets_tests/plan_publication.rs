//! Force a real edit between publication and the read-only re-solve.
//! The numerical job and the planner use independent per-factory queues.
use super::*;
use metatorio_runtime::{
    Runtime, ScopeAction, SettingAction, SolveAction, TargetAction, TargetId,
    analysis::AnalysisScope,
};
use std::sync::Mutex;

#[derive(Default)]
struct Recorder {
    state: AppState,
    solved: Mutex<Option<metatorio_runtime::SolveResult>>,
}

impl Host for Recorder {
    fn state(&self) -> &AppState {
        &self.state
    }
    fn app_data_dir(&self) -> std::path::PathBuf {
        panic!("the unsaved fixture needs no user files")
    }
    fn emit(&self, event: &str, payload: Value) {
        if event == "solve-result" {
            let result: metatorio_runtime::SolveResult = serde_json::from_value(payload).unwrap();
            assert_eq!((result.project, result.scope), (P, F.into()));
            *self.solved.lock().unwrap() = Some(result);
        }
    }
}

const P: ProjectId = ProjectId(1);
const F: FactoryId = FactoryId(2);

async fn after_write(edit: AppMessage) -> (Value, metatorio_runtime::SolveResult) {
    run_with_edit(edit, false).await
}

async fn run_with_edit(edit: AppMessage, direct: bool) -> (Value, metatorio_runtime::SolveResult) {
    let host = Arc::new(Recorder::default());
    let mcp = MetatorioMcp::for_tests(host.clone());
    let doc = metatorio_runtime::AppDocument::from_projects(serde_json::from_value(json!([{
        "id":1,"context_id":"game",
        "settings":{"all_accessible":true},"scopes":[{"factory":{"id":2,"strict_source":false,
            "targets":[{"id":3,"flow":{"Item":IdWithQuality::from("iron-gear-wheel")},"amount":1}],
            "external_inputs":[{"id":4,"flow":{"Item":IdWithQuality::from("iron-plate")},"penalty":1},
                {"id":5,"flow":"Electricity","penalty":0}]}}]}])).unwrap());
    let mut runtime = Runtime::from_document(doc).unwrap();
    let store = PrototypeStore::load(&serde_json::from_str(DEMO_DUMP).unwrap()).unwrap();
    runtime.install_context("game".into(), store).unwrap();
    let guard = runtime.edit_guard(P).unwrap();
    *host.state.runtime.lock().unwrap() = runtime;

    // Occupy only the numerical queue. Neither the worker's timing nor
    // which task runs first can let a re-solve slip past the edit.
    let queued = mcp.host.clone();
    let (acquired, ready) = tokio::sync::oneshot::channel();
    let writer = host.state.solve_jobs.run_once((P, F.into()), move || {
        acquired.send(()).unwrap();
        let deadline = Instant::now() + Duration::from_secs(15);
        loop {
            {
                let mut runtime = queued.state().runtime.lock().unwrap();
                let factory = runtime
                    .state()
                    .read_scope(P, AnalysisScope::Factory(F))
                    .unwrap();
                if factory.strict_source() {
                    assert!(!factory.is_empty());
                    let receipt = runtime.dispatch(edit).unwrap();
                    assert!(receipt.changed);
                    return Ok(receipt.revision);
                }
            }
            if let Some(poll) = queued.state().auto_plan_status(P, F.into())
                && let AutoPlanState::Failed(error) = &poll.state
            {
                panic!("planning failed before writeback: {error:?}");
            }
            assert!(Instant::now() < deadline, "no plan was written");
            std::thread::sleep(Duration::from_millis(2));
        }
    });
    let request = tokio::time::timeout(Duration::from_secs(15), async {
        ready.await.unwrap();
        if direct {
            let message = AppMessage::edit(P, F, ScopeAction::Solve(SolveAction::AutoPlan));
            let submit = || {
                mcp.dispatch(Parameters(
                    serde_json::from_value(json!({
                        "message": message,
                        "request_id": "keep-publication",
                        "expected": guard
                    }))
                    .unwrap(),
                ))
            };
            let first = payload(submit().await.unwrap());
            let replay = payload(submit().await.unwrap());
            assert_eq!(replay["idempotent_replay"], true);
            assert_eq!(replay["diagnostics"], first["diagnostics"]);
            return first;
        }
        spawn_auto_plan(mcp.host.clone(), F.into(), guard);
        loop {
            let mut state = poll(&mcp, &json!({"project":P,"factory":F}), 100, 0).await;
            if state["auto_plan"]["status"] != "running" {
                break state["auto_plan"].take();
            }
            tokio::time::sleep(Duration::from_millis(2)).await;
        }
    });
    let (revision, state) = tokio::join!(writer, request);
    let (revision, state) = (revision.unwrap(), state.unwrap());
    let solve = host
        .solved
        .lock()
        .unwrap()
        .take()
        .expect("ordinary solve broadcast");
    assert_eq!(solve.revision, revision);
    assert!(matches!(solve.status, SolveStatus::Solved { .. }));
    // Polling with recompute must expose the current solve separately,
    // including when the plan response itself was superseded.
    let rechecked = payload(
        mcp.get_planning_state(Parameters(
            serde_json::from_value(json!({"project":P,"target":{"factory":F},"recompute":true}))
                .unwrap(),
        ))
        .await
        .unwrap(),
    );
    if !direct {
        assert_eq!(rechecked["auto_plan"], state);
    }
    assert_eq!(rechecked["solve"]["revision"], revision);
    assert_eq!(
        rechecked["solve"]["status"],
        serde_json::to_value(&solve.status).unwrap()
    );
    (state, solve)
}

async fn change_demand(amount: f64, direct: bool) -> (Value, metatorio_runtime::SolveResult) {
    let target = TargetAction::SetAmount {
        target: TargetId(3),
        amount,
    };
    let (reply, solve) =
        run_with_edit(AppMessage::edit(P, F, ScopeAction::Target(target)), direct).await;
    let gear = metatorio_runtime::analysis::Resource::from(DualVar::Item(IdWithQuality::from(
        "iron-gear-wheel",
    )));
    let SolveStatus::Solved { flows, .. } = &solve.status else {
        panic!("expected a current solve after changing the target");
    };
    assert!(
        flows
            .iter()
            .any(|f| f.resource == gear && (f.amount - amount).abs() < 1e-9)
    );
    let order = solve
        .report
        .boundary
        .iter()
        .find(|port| port.resource == gear)
        .unwrap();
    assert_eq!(order.direct_target, Some(amount));
    assert!((order.amount - amount).abs() < 1e-9);
    (reply, solve)
}

#[tokio::test]
async fn direct_dispatch_keeps_current_solve_and_replays_the_commit() {
    let (reply, solve) = change_demand(4., true).await;
    assert_eq!(reply["diagnostics"][0]["code"], "stale-plan");
    assert_eq!(reply["solve"]["revision"], solve.revision);
    assert_eq!(
        reply["solve"]["status"],
        serde_json::to_value(&solve.status).unwrap()
    );
}

#[tokio::test]
async fn changed_target_cannot_replace_the_requested_plan() {
    let (status, _) = change_demand(3., false).await;
    assert_stale(&status);
}

#[tokio::test]
async fn planning_only_edit_also_supersedes_the_report() {
    let (status, _) = after_write(AppMessage::Settings {
        project: P,
        target: Some(AnalysisScope::Factory(F)),
        action: SettingAction::replace::<fields::AlternativeCount>(Some(7)),
    })
    .await;
    assert_stale(&status);
}

fn assert_stale(status: &Value) {
    assert_eq!(status["status"], "failed", "{status}");
    assert_eq!(status["diagnostic"]["code"], "stale-plan");
    assert!(status.get("result").is_none());
    assert_ne!(status["current"], true);
}

#[tokio::test]
async fn metadata_edit_keeps_the_plan_and_report() {
    let (status, solve) = after_write(AppMessage::edit(
        P,
        F,
        ScopeAction::SetName {
            name: "rename".into(),
        },
    ))
    .await;
    assert_eq!(status["status"], "done", "{status}");
    assert_eq!(status["current"], true);
    assert_eq!(status["revision"], solve.revision);
    assert!(solve.report.plan.as_ref().unwrap().candidates > 0);
}
