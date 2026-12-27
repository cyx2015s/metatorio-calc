use super::*;
use metatorio_runtime::{AppMessage, ApplicationAction, FactoryAction, HistoryAction};

fn params<T: serde::de::DeserializeOwned>(json: Value) -> Parameters<T> {
    Parameters(serde_json::from_value(json).unwrap())
}

#[tokio::test]
async fn mcp_read_edit_retry_and_stale_undo_share_one_runtime_guard() {
    let _permit = GATE.acquire().await.unwrap();
    let mcp = handler(BASE);
    let host = &mcp.host;
    host.state().runtime.lock().unwrap().import_document_value(json!({
        "projects":[{"id":1,"context_id":"asset",
            "factories":[{"id":2,"mechanics":[
                {"id":3, "enabled":true,"mechanic":{"type":"solar","solar_panel":{"id":"solar-panel","quality":"normal"},
                    "accumulator":{"id":"accumulator","quality":"normal"}}}
            ]}],"universes":[{"id":4}]}]
    })).unwrap();
    let read = |request| mcp.get_planning_state(params(request));
    let project = payload(read(json!({"project":1})).await.unwrap());
    let guard = &project["edit_guard"];
    assert_eq!(guard["project"], 1);
    assert_eq!(guard["revision"], project["revision"]);
    assert!(guard["session"].is_string());
    assert!(guard["context_generation"].is_u64());
    for request in [
        json!({"project":1,"factory":2}),
        json!({"project":1,"factory":2,"mechanic":3,"recompute":true}),
        json!({"project":1,"universe":4,"recompute":true}),
    ] {
        let result = payload(read(request).await.unwrap());
        assert_eq!(result["edit_guard"], *guard);
    }
    let message = AppMessage::Factory {
        project: ProjectId(1),
        factory: FactoryId(2),
        action: FactoryAction::SetName {
            name: "first".into(),
        },
    };
    let edit = |id: &str, expected: &Value| {
        mcp.dispatch(params(json!({
            "message":message, "expected":expected, "request_id":id,
        })))
    };
    let receipt = payload(edit("one", guard).await.unwrap());
    assert_eq!(receipt["changed"], true);
    let retry = payload(edit("one", guard).await.unwrap());
    assert_eq!(retry["idempotent_replay"], true);
    assert_eq!(retry["revision"], receipt["revision"]);

    // A desktop undo restores the exact displayed values. No old handle
    // can reclaim that row or clear redo. A failed claim can be retried.
    crate::app::dispatch(host, AppMessage::History(HistoryAction::Undo))
        .await
        .unwrap();
    let before = host.state().runtime.lock().unwrap().state.clone();
    let conflict = edit("two", guard).await.unwrap_err();
    assert_eq!(conflict.data.unwrap()["code"], "stale-edit");
    assert_eq!(host.state().runtime.lock().unwrap().state, before);
    let current = payload(read(json!({"project":1,"factory":2})).await.unwrap());
    assert_eq!(
        payload(edit("two", &current["edit_guard"]).await.unwrap())["changed"],
        true
    );
}

#[test]
fn mixed_expansion_or_result_does_not_grant_a_new_edit_guard() {
    let guard = metatorio_runtime::EditGuard {
        session: "read".into(),
        project: ProjectId(1),
        revision: 8,
        context_generation: 12,
    };
    verify_solve_read(&guard, 8, Some(12)).unwrap();
    for (revision, game) in [(7, Some(12)), (8, None), (8, Some(11))] {
        assert_eq!(
            verify_solve_read(&guard, revision, game)
                .unwrap_err()
                .data
                .unwrap()["code"],
            "stale-read",
        );
    }
}

