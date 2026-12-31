use super::*;
use crate::{activities::loaders, app, extensions::Extensions};
use ecs_app::{App, order::Node};
use metatorio_runtime::analysis::inspection::{Findings, Inspector, PointViewV1};
use metatorio_runtime::{AppDocument, RuntimeState, analysis::AnalysisRequest};
use std::sync::{Mutex, mpsc};

fn prototype() -> PrototypeStore {
    PrototypeStore::load(&json!({
        "item": {"se-arcosphere": {"stack_size":100}},
        "quality": {"normal":{"level":0}},
        "planet": {"nauvis":{}}
    }))
    .unwrap()
}

fn fixture(state: AppState) -> (MetatorioMcp, AnalysisRequest, AppDocument) {
    let item = json!({"Item":{"id":"se-arcosphere","quality":"normal"}});
    let doc = AppDocument::from_projects(
        serde_json::from_value(json!([{
            "id":1,"context_id":"asset","settings":{"all_accessible":true},
            "scopes":[{"factory":{"id":2,"settings":{"planet":"nauvis"},"strict_source":true,
                "targets":[{"id":3,"flow":item,"amount":2.}],
                "external_inputs":[{"id":4,"flow":item,"penalty":7.}]
            }}]
        }]))
        .unwrap(),
    );
    {
        let mut r = state.runtime.lock().unwrap();
        r.install_context("asset".into(), prototype()).unwrap();
        r.set_active_context(Some("asset".into()));
        r.replace_workspace(RuntimeState::new(doc.clone()).unwrap())
            .unwrap();
    }
    let request = serde_json::from_value(json!({
        "project":1,"scope":{"factory":2},"candidates":false,
        "query":{"frontier":{"x":{"supply":{"flow":item}},"y":"cost","budget":12,"tolerance":1e-6,"budgets":[]}}
    })).unwrap();
    (
        MetatorioMcp::for_tests(Arc::new(TestHost { state })),
        request,
        doc,
    )
}

#[tokio::test]
async fn desktop_and_mcp_agree_on_actual_deliveries_and_leave_the_project_untouched() {
    let (mcp, request, before) = fixture(AppState::default());
    let state = mcp.host.state();
    let report = app::analyze_factory(&mcp.host, "desktop".into(), request.clone())
        .await
        .unwrap();
    let args = Parameters(
        serde_json::from_value(json!({"run_id":"detail", "point":0, "request":request})).unwrap(),
    );
    let result = payload(mcp.analyze_factory(args).await.unwrap());
    assert_eq!(
        result["report"],
        serde_json::to_value(&report.report).unwrap()
    );
    let desktop = report.frontier_ticket.unwrap();
    assert!(app::inspect_frontier(state, "desktop", &desktop, 0).is_ok());
    let mixed = Parameters(
        serde_json::from_value(json!({
            "run_id":result["run_id"], "frontier_ticket":desktop, "index":0
        }))
        .unwrap(),
    );
    assert!(mcp.inspect_frontier(mixed).await.is_err());
    let point = &result["report"]["result"]["frontier"]["points"][0];
    assert_eq!(point["inspections"].as_array().unwrap().len(), 1);
    let inspection = &point["inspections"][0];
    assert_eq!(inspection["id"], "se:script-delivery-breakdown");
    assert_eq!(inspection["facts"][1]["label"], "se-arcosphere · normal");
    assert!((inspection["facts"][0]["value"].as_f64().unwrap() - 2.).abs() < 1e-6);
    assert_eq!(point["x"], inspection["facts"][1]["value"]);
    let args =
        Parameters(serde_json::from_value(json!({"run_id":"summary","request":request})).unwrap());
    let summary = payload(mcp.analyze_factory(args).await.unwrap());
    assert!(
        summary["report"]["result"]["frontier"]["points"][0]
            .get("inspections")
            .is_none()
    );
    let page = Parameters(
        serde_json::from_value(json!({
            "run_id":"summary", "frontier_ticket":summary["frontier_ticket"], "index":0
        }))
        .unwrap(),
    );
    let cached = payload(mcp.inspect_frontier(page).await.unwrap());
    assert_eq!(cached["point"], *point);
    assert_eq!(cached["frontier_ticket"], summary["frontier_ticket"]);
    assert_eq!(export_for_comparison(state), before);
}

