//! A plan commits to the World before autosave. An external writer can veto
//! the file replacement but cannot roll back or suppress the result.
use super::{AppDocument, Arc, Host, ProjectId, TestHost, UniverseId, app, host, scenario};
use metatorio_runtime::{
    AppMessage, DispatchResult, ExternalInput, FactoryId, FlowTarget, LpSolver, ScopeAction,
    SolveAction, StoredScope, analysis::AnalysisScope,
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
    let [StoredScope::Factory(f), StoredScope::Universe(u)] = p.scopes.as_mut_slice() else {
        panic!("expected local and orbital tables")
    };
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

#[tokio::test]
async fn equal_ids_and_versions_keep_distinct_numeric_slots() {
    use metatorio_runtime::{ScopedSolution, SolveStatus, UniverseSolveStatus};
    let mut doc = paired();
    let project = &mut doc.projects[0];
    let local = project.factories_mut().next().unwrap();
    local.strict_source = true;
    local.targets[0].flow = local.external_inputs[0].flow.clone();
    local.external_inputs[0].penalty = 3.;
    let remote = project.universes_mut().next().unwrap();
    remote.strict_source = true;
    remote.targets[0].flow = remote.external_inputs[0].flow.clone();
    remote.external_inputs[0].penalty = 5.;

    let owner: Arc<dyn Host> = host(doc);
    let state = owner.state();
    let take = |target| {
        state
            .runtime
            .lock()
            .unwrap()
            .calculation(P, target)
            .map_err(|e| e.to_string())
    };
    assert_eq!(
        take(F).unwrap().numerical_key(),
        take(U).unwrap().numerical_key()
    );
    for target in [F, U] {
        let event = app::solve_offlock(&owner, state, P, target).await.unwrap();
        assert_eq!(
            event.session,
            state.runtime.lock().unwrap().workspace_id().wire_session()
        );
        let solution = event.result;
        assert_eq!(solution.scope_key(), (P, target));
        match solution {
            ScopedSolution::Factory(s) => assert!(
                matches!(s.status, SolveStatus::Solved { cost, .. } if (cost - 3.).abs() < 1e-9)
            ),
            ScopedSolution::Universe(s) => assert!(
                matches!(s.status, UniverseSolveStatus::Solved { cost, .. } if (cost - 5.).abs() < 1e-9)
            ),
        }
    }
    // Neither an identical numerical key nor an idle cache hit may let a
    // mismatched task pass the scope guard.
    for (target, other) in [(F, U), (U, F)] {
        let key = (P, target);
        let jobs = &state.solve_jobs;
        assert!(
            jobs.run_numeric(key, || take(other), |_| panic!("wrong scope"))
                .await
                .is_err()
        );
        let (cached, revision) = jobs
            .run_numeric(key, || take(target), |_| panic!("evicted sibling"))
            .await
            .unwrap();
        assert_eq!(cached.scope_key(), key);
        assert_eq!(cached.revision(), revision);
    }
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
    assert!(receipt.history.workspace.undo.is_some());
    {
        let runtime = concrete.state.runtime.lock().unwrap();
        let state = runtime.state();
        assert_eq!(state.revision(), receipt.revision);
        assert!(state.dirty_projects().contains(&P));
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
            .any(|(name, _, _)| name.ends_with("solve-error"))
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
    assert_eq!(name, "solve-result");
    assert_eq!(result["session"], session);
    assert_eq!(
        result["scope"],
        if target == F { "factory" } else { "universe" }
    );
    let typed: metatorio_runtime::ScopedSolution = serde_json::from_value(result.clone()).unwrap();
    assert_eq!(typed.scope_key(), (P, target));
    assert_eq!(typed.revision(), receipt.revision);
    assert_eq!(
        *result,
        serde_json::to_value(crate::events::SolutionEvent {
            session,
            result: typed
        })
        .unwrap()
    );
    assert!(
        serde_json::to_value(&receipt)
            .unwrap()
            .get("universe_solve")
            .is_none()
    );
    let result = &result["result"];
    assert_eq!(result["project"], P.0);
    assert_eq!(result["revision"], receipt.revision);
    assert!(
        result["report"]["plan"]["candidates_used"]
            .as_u64()
            .unwrap()
            > 0
    );
    if target == F {
        assert_eq!(result["factory"], 3);
    } else {
        assert_eq!(result["universe"], 3);
    }
    let solved = &result["status"];
    assert_eq!(solved["status"], "solved");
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
