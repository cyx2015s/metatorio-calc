//! A plan commits to the World before autosave. An external writer can veto
//! the file replacement but cannot roll back or suppress the result.
use super::{AppDocument, Arc, Host, ProjectId, TestHost, UniverseId, app, host, scenario};
use metatorio_runtime::{
    AppMessage, DispatchResult, ExternalInput, FactoryId, FlowTarget, LpSolver, ScopeAction,
    SolveAction, analysis::AnalysisScope,
};

const P: ProjectId = ProjectId(1);
const F: AnalysisScope = AnalysisScope::Factory(FactoryId(3));
const U: AnalysisScope = AnalysisScope::Universe(UniverseId(3));

// Give the two owners the same numeric ID and the same plate demand. Only
// the requested scope should acquire a production line or report a solve.
fn paired() -> AppDocument {
    let mut doc = scenario();
    let p = &mut doc.projects[0];
    p.settings.solver = LpSolver::Highs;
    let f = &mut p.factories[0];
    let u = &p.universes[0];
    f.id = FactoryId(u.id.0);
    f.settings.planet = Some("nauvis".into());
    for t in &u.targets {
        f.targets.push(FlowTarget {
            id: t.id,
            flow: t.flow.flow.clone(),
            amount: t.amount,
        });
    }
    for i in &u.external_inputs {
        f.external_inputs.push(ExternalInput {
            id: i.id,
            flow: i.flow.flow.clone(),
            penalty: i.penalty,
        });
    }
    doc
}

async fn conflicting_plan(target: AnalysisScope) -> (Arc<TestHost>, DispatchResult) {
    let concrete = host(paired());
    let app: Arc<dyn Host> = concrete.clone();
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("busy.metatorio");
    app::prepare_test_destination(&app, P, &path).await;
    let mut outside = scenario();
    outside.projects[0].name = "other editor".into();
    let bytes = serde_json::to_vec(&outside).unwrap();
    std::fs::write(&path, &bytes).unwrap();
    concrete.events.lock().unwrap().clear();

    let guard = app.state().runtime.lock().unwrap().edit_guard(P).unwrap();
    let previous = guard.revision;
    let receipt = app::dispatch_edit(
        &app,
        Some(guard),
        AppMessage::edit(P, target, ScopeAction::Solve(SolveAction::AutoPlan)),
    )
    .await
    .unwrap();

    assert_eq!(std::fs::read(&path).unwrap(), bytes);
    assert!(receipt.changed);
    assert_eq!(receipt.revision, previous + 1);
    assert!(receipt.history.can_undo);
    {
        let runtime = concrete.state.runtime.lock().unwrap();
        let state = runtime.state();
        assert_eq!(state.revision, receipt.revision);
        assert!(state.dirty_projects.contains(&P));
        let written = state.read_scope(P, target).unwrap();
        assert!(written.strict_source() && !written.is_empty());
        let sibling = if target == F { U } else { F };
        let peer = state.read_scope(P, sibling).unwrap();
        assert!(!peer.strict_source() && peer.is_empty());
    }
    (concrete, receipt)
}

async fn assert_conflict_result(target: AnalysisScope) {
    let (host, receipt) = conflicting_plan(target).await;
    let events = std::mem::take(&mut *host.events.lock().unwrap());
    let (_, errors, unlocked) = events
        .iter()
        .find(|(event, _, _)| event == "command-error")
        .expect("tell the caller that autosave could not publish");
    assert!(*unlocked);
    let errors = errors.as_array().unwrap();
    assert!(
        errors.iter().any(|d| d["message"]
            .as_str()
            .is_some_and(|s| s.contains("busy.metatorio") && s.contains("另存"))),
        "{errors:?}"
    );
    assert!(
        !events
            .iter()
            .any(|(name, _, _)| matches!(name.as_str(), "solve-error" | "universe-solve-error"))
    );
    let mut solves = events
        .iter()
        .filter(|(name, _, _)| name.ends_with("solve-result"));
    let (name, result, unlocked) = solves
        .next()
        .expect("publish the re-solve despite the failed autosave");
    assert!(
        solves.next().is_none(),
        "unexpected sibling or duplicate result"
    );
    assert!(*unlocked);
    let session = host
        .state
        .runtime
        .lock()
        .unwrap()
        .edit_guard(P)
        .unwrap()
        .session;
    assert_eq!(result["session"], session);
    assert_eq!(result["project"], P.0);
    assert_eq!(result["revision"], receipt.revision);
    assert!(
        result["report"]["plan"]["candidates_used"]
            .as_u64()
            .unwrap()
            > 0
    );
    let solved = if target == F {
        assert_eq!(name, "solve-result");
        assert_eq!(result["factory"], 3);
        assert!(receipt.universe_solve.is_none());
        &result["status"]["solved"]
    } else {
        assert_eq!(name, "universe-solve-result");
        assert_eq!(result["universe"], 3);
        let mut expected = serde_json::to_value(receipt.universe_solve.unwrap()).unwrap();
        expected["session"] = session.into();
        assert_eq!(result, &expected);
        assert_eq!(result["status"]["status"], "solved");
        &result["status"]
    };
    let runtime = host.state.runtime.lock().unwrap();
    let written = runtime.state().read_scope(P, target).unwrap();
    let loads = solved["mechanics"].as_array().unwrap();
    assert!(loads.iter().any(|m| m["amount"].as_f64().unwrap() > 0.0
        && written.rows().any(|r| r.enabled && m["mechanic"] == r.id.0)));
}

#[tokio::test]
async fn factory_plan_retains_its_result_after_save_conflict() {
    assert_conflict_result(F).await;
}

#[tokio::test]
async fn universe_plan_retains_its_result_after_save_conflict() {
    assert_conflict_result(U).await;
}

#[tokio::test]
async fn committed_plan_notifies_other_views_despite_save_conflict() {
    for target in [F, U] {
        let (host, receipt) = conflicting_plan(target).await;
        let events = host.events.lock().unwrap();
        assert!(
            events
                .iter()
                .any(|(name, revision, unlocked)| name == "document-changed"
                    && *unlocked
                    && revision.as_u64() == Some(receipt.revision)),
            "{target:?}: missing committed revision {}",
            receipt.revision
        );
    }
}