#[tokio::test]
async fn import_and_repeated_add_report_the_price_that_will_be_used() {
    let _permit = GATE.acquire().await.unwrap();
    let mcp = handler(BASE);
    let dir = tempfile::tempdir().unwrap();
    let source = dir.path().join("dups.metatorio");
    let doc=serde_json::from_value(json!({"projects":[{"id":1,"context_id":"asset","factories":[{"id":2,
        "external_inputs":[{"id":3,"flow":"Electricity","penalty":5},{"id":4,"flow":"Electricity","penalty":1}]
    }]}]})).unwrap();
    metatorio_runtime::write_document_file(&doc, &source).unwrap();
    let open = AppMessage::Application(ApplicationAction::OpenProject {
        path: source.to_string_lossy().into_owned(),
    });
    let result = payload(mcp.dispatch(params(json!({"message":open}))).await.unwrap());
    assert_eq!(result["diagnostics"][0]["code"], "merged-external-price");
    assert!(
        result["diagnostics"][0]["message"]
            .as_str()
            .unwrap()
            .contains("价格 1")
    );
    let read = payload(
        mcp.get_planning_state(params(json!({"project":1})))
            .await
            .unwrap(),
    );
    assert_eq!(
        read["import_notices"][0],
        result["diagnostics"][0]["message"]
    );
    let add = AppMessage::Factory {
        project: ProjectId(1),
        factory: FactoryId(2),
        action: FactoryAction::Flow(metatorio_runtime::FlowAction::AddToExternalInput {
            flow: metatorio_core::DualVar::Electricity,
            penalty: 9.0,
        }),
    };
    let receipt = payload(
        mcp.dispatch(params(json!({"message":add,"expected":read["edit_guard"]})))
            .await
            .unwrap(),
    );
    assert_eq!(receipt["changed"], false);
    assert_eq!(
        receipt["existing_external_input"],
        json!({"id":3,"penalty":1.0})
    );
    assert_eq!(receipt["revision"], read["revision"]);
}

#[cfg(feature = "highs")]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn price_conflict_precedes_all_writes_and_equal_quotes_coalesce() {
    let _permit = GATE.acquire().await.unwrap();
    let mcp = handler(BASE);
    let state = || mcp.host.state().runtime.lock().unwrap().state.clone();
    let before = state();
    let flow = json!({"Item":{"id":"iron-plate","quality":"normal"}});
    let mut request = json!({"targets":[{"item":"iron-plate","amount":1.0}],
        "request_id":"price-conflict",
        "external_inputs":[{"flow":flow,"penalty":0.1},{"flow":flow,"penalty":40.0}]});
    let error = mcp.auto_plan(params(request.clone())).await.unwrap_err();
    assert!(error.message.contains("冲突"), "{error:?}");
    assert_eq!(state(), before);
    request["external_inputs"][1]["penalty"] = json!(0.1);
    let ids = start(&mcp, request).await;
    assert_eq!(ids["applied"]["external_inputs"], 1);
    assert_eq!(
        ids["created"]["external_inputs"].as_array().unwrap().len(),
        1
    );
    let done = finish(&mcp, &ids).await;
    // The optimum buys the target directly. Its net local production is
    // zero, so the generic "produced by mechanics" assertion does not apply.
    let result: metatorio_runtime::SolveResult =
        serde_json::from_value(done["auto_plan"]["result"].clone()).unwrap();
    let SolveStatus::Solved { cost, .. } = result.status else {
        panic!("{done}")
    };
    assert!((cost - 0.1).abs() < 1e-9, "{cost}");
    let project = ProjectId(ids["project"].as_u64().unwrap());
    let factory = FactoryId(ids["factory"].as_u64().unwrap());
    let replay = mcp
        .host
        .state()
        .runtime
        .lock()
        .unwrap()
        .solve_factory(project, factory)
        .unwrap();
    assert!(matches!(replay.status, SolveStatus::Solved { cost, .. } if (cost-0.1).abs()<1e-9));
    assert_eq!(
        state()
            .read_scope(project, AnalysisScope::Factory(factory))
            .unwrap()
            .external_input_count(),
        1
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn late_configuration_failure_leaves_no_revision_or_undoable_ghost() {
    let _permit = GATE.acquire().await.unwrap();
    let mcp = handler(BASE);
    let state = || mcp.host.state().runtime.lock().unwrap().state.clone();
    let before = state();
    let request = json!({"targets":[{"item":"iron-plate","amount":2.0}],"request_id":"late-rollback","major_quality":"not-a-quality"});
    assert!(mcp.auto_plan(params(request)).await.is_err());
    let after = state();
    assert_eq!(after.revision, before.revision);
    assert_eq!(after, before);
}

#[cfg(feature = "highs")]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn undo_configuration_never_resurrects_an_intermediate_form() {
    let _permit = GATE.acquire().await.unwrap();
    let mcp = handler(BASE);
    let host = &mcp.host;
    let ids = start(
        &mcp,
        json!({
            "project_name":"published once", "targets":[{"item":"iron-plate","amount":1.0}],
            "external_inputs":[{"flow":"Electricity","penalty":0.0}]
        }),
    )
    .await;
    let done = finish(&mcp, &ids).await;
    assert_solved(&mcp, &ids, &done);
    let mut r = host.state().runtime.lock().unwrap();
    let complete = r.state.read_snapshot();
    let want = |snapshot: &metatorio_runtime::state::read::ReadSnapshot| {
        let p = snapshot.project_rows().next().unwrap();
        assert_eq!(p.id().0, ids["project"]);
        assert_eq!(p.factories().len(), 1);
        let (id, f) = p.factories().next().unwrap();
        assert_eq!(id.0, ids["factory"]);
        assert_eq!(f.target_id(0).unwrap().0, ids["created"]["targets"][0]);
        assert_eq!(
            f.external_input_id(0).unwrap().0,
            ids["created"]["external_inputs"][0]
        );
    };
    want(&complete);
    assert_eq!(
        r.state.revision, 2,
        "one configuration and one solver write-back"
    );
    r.state.undo().unwrap();
    want(&r.state.read_snapshot());
    r.state.undo().unwrap();
    assert_eq!(r.state.project_rows().len(), 0);
    assert!(!r.state.history_status().can_undo);
    r.state.redo().unwrap();
    want(&r.state.read_snapshot());
    r.state.redo().unwrap();
    assert_eq!(
        r.state.read_snapshot().export_document(),
        complete.export_document()
    );
}

