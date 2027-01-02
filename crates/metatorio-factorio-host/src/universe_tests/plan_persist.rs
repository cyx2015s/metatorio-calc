//! A plan commits to the World before autosave. An external writer can veto
//! the file replacement but cannot roll back or suppress the result.
use super::{AppDocument, Arc, ProjectId, app, checked, host, observe, scenario};
use metatorio_factorio_engine::SolveStatus;
use metatorio_factorio_model::{ExternalInput, FactoryId, FlowTarget};
use metatorio_factorio_project::{AppMessage, ScopeAction, SolveAction};
use metatorio_solver::LpSolver;

const P: ProjectId = ProjectId(1);
const F: FactoryId = FactoryId(2);
const U: FactoryId = FactoryId(3);

// Give the two factories matching target IDs and the same plate demand. Only
// the requested scope should acquire a production line or report a solve.
fn paired() -> AppDocument {
    let mut doc = scenario();
    let p = &mut doc.projects[0];
    p.settings.solver = LpSolver::Highs;
    let [f, u] = p.scopes.as_mut_slice() else {
        panic!("expected local and orbital tables")
    };
    f.settings.planet = Some("nauvis".into());
    for t in &u.targets {
        f.targets.push(FlowTarget {
            id: t.id,
            flow: t.flow.flow.clone().into(),
            amount: t.amount,
        });
    }
    for i in &u.external_inputs {
        f.external_inputs.push(ExternalInput {
            id: i.id,
            flow: i.flow.flow.clone().into(),
            penalty: i.penalty,
        });
    }
    doc
}

#[tokio::test]
async fn equal_row_ids_and_versions_keep_distinct_numeric_slots() {
    let mut doc = paired();
    let project = &mut doc.projects[0];
    let local = project.factories_mut().next().unwrap();
    local.strict_source = true;
    local.targets[0].flow = local.external_inputs[0].flow.clone();
    local.external_inputs[0].penalty = 3.;
    let remote = project.factories_mut().nth(1).unwrap();
    remote.strict_source = true;
    remote.targets[0].flow = remote.external_inputs[0].flow.clone();
    remote.external_inputs[0].penalty = 5.;

    let owner = host(doc);
    let state = &owner;
    let take = |target| {
        state
            .runtime
            .lock()
            .unwrap()
            .factory_task(P, target)
            .map_err(|e| e.to_string())
    };
    assert_eq!(
        take(F).unwrap().numerical_key(),
        take(U).unwrap().numerical_key()
    );
    for (target, expected) in [(F, 3.), (U, 5.)] {
        let event = app::solve_offlock(&owner, P, target).await.unwrap();
        assert_eq!(event.session, state.runtime.lock().unwrap().workspace_id());
        let solution = event.result;
        assert_eq!(solution.scope_key(), (P, target));
        assert!(
            matches!(solution.status, SolveStatus::Solved {cost, ..} if (cost - expected).abs() < 1e-9)
        );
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
        assert_eq!(cached.revision, revision);
    }
}

async fn assert_conflict_result(target: FactoryId) {
    let app = host(paired());
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("busy.metatorio");
    app::prepare_test_destination(&app, P, &path).await;
    let mut outside = scenario();
    outside.projects[0].name = "other editor".into();
    let bytes = serde_json::to_vec(&outside).unwrap();
    std::fs::write(&path, &bytes).unwrap();
    let (_error, errors) = observe(&app.events.command_error);
    let (_fail, failed) = observe(&app.events.solve_error);
    let (_solution, solved) = observe(&app.events.solution);
    let current = Arc::downgrade(&app);
    let published = Arc::new(std::sync::Mutex::new(Vec::new()));
    let notices = published.clone();
    let _watch = app.documents().changes.listen(move |notice| {
        if let Some(revision) = notice.revision {
            assert!(current.upgrade().unwrap().runtime.try_lock().is_ok());
            notices.lock().unwrap().push(revision);
        }
    });
    let guard = app.runtime.lock().unwrap().edit_guard(P).unwrap();
    let previous = guard.revision;
    let receipt = app::dispatch_edit(
        &app,
        Some(guard),
        AppMessage::edit(P, target, ScopeAction::Solve(SolveAction::AutoPlan)),
    )
    .await
    .unwrap();
    assert_eq!(published.lock().unwrap().as_slice(), &[receipt.revision]);
    assert_eq!(std::fs::read(&path).unwrap(), bytes);
    assert!(receipt.changed);
    assert_eq!(receipt.revision, previous + 1);
    {
        let runtime = app.runtime.lock().unwrap();
        let state = runtime.state();
        assert_eq!(state.revision(), receipt.revision);
        assert!(state.history_status().workspace.undo.is_some());
        assert!(state.is_modified(P));
        let written = state.read_scope(P, target).unwrap();
        assert!(written.strict_source() && !written.is_empty());
        let sibling = if target == F { U } else { F };
        let peer = state.read_scope(P, sibling).unwrap();
        assert!(!peer.strict_source() && peer.is_empty());
    }
    let errors = errors.try_recv().expect("report the failed autosave");
    assert!(
        errors
            .iter()
            .any(|d| d.message.contains("busy.metatorio") && d.message.contains("另存")),
        "{errors:?}"
    );
    assert!(failed.try_recv().is_err());
    let result = checked(&solved, receipt.revision, target);
    assert!(result.report.plan.unwrap().candidates_used > 0);
    let SolveStatus::Solved {
        mechanics, flows, ..
    } = result.status
    else {
        panic!("expected a published plan")
    };
    let runtime = app.runtime.lock().unwrap();
    let written = runtime.state().read_scope(P, target).unwrap();
    let site = Some(metatorio_core::Location::planet("nauvis"));
    assert!(mechanics.iter().any(|m| m.amount > 0.
        && m.location == site
        && written.rows().any(|r| r.enabled && m.mechanic == r.id)));
    assert!(flows.iter().any(|b| b.resource.location == site
        && b.resource.flow
            == metatorio_core::DualVar::item(metatorio_core::IdWithQuality::from("plate"))
        && (b.amount - 1.).abs() < 1e-9));
}

#[tokio::test]
async fn factory_plan_retains_its_result_after_save_conflict() {
    assert_conflict_result(F).await;
}

#[tokio::test]
async fn universe_plan_retains_its_result_after_save_conflict() {
    assert_conflict_result(U).await;
}