#[tokio::test]
async fn an_evicted_frontier_cannot_confirm_another_clients_reused_task_name() {
    let (mcp, request, mut doc) = fixture(AppState::default());
    let state = mcp.host.state();
    let mut second = doc.projects[0].clone();
    second.id = ProjectId(11);
    let factory = second.factories_mut().next().unwrap();
    factory.id = FactoryId(12);
    factory.targets[0].amount = 5.;
    doc.projects.push(second);
    state
        .runtime
        .lock()
        .unwrap()
        .replace_workspace(RuntimeState::new(doc.clone()).unwrap())
        .unwrap();
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("second.metatorio");
    app::prepare_test_destination(&mcp.host, ProjectId(11), &path).await;
    let analyze = |id: &str, request: &AnalysisRequest| {
        Parameters(serde_json::from_value(json!({"run_id":id,"request":request})).unwrap())
    };
    let old = payload(
        mcp.analyze_factory(analyze("layout", &request))
            .await
            .unwrap(),
    );
    // Four unrelated previews evict the first one without changing either project.
    for id in ["a", "b", "c", "d"] {
        mcp.analyze_factory(analyze(id, &request)).await.unwrap();
    }
    let mut other = request;
    other.project = ProjectId(11);
    other.scope = FactoryId(12).into();
    let new = payload(
        mcp.analyze_factory(analyze("layout", &other))
            .await
            .unwrap(),
    );
    let choice = |answer: &Value| {
        json!({
            "run_id":answer["run_id"], "index":0, "frontier_ticket":answer["frontier_ticket"]
        })
    };
    assert_ne!(old["frontier_ticket"], new["frontier_ticket"]);
    assert!(
        serde_json::from_value::<FrontierSelection>(json!({"run_id":"layout","index":0})).is_err()
    );
    assert!(
        mcp.inspect_frontier(Parameters(serde_json::from_value(choice(&old)).unwrap()))
            .await
            .is_err()
    );
    let apply = |answer| Parameters(serde_json::from_value(choice(answer)).unwrap());
    assert!(mcp.apply_frontier(apply(&old)).await.is_err());
    assert_eq!(export_for_comparison(state), doc);
    assert!(!path.exists());

    // Rejecting an old confirmation must leave the second preview usable.
    assert_eq!(
        payload(mcp.apply_frontier(apply(&new)).await.unwrap())["changed"],
        true
    );
    let saved: AppDocument = serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap();
    assert_eq!(saved.projects[0].id, ProjectId(11));
    assert_eq!(
        saved.projects[0].factories().next().unwrap().budgets[0].max,
        Some(5.)
    );
    assert_eq!(export_for_comparison(state).projects[0], doc.projects[0]);
}

#[tokio::test]
async fn editing_a_linear_metric_does_not_redefine_the_installed_breakdown() {
    let (mcp, request, _) = fixture(AppState::default());
    let mut request = serde_json::to_value(request).unwrap();
    request["query"]["frontier"]["x"] = json!({"linear":{
        "version":1, "id":"se:script-deliveries", "label":"SE 脚本产物外供",
        "unit":"点/s", "assumptions":[],
        "terms":[{"measure":{"supply":{"Item":{"id":"se-arcosphere","quality":"normal"}}},"factor":2}]
    }});
    let args = Parameters(
        serde_json::from_value(json!({
            "run_id":"weighted", "point":0, "request":request
        }))
        .unwrap(),
    );
    let response = payload(mcp.analyze_factory(args).await.unwrap());
    let point = &response["report"]["result"]["frontier"]["points"][0];
    assert_eq!(point["x"], 4.);
    let detail = &point["inspections"][0];
    assert_eq!(detail["id"], "se:script-delivery-breakdown");
    assert!(detail["title"].as_str().unwrap().contains("内置"));
    assert_eq!(detail["facts"][0]["unit"], "件/s");
    assert_eq!(detail["facts"][0]["value"], 2.);
}