#[tokio::test]
async fn per_factory_settings_and_effective_reads_share_the_same_document_and_guard() {
    let _permit = GATE.acquire().await.unwrap();
    let mcp = handler(BASE);
    let host = &mcp.host;
    host.state()
        .runtime
        .lock()
        .unwrap()
        .import_document_value(json!({"projects":[{
        "id":1,"context_id":"asset","factories":[{"id":2},{"id":3}],"universes":[{"id":4}]}]}))
        .unwrap();
    let read = |request| mcp.get_planning_state(params(request));
    let initial = payload(read(json!({"project":1,"factory":2})).await.unwrap());
    let set = |target, amount: f64, guard: &Value| {
        mcp.dispatch(params(json!({
            "message":{"scope":"settings","action":{"project":1,"target":target,
               "action":{"set":{"set-mining-productivity":{"productivity":amount}}}}},
            "expected":guard
        })))
    };
    let guard = &initial["edit_guard"];
    let normal = json!({"factory":2});
    let universe = json!({"universe":4});
    set(normal.clone(), 0.5, guard).await.unwrap();
    set(universe, 0.8, guard).await.unwrap();
    let stale = set(normal, 0.7, guard).await.unwrap_err();
    assert_eq!(stale.data.unwrap()["code"], "stale-edit");
    let parent = payload(read(json!({"project":1})).await.unwrap());
    assert_eq!(parent["settings"]["mining_productivity"], 0.0);
    assert_eq!(
        parent["universes"][0]["local_fields"],
        json!(["mining_productivity"])
    );
    assert_eq!(
        parent["factories"][0]["local_fields"],
        json!(["mining_productivity"])
    );
    for (request, cost) in [
        (json!({"project":1,"factory":2}), 0.5),
        (json!({"project":1,"factory":3}), 0.0),
        (json!({"project":1,"universe":4}), 0.8),
    ] {
        let value = payload(read(request).await.unwrap());
        assert_eq!(value["effective"]["settings"]["mining_productivity"], cost);
        assert_eq!(value["effective"]["planning"]["alternative_count"], 3);
        assert_eq!(value["edit_guard"], parent["edit_guard"]);
    }
}

