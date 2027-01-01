//! Exercise the actual Factorio service and installed Lua adapter jointly.
use super::*;
use metatorio_factorio_host::app::exchange::{Input, analyze, parse_ports};
use metatorio_factorio_model::{FactoryId, ProjectId};
use metatorio_factorio_project::{AppMessage, ScopeAction};
const PROJECT: ProjectId = ProjectId(1);
const FACTORY: FactoryId = FactoryId(2);
const MODEL: &str = "line-exchange";
const DOCUMENT: &str = include_str!("../../../../example/extensions/line-exchange/line.json");
const PORTS: &str = include_str!("../../../../example/extensions/line-exchange/ports.json");

use metatorio_factorio_host::app;

fn fixture(extensions: Option<Extensions>) -> FactoryTools {
    let dir =
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../example/extensions/line-exchange");
    let extensions = extensions.unwrap_or_else(|| {
        metatorio_bundle::BUNDLED
            .with_lua([dir.join("adapter.json")])
            .unwrap()
    });
    with_factory(FactorioEditor::with_extensions(extensions).unwrap())
}

fn with_factory(state: FactorioEditor) -> FactoryTools {
    let mcp = FactoryTools::new(Arc::new(state));
    let dir =
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../example/extensions/line-exchange");
    {
        let mut runtime = mcp.host.test_runtime().lock().unwrap();
        let (id, store) =
            app::load_context_dump_with(&dir.join("dump.json"), None, runtime.catalog_passes())
                .unwrap();
        runtime.install_context(id.clone(), store).unwrap();
        runtime.set_active_context(Some(id));
        runtime
            .load_document_file(dir.join("factory.metatorio"))
            .unwrap();
    }
    mcp
}

fn input() -> Input {
    Input::parse(MODEL.into(), DOCUMENT.into(), PORTS, None, false).unwrap()
}

#[tokio::test]
async fn port_paging_keeps_units_and_costs_and_freezing_removes_the_script_dependency() {
    let mcp = fixture(None);
    let state = mcp.host.as_ref();
    let (before, guard) = {
        let r = state.test_runtime().lock().unwrap();
        (r.state().read_snapshot(), r.edit_guard(PROJECT).unwrap())
    };
    let preview = evaluate_activity_catalog(
        state.activities(),
        "inspect".into(),
        DOCUMENT.into(),
        ActivityRequest::Preview,
        MODEL.into(),
    )
    .await
    .unwrap();
    let mut live = input();
    live.expected_revision = Some(preview.revision().to_owned());
    let args_for = |offset: usize, limit: usize| {
        json!({
            "run_id":"joined", "project":PROJECT, "factory":FACTORY,
            "input":live,"expected":guard,"offset":offset,"limit":limit
        })
    };
    let second = payload(call(&mcp.server, "analyze_exchange", args_for(1, 1)).await);
    assert_eq!(second["exchange"]["row_units"], json!(["W"]));
    assert_eq!(second["exchange"]["activity_units"], json!([]));
    assert_eq!(second["exchange"]["report"]["rows"][0]["id"], "power");
    assert_eq!(second["exchange"]["report"]["ports"][0]["amount"], 48.);
    assert_eq!(second["exchange"]["report"]["cost"], 58.);
    assert_eq!(second["page"]["totals"]["rows"], 4);
    let full = payload(call(&mcp.server, "analyze_exchange", args_for(0, 50)).await);
    let direct = analyze(
        state,
        "desktop".into(),
        PROJECT,
        FACTORY,
        live,
        Some(guard.clone()),
    )
    .await
    .unwrap();
    assert_eq!(full["exchange"], serde_json::to_value(&direct).unwrap());
    assert_eq!(direct.report.mechanics[0].amount, 4.);
    assert_eq!(direct.report.activities[0].amount, 6.);
    let mut frozen = input();
    frozen.loader = "catalog".into();
    frozen.json = serde_json::to_string(&preview.frozen_catalog().unwrap()).unwrap();
    frozen.expected_revision = Some(direct.revision.clone());
    let broken = with_factory(test_client::configured_host(
        Err("missing manifest".into()),
        &[],
    ));
    let err = analyze(
        broken.host.as_ref(),
        "unavailable".into(),
        PROJECT,
        FACTORY,
        input(),
        None,
    )
    .await
    .unwrap_err();
    assert!(err.contains("missing manifest"));
    let unloaded = fixture(Some(metatorio_bundle::BUNDLED.install().unwrap()));
    for guest in [&unloaded, &broken] {
        let copy: Input = serde_json::from_value(serde_json::to_value(&frozen).unwrap()).unwrap();
        let replay = analyze(
            guest.host.as_ref(),
            "replay".into(),
            PROJECT,
            FACTORY,
            copy,
            None,
        )
        .await
        .unwrap();
        assert_eq!(replay.revision, direct.revision);
        assert_eq!(
            serde_json::to_value(&direct.report).unwrap(),
            serde_json::to_value(&replay.report).unwrap()
        );
    }
    let r = state.test_runtime().lock().unwrap();
    assert_eq!(
        r.state().read_snapshot().export_document(),
        before.export_document()
    );
    assert_eq!(r.edit_guard(PROJECT).unwrap(), guard);
}