#[tokio::test]
async fn broken_external_loader_cannot_disable_factorio_inspectors() {
    let dir = tempfile::tempdir().unwrap();
    let missing = dir.path().join("missing.json");
    let twin = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../example/extensions/twin-mill/adapter.json");
    for (paths, reason) in [
        (vec![missing], "missing.json"),
        (vec![twin.clone(), twin], "twin-mill"),
    ] {
        let (mcp, request, before) = fixture(AppState::from_assembly(
            metatorio_bundle::BUNDLED.with_lua(paths),
        ));
        let state = mcp.host.state();
        assert!(app::activity_loaders(state).unwrap_err().contains(reason));
        let report = app::analyze_factory(&mcp.host, "isolated".into(), request)
            .await
            .unwrap()
            .report;
        let metatorio_runtime::analysis::AnalysisResult::Frontier(frontier) = &report.result else {
            panic!("expected frontier")
        };
        assert_eq!(
            frontier.points[0].inspections[0].id,
            "se:script-delivery-breakdown"
        );
        assert_eq!(export_for_comparison(state), before);
    }
}

struct Gate {
    entered: Mutex<Option<tokio::sync::oneshot::Sender<()>>>,
    resume: Mutex<mpsc::Receiver<()>>,
}

impl Inspector for Gate {
    fn inspect(&self, _: &PointViewV1<'_>) -> Result<Option<Findings>, String> {
        if let Some(send) = self.entered.lock().unwrap().take() {
            send.send(()).unwrap();
            self.resume
                .lock()
                .unwrap()
                .recv_timeout(Duration::from_secs(20))
                .unwrap();
        }
        Ok(None)
    }
}

#[tokio::test]
async fn a_slow_inspector_holds_no_host_lock_and_cannot_publish_stale_or_cancelled_results() {
    for cancel in [false, true] {
        let (send, entered) = tokio::sync::oneshot::channel();
        let (resume, rx) = mpsc::channel();
        let gate = Gate {
            entered: Mutex::new(Some(send)),
            resume: Mutex::new(rx),
        };
        let mut plugins = App::new()
            .add(loaders::install)
            .add(metatorio_runtime::factorio::install_game);
        plugins.provide::<dyn Inspector>(Node::new("test:gate", Box::new(gate)));
        let (mcp, request, before) = fixture(AppState::with_extensions(
            Extensions::assemble(plugins).unwrap(),
        ));
        let state = mcp.host.state();
        let worker = mcp.host.clone();
        let first = request.clone();
        let job =
            tokio::spawn(async move { app::analyze_factory(&worker, "slow".into(), first).await });
        tokio::time::timeout(Duration::from_secs(20), entered)
            .await
            .unwrap()
            .unwrap();
        if cancel {
            app::cancel_analysis(state, "slow").unwrap();
        } else {
            // Neither the document revision nor the cache key changes.
            state
                .runtime
                .try_lock()
                .unwrap()
                .install_context("asset".into(), prototype())
                .unwrap();
        }
        resume.send(()).unwrap();
        let error = job.await.unwrap().unwrap_err();
        assert!(
            error.contains(if cancel { "取消" } else { "过期" }),
            "{error}"
        );
        // Reusing the name proves no retained preview survived rejection.
        let ticket = app::analyze_factory(&mcp.host, "slow".into(), request)
            .await
            .unwrap()
            .frontier_ticket
            .unwrap();
        assert!(app::inspect_frontier(state, "slow", &ticket, 0).is_ok());
        assert_eq!(export_for_comparison(state), before);
    }
}