#[tokio::test]
async fn machine_review_can_page_and_repair_unsolvable_projects_without_trusting_row_numbers() {
    let _permit = GATE.acquire().await.unwrap();
    let mcp = handler(BASE);
    let bad = json!({"type":"recipe",
        "machine":{"id":"stone-furnace","quality":"normal"},
        "recipe":{"id":"iron-gear-wheel","quality":"normal"}});
    mcp.host.state().runtime.lock().unwrap().import_document_value(json!({
        "projects":[{"id":1,"context_id":"asset",
            "factories":[{"id":2,"mechanics":[
                {"id":3,"enabled":true,"mechanic":bad},
                {"id":4,"enabled":true,"mechanic":bad},
                {"id":5,"enabled":false,"mechanic":bad}
            ]}],"universes":[{"id":6,"mechanics":[
                {"id":7,"enabled":true,"mechanic":{"type":"local","location":{"kind":"space"},"mechanic":bad}}
            ]}]}]
    })).unwrap();
    let read = |request| mcp.get_planning_state(params(request));
    for invalid in [
        json!({"check_machines":true}),
        json!({"project":1,"factory":2,"universe":6,"check_machines":true}),
        json!({"project":1,"factory":2,"recompute":true,"check_machines":true}),
        json!({"project":1,"factory":2,"mechanic":3,"check_machines":true}),
    ] {
        assert!(read(invalid).await.is_err());
    }
    let page = |offset| {
        read(json!({"project":1,"factory":2,"check_machines":true,"limit":1,"offset":offset}))
    };
    let first = payload(page(0).await.unwrap());
    let next = payload(page(1).await.unwrap());
    assert_eq!(first["issues"][0]["mechanic"], 3);
    assert_eq!(next["issues"][0]["mechanic"], 4);
    assert_eq!(first["page"]["totals"]["issues"], 2);
    assert_eq!(first["page"]["truncated"], json!(["issues"]));
    let guard = &first["edit_guard"];
    assert_eq!(guard, &next["edit_guard"]);
    let universe = payload(
        read(json!({"project":1,"universe":6,"check_machines":true}))
            .await
            .unwrap(),
    );
    assert_eq!(universe["issues"][0]["location"]["kind"], "space");
    let message = json!({"scope":"disable-incompatible","action":{
        "project":1,"target":first["target"],"mechanics":[3,4]
    }});
    assert!(
        mcp.dispatch(params(json!({"message":message})))
            .await
            .is_err()
    );
    let apply = |id| {
        mcp.dispatch(params(
            json!({"message":message,"expected":guard,"request_id":id}),
        ))
    };
    let result = payload(apply("repair").await.unwrap());
    assert_eq!(result["changed"], true);
    assert_eq!(
        payload(apply("repair").await.unwrap())["idempotent_replay"],
        true
    );
    assert_eq!(
        apply("stale").await.unwrap_err().data.unwrap()["code"],
        "stale-edit"
    );
    assert_eq!(payload(page(0).await.unwrap())["issues"], json!([]));
    // The universe did not change. Its own older view is still usable.
    let repaired = payload(
        mcp.dispatch(params(json!({
            "message":{"scope":"disable-incompatible","action":{
                "project":1, "target":universe["target"], "mechanics":[7]
            }},
            "expected":universe["edit_guard"]
        })))
        .await
        .unwrap(),
    );
    assert_eq!(repaired["changed"], true);
    crate::app::dispatch(&mcp.host, AppMessage::History(HistoryAction::Undo))
        .await
        .unwrap();
    let rt = mcp.host.state().runtime.lock().unwrap();
    let project = rt.state.read_project(ProjectId(1)).unwrap();
    let universe = project
        .scope(AnalysisScope::Universe(metatorio_runtime::UniverseId(6)))
        .unwrap();
    assert!(universe.row(0).enabled);
    let factory = project.scope(AnalysisScope::Factory(FactoryId(2))).unwrap();
    assert!((0..factory.len()).all(|i| !factory.row(i).enabled));
}