#[tokio::test]
async fn unit_and_approximation_errors_cannot_be_covered_by_explicit_port_names() {
    let mcp = fixture(None);
    let state = mcp.host.as_ref();
    let raw = evaluate_activity_catalog(
        state.activities(),
        "preview".into(),
        DOCUMENT.into(),
        ActivityRequest::Preview,
        MODEL.into(),
    )
    .await
    .unwrap();
    let catalog = serde_json::to_value(raw.frozen_catalog().unwrap()).unwrap();
    let mut ports = parse_ports(PORTS).unwrap();
    ports[0].row = "nonexistent".into();
    let mut bad = input();
    bad.ports = ports;
    assert!(
        analyze(state, "run".into(), PROJECT, FACTORY, bad, None)
            .await
            .unwrap_err()
            .contains("nonexistent")
    );
    for (path, value, message) in [
        ("/model/cost_unit", "credits", "factory-cost"),
        ("/rows/1/unit", "MW", "W"),
        (
            "/model/fidelity",
            "approximate",
            "approximation-not-authorized",
        ),
        ("/model/fidelity", "unsupported", "unsupported-model"),
    ] {
        let mut c = catalog.clone();
        *c.pointer_mut(path).unwrap() = json!(value);
        let mut i = input();
        i.loader = "catalog".into();
        i.json = c.to_string();
        let error = analyze(state, "run".into(), PROJECT, FACTORY, i, None)
            .await
            .unwrap_err();
        assert!(error.contains(message), "{error}");
    }
    let mut changed = input();
    changed.json = DOCUMENT.replace("\"capacity\": 12", "\"capacity\": 8");
    changed.expected_revision = Some(raw.revision().to_owned());
    let err = analyze(state, "run".into(), PROJECT, FACTORY, changed, None)
        .await
        .unwrap_err();
    assert!(err.contains("stale-preview"), "{err}");
}

#[tokio::test]
async fn edited_then_restored_data_cannot_publish_a_late_joint_report() {
    use ecs_app::{App, order::Node};
    use metatorio_activity_io::{
        Catalog,
        loaders::{self, Loader, Loaders},
    };
    use std::{sync::Mutex, time::Duration};
    let mut plugins = App::new()
        .add(loaders::install)
        .add(metatorio_runtime::factorio::install_game);
    let (begin, mut waiting) = tokio::sync::mpsc::unbounded_channel();
    let (continue_tx, release) = std::sync::mpsc::channel();
    let release = Mutex::new(release);
    let timeout = Duration::from_secs(30);
    plugins.provide::<Loaders>(Node::new(
        "gate",
        Loader::new("gate", "delay before assembly", move |text| {
            begin.send(()).unwrap();
            release.lock().unwrap().recv_timeout(timeout).unwrap();
            Ok(serde_json::from_str::<Catalog>(text).unwrap())
        }),
    ));
    let host = fixture(Some(Extensions::assemble(plugins).unwrap())).host;
    let mcp = fixture(None);
    let preview = evaluate_activity_catalog(
        mcp.host.activities(),
        "p".into(),
        DOCUMENT.into(),
        ActivityRequest::Preview,
        MODEL.into(),
    )
    .await
    .unwrap();
    let guard = host.read(|r| r.edit_guard(PROJECT).unwrap()).unwrap();
    let execute = |expected| {
        let mut work = input();
        work.json = serde_json::to_string(&preview.frozen_catalog().unwrap()).unwrap();
        work.loader = "gate".into();
        let worker = host.clone();
        tokio::spawn(async move {
            analyze(
                worker.as_ref(),
                "pause".into(),
                PROJECT,
                FACTORY,
                work,
                expected,
            )
            .await
        })
    };
    let task = execute(Some(guard.clone()));
    tokio::time::timeout(timeout, waiting.recv())
        .await
        .unwrap()
        .unwrap();
    {
        let mut runtime = host.test_runtime().lock().unwrap();
        let before = runtime.state().read_snapshot();
        runtime
            .dispatch(AppMessage::edit(
                PROJECT,
                FACTORY,
                ScopeAction::SetStrictSink { strict: false },
            ))
            .unwrap();
        runtime
            .dispatch(AppMessage::History {
                project: None,
                action: metatorio_factorio_project::HistoryAction::Undo,
            })
            .unwrap();
        assert_eq!(
            runtime.state().read_snapshot().export_document(),
            before.export_document()
        );
    }
    continue_tx.send(()).unwrap();
    assert!(task.await.unwrap().unwrap_err().contains("过期"));
    assert!(
        execute(Some(guard))
            .await
            .unwrap()
            .unwrap_err()
            .contains("已更改")
    );
    let task = execute(None);
    tokio::time::timeout(timeout, waiting.recv())
        .await
        .unwrap()
        .unwrap();
    app::cancel_analysis(host.as_ref(), "pause").unwrap();
    continue_tx.send(()).unwrap();
    assert!(task.await.unwrap().unwrap_err().contains("取消"));
}