/// Set METATORIO_SE_CONTEXT to the installed context directory and
/// METATORIO_SE_RESULTS to the output of the space_exploration example.
/// This test never opens the user's project in the running app.
#[cfg(feature = "highs")]
#[tokio::test]
#[ignore = "requires a Space Exploration dump and the matching example output"]
async fn installed_se_script_deliveries_match_budgets_and_paginated_mcp() {
    use metatorio_runtime::analysis::{AnalysisQuery, AnalysisResult, AnalysisScope, Indicator};
    use std::{env, fs, path::PathBuf};
    let ctx = PathBuf::from(env::var_os("METATORIO_SE_CONTEXT").unwrap());
    let out = PathBuf::from(env::var_os("METATORIO_SE_RESULTS").unwrap());
    let read = |path| serde_json::from_slice::<Value>(&fs::read(path).unwrap()).unwrap();
    let id = read(ctx.join("context.json"))["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let prices = read(out.join("prices-3.json"));
    let charged = prices["result"]["recipe-loss"]["cost"].as_f64().unwrap();
    let state = AppState::default();
    let original = {
        let dump = read(ctx.join("data-raw-dump.json"));
        let mut rt = state.runtime.lock().unwrap();
        rt.install_context(id.clone(), PrototypeStore::load(&dump).unwrap())
            .unwrap();
        rt.load_document_file(out.join("script-inputs.metatorio"))
            .unwrap();
        rt.state().read_snapshot()
    };
    let project = original.project_rows().next().unwrap();
    assert_eq!(project.context_id(), Some(id.as_str()));
    let (factory_id, factory) = project.factories().next().unwrap();
    assert_eq!(factory.target_count(), 28);
    let request = AnalysisRequest {
        project: project.id(),
        scope: AnalysisScope::Factory(factory_id),
        candidates: false,
        query: AnalysisQuery::Frontier {
            x: Indicator::Cost,
            y: factory.budgets()[0].metric.clone(),
            budgets: factory.budgets().to_vec(),
            budget: 32,
            tolerance: 1e-6,
        },
    };
    let mcp = MetatorioMcp::for_tests(Arc::new(TestHost { state }));
    let desktop = app::analyze_factory(&mcp.host, "direct".into(), request.clone())
        .await
        .unwrap()
        .report;
    let AnalysisResult::Frontier(frontier) = &desktop.result else {
        unreachable!()
    };
    let point = &frontier.points[0];
    let totals = &point.inspections[1];
    assert_eq!(totals.id, "se:script-delivery-breakdown");
    let quantity = totals.facts[0].value;
    let items: f64 = totals.facts.iter().skip(1).map(|f| f.value).sum();
    assert!(quantity > 0.);
    for measured in [
        items,
        point.y,
        point.limits[0].value,
        point.limits[0].charge / 100.,
    ] {
        assert!(
            (measured - quantity).abs() < 1e-7,
            "{measured} vs {quantity}"
        );
    }
    assert!(
        (point.cost - charged).abs() < 1e-5,
        "{} vs {charged}",
        point.cost
    );
    let request = Parameters(
        serde_json::from_value(json!({
            "request":request,"run_id":"se","point":0,"limit":1
        }))
        .unwrap(),
    );
    let summary = payload(mcp.analyze_factory(request).await.unwrap());
    assert_eq!(
        summary["report"]["result"]["frontier"]["points"][0]["inspections"][0]["id"],
        "factory:equipment"
    );
    let page = Parameters(
        serde_json::from_value(json!({
            "run_id":"se","frontier_ticket":summary["frontier_ticket"],"index":0,"offset":1,"limit":1
        }))
        .unwrap(),
    );
    let result = payload(mcp.inspect_frontier(page).await.unwrap());
    assert_eq!(
        serde_json::to_value(totals).unwrap(),
        result["point"]["inspections"][0]
    );
    let same = app::inspect_frontier(
        mcp.host.state(),
        &analysis_job("se").unwrap(),
        summary["frontier_ticket"].as_str().unwrap(),
        0,
    )
    .unwrap();
    assert_eq!(
        serde_json::to_value(&same.inspections).unwrap(),
        serde_json::to_value(&point.inspections).unwrap()
    );
    assert_eq!(
        export_for_comparison(mcp.host.state()),
        original.export_document()
    );
    let mut published = desktop.clone();
    metatorio_bundle::BUNDLED
        .inspectors([se_exposure()])
        .unwrap()
        .inspect(AnalysisScope::Factory(factory_id), false, &mut published)
        .unwrap();
    let AnalysisResult::Frontier(scripted) = &published.result else {
        unreachable!()
    };
    assert_eq!(scripted.points.len(), frontier.points.len());
    for (p, original) in scripted.points.iter().zip(&frontier.points) {
        assert_eq!(p.cost, original.cost);
        let script = p.inspections.iter().find(|i| i.id == "se:supply-exposure");
        let native = p
            .inspections
            .iter()
            .find(|i| i.id == "se:script-delivery-breakdown");
        assert_eq!(native.is_some(), script.is_some());
        if let (Some(script), Some(native)) = (script, native) {
            let qty = native.facts[0].value;
            let max = native.facts[1..].iter().map(|f| f.value).fold(0., f64::max);
            assert_eq!(script.facts.len(), 4, "{:?}", script.notes);
            assert!((script.facts[0].value - qty).abs() < 1e-10);
            assert!((script.facts[3].value - 100. * max / qty).abs() < 1e-10);
            eprintln!(
                "Lua {:.9}/s purchased for {:.9}, largest share {:.5}%",
                qty, script.facts[1].value, script.facts[3].value
            );
        }
    }
    eprintln!(
        "SE {} activities, {} targets, {} points, cost {:.9}, script deliveries {:.9}, charge {:.9}",
        factory.len(),
        factory.target_count(),
        frontier.points.len(),
        point.cost,
        quantity,
        point.limits[0].charge
    );
}

fn se_exposure() -> std::path::PathBuf {
    std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../example/extensions/se-exposure.json")
}

#[tokio::test]
async fn a_script_can_inspect_only_the_actual_purchases_even_with_a_broken_loader() {
    let paths = [se_exposure()];
    let state = AppState::from_groups(
        metatorio_bundle::BUNDLED.loaders([se_exposure().with_file_name("missing.json")]),
        metatorio_bundle::BUNDLED
            .inspection_group_for(&metatorio_bundle::configured_games().unwrap(), &paths),
    );
    let (mcp, request, before) = fixture(state);
    assert!(app::activity_loaders(mcp.host.state()).is_err());
    let mut report = app::analyze_factory(&mcp.host, "scripted".into(), request.clone())
        .await
        .unwrap()
        .report;
    let args = Parameters(
        serde_json::from_value(json!({"run_id":"details", "point":0, "request":request})).unwrap(),
    );
    let result = payload(mcp.analyze_factory(args).await.unwrap());
    assert_eq!(result["report"], serde_json::to_value(&report).unwrap());
    let point = &result["report"]["result"]["frontier"]["points"][0];
    let script = &point["inspections"][1];
    assert_eq!(script["id"], "se:supply-exposure");
    assert_eq!(script["facts"][0]["value"], 2.);
    assert_eq!(script["facts"][1]["value"], 14.);
    assert_eq!(script["facts"][2]["value"], 1.);
    assert_eq!(script["facts"][3]["value"], 100.);
    assert!(script["notes"][0].as_str().unwrap().contains("本厂"));
    assert_eq!(export_for_comparison(mcp.host.state()), before);

    // A different snapshot has the same purchase across two sites plus
    // a much larger non-matching quality. Never infer that a shared item
    // implies a shared purchase or that cost is a unit price.
    use metatorio_core::{DualVar, Location};
    use metatorio_runtime::{
        UniverseId,
        analysis::{AnalysisResult, AnalysisScope},
    };
    let AnalysisResult::Frontier(frontier) = &mut report.result else {
        unreachable!()
    };
    let supplies = &mut frontier.points[0].supplies;
    assert_eq!(supplies.len(), 1);
    supplies[0].resource.location = Some(Location::Space);
    let mut planet = supplies[0].clone();
    planet.resource.location = Some(Location::Planet("orbital".into()));
    planet.amount = 6.;
    planet.cost = 3.;
    let mut rare = planet.clone();
    let item = planet.resource.flow.item_id().unwrap();
    rare.resource.flow = DualVar::item(IdWithQuality::new(&item.id, "rare"));
    rare.amount = 1000.;
    rare.cost = 1000.;
    supplies.extend([planet, rare]);
    metatorio_bundle::BUNDLED
        .inspectors(paths)
        .unwrap()
        .inspect(AnalysisScope::Universe(UniverseId(3)), false, &mut report)
        .unwrap();
    let AnalysisResult::Frontier(frontier) = &report.result else {
        unreachable!()
    };
    let script = &frontier.points[0].inspections[1];
    assert_eq!(
        script.facts.iter().map(|f| f.value).collect::<Vec<_>>(),
        [8., 17., 2., 75.]
    );
    assert!(script.notes[0].contains("星球 orbital"));
}

#[tokio::test]
async fn broken_or_duplicate_statistics_never_replace_the_solution_or_the_production_plugins() {
    use metatorio_runtime::analysis::AnalysisResult;
    let dir = tempfile::tempdir().unwrap();
    let broken = dir.path().join("test.json");
    std::fs::write(
        &broken,
        r#"{"api":1,"id":"stats","title":"Bad","script":"stats.lua"}"#,
    )
    .unwrap();
    std::fs::write(
        dir.path().join("stats.lua"),
        "local p,api=...;api.fact('discard',1,'s');error('deliberate')",
    )
    .unwrap();
    let shadow = dir.path().join("shadow.json");
    std::fs::write(
        &shadow,
        r#"{"api":1,"id":"factory:equipment","title":"Bad","script":"stats.lua"}"#,
    )
    .unwrap();
    let twin = se_exposure()
        .with_file_name("twin-mill")
        .join("adapter.json");
    for (paths, id, reason) in [
        (
            vec![se_exposure(), se_exposure()],
            "lua:configuration",
            "se:supply-exposure",
        ),
        (
            vec![se_exposure(), shadow],
            "lua:configuration",
            "factory:equipment",
        ),
        (
            vec![se_exposure(), dir.path().join("missing.json")],
            "lua:configuration",
            "missing.json",
        ),
        (
            vec![std::path::PathBuf::from("relative.json")],
            "lua:configuration",
            "绝对路径",
        ),
        (vec![broken, se_exposure()], "stats", "deliberate"),
    ] {
        let (mcp, request, before) = fixture(AppState::from_groups(
            metatorio_bundle::BUNDLED.loaders([&twin]),
            metatorio_bundle::BUNDLED
                .inspection_group_for(&metatorio_bundle::configured_games().unwrap(), &paths),
        ));
        let state = mcp.host.state();
        assert!(
            app::activity_loaders(state)
                .unwrap()
                .iter()
                .any(|p| p.id == "twin-mill")
        );
        let report = app::analyze_factory(&mcp.host, "fault".into(), request)
            .await
            .unwrap()
            .report;
        let AnalysisResult::Frontier(frontier) = &report.result else {
            unreachable!()
        };
        let point = &frontier.points[0];
        assert_eq!(point.cost, 14.);
        assert!(
            point
                .inspections
                .iter()
                .any(|i| i.id == "se:script-delivery-breakdown")
        );
        let error = point.inspections.iter().find(|i| i.id == id).unwrap();
        assert!(error.facts.is_empty());
        assert!(error.notes[0].contains(reason), "{:?}", error.notes);
        assert_eq!(
            point
                .inspections
                .iter()
                .any(|i| i.id == "se:supply-exposure"),
            id == "stats"
        );
        assert_eq!(export_for_comparison(state), before);
    }
}

#[tokio::test]
async fn mcp_discovers_inspection_fields_and_preserves_the_wire_text_on_a_guarded_write() {
    let (mcp, _, _) = fixture(AppState::default());
    let read = |params| mcp.get_planning_state(Parameters(serde_json::from_value(params).unwrap()));
    let before = payload(read(json!({"project":1})).await.unwrap());
    let key = "equipment.details@1";
    let catalog = before["inspection_catalog"].as_array().unwrap();
    let review = "review.include-disabled@1";
    for (k, default) in [(key, "false"), (review, "true")] {
        let mut items = catalog.iter().filter(|item| item["field"] == k);
        assert_eq!(items.next().unwrap()["default_json"], default);
        assert!(items.next().is_none());
    }
    assert!(before.get("inspection_settings").is_none());
    let initial = payload(
        read(json!({"project":1,"target":{"factory":2}}))
            .await
            .unwrap(),
    );
    assert_eq!(initial["effective"]["inspection_settings"][key], "false");
    let args = Parameters(serde_json::from_value(json!({
        "expected": before["edit_guard"],
        "message":{"scope":"inspection","action":{"project":1,"target":null,"field": key, "action":{"set":{"json":"true"}}}}
    })).unwrap());
    let _receipt = payload(mcp.dispatch(args).await.unwrap());
    let project = payload(read(json!({"project":1})).await.unwrap());
    assert_eq!(project["inspection_settings"][key], "true");
    let factory = payload(
        read(json!({"project":1, "target":{"factory":2}}))
            .await
            .unwrap(),
    );
    assert_eq!(factory["effective"]["inspection_settings"][key], "true");
    assert_eq!(factory["effective"]["inspection_settings"][review], "true");
    assert!(project["inspection_settings"].get(review).is_none());
    assert!(factory["scope"].get("inspection_settings").is_none());
    let next_page = payload(
        read(json!({"project":1,"limit":1,"offset":1}))
            .await
            .unwrap(),
    );
    assert_eq!(next_page["inspection_catalog"], json!([catalog[1]]));
    assert_eq!(next_page["inspection_settings"], json!({}));
    assert_eq!(
        next_page["page"]["totals"]["inspection_catalog"],
        catalog.len()
    );
    assert_eq!(next_page["page"]["totals"]["inspection_settings"], 1);
    for path in ["inspection_catalog", "inspection_settings"] {
        assert!(
            next_page["page"]["truncated"]
                .as_array()
                .unwrap()
                .iter()
                .any(|p| p == path)
        );
    }
}
