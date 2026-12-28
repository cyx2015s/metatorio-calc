//! Call the actual MCP handlers with isolated provider lists. No listener,
//! application directory, ambient adapter configuration or project is needed.
use super::super::{MetatorioMcp, Parameters};
use super::*;
use crate::extensions::Extensions;
use crate::host::Host;
use metatorio_game_mcp::GameTools;
use std::{path::PathBuf, sync::Arc};

mod exchange;

const MILL: &str = "twin-mill";
const ORDER: &str = include_str!("../../../../../example/extensions/twin-mill/order.json");

struct MemoryHost(AppState);
impl Host for MemoryHost {
    fn state(&self) -> &AppState {
        &self.0
    }
    fn app_data_dir(&self) -> PathBuf {
        panic!("activity RPC touched an application directory")
    }
    fn emit(&self, name: &str, _: Value) {
        panic!("unexpected event {name}")
    }
}

fn handler(extensions: Extensions) -> MetatorioMcp {
    MetatorioMcp::for_tests(Arc::new(MemoryHost(AppState::with_extensions(extensions))))
}

fn mill() -> MetatorioMcp {
    let adapter = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../example/extensions/twin-mill/adapter.json");
    handler(metatorio_bundle::BUNDLED.with_lua([adapter]).unwrap())
}

fn args<T: serde::de::DeserializeOwned>(value: Value) -> Parameters<T> {
    Parameters(serde_json::from_value(value).unwrap())
}

fn payload(result: Result<CallToolResult, McpError>) -> Value {
    let result = result.unwrap();
    assert_ne!(result.is_error, Some(true));
    result.structured_content.unwrap()
}

fn full(allow: bool) -> Value {
    json!({"full":{"allow_approximate":allow}})
}

async fn run(
    mcp: &MetatorioMcp,
    document: &str,
    request: Value,
) -> Result<CallToolResult, McpError> {
    mcp.evaluate_activity_catalog(args(json!({
        "loader":MILL, "json":document, "request":request, "run_id":"mill"
    })))
    .await
}

#[test]
fn tool_schema_matches_the_document_and_named_approval_boundary() {
    let tools = MetatorioMcp::base_tool_router().list_all();
    for name in [
        "activity_loaders",
        "configure_activity",
        "evaluate_activity_catalog",
        "analyze_exchange",
        "pack_activity_project",
        "inspect_activity_project",
    ] {
        assert!(tools.iter().any(|t| t.name == name), "{name}");
    }
    let query = json!({"loader":MILL, "json":ORDER, "run_id":"q", "request":"preview"});
    let mut invalid = query.clone();
    invalid["json"] = json!({"schema":1});
    assert!(serde_json::from_value::<Evaluate>(invalid).is_err());
    for key in ["script", "path", "manifest"] {
        let mut invalid = query.clone();
        invalid[key] = json!("mill.lua");
        assert!(
            serde_json::from_value::<Evaluate>(invalid).is_err(),
            "{key}"
        );
    }
    for request in [
        json!({"full":[null,true]}),
        json!({"full":{"allow_approximate":true,"solver":"rust-based"}}),
        json!({"full":{"allow_approximate":false,"path":"adapter.json"}}),
        json!({"column-generation":{}}),
    ] {
        let mut invalid = query.clone();
        invalid["request"] = request;
        assert!(serde_json::from_value::<Evaluate>(invalid).is_err());
    }
    for bad in [
        json!(["/water_mB_s", "30"]),
        json!({"id":"/water_mB_s","value":30}),
    ] {
        assert!(
            serde_json::from_value::<Configure>(json!({
                "loader":MILL, "json":ORDER, "run_id":"q", "changes":[bad]
            }))
            .is_err()
        );
    }
}

#[tokio::test]
async fn installed_mill_rewires_a_private_document_with_a_complete_export() {
    let mcp = mill();
    let listed = payload(mcp.activity_loaders(args(json!({}))).await);
    let loaders = listed["loaders"].as_array().unwrap();
    assert!(loaders.iter().all(|item| item.get("example").is_none()));
    let mill = loaders.iter().find(|item| item["id"] == MILL).unwrap();
    assert!(mill["example_label"].is_string());
    assert_eq!(mill["editable"], true);
    let selected = payload(mcp.activity_loaders(args(json!({"loader":MILL}))).await);
    let source = selected["loaders"][0]["example"]["document"]
        .as_str()
        .unwrap();
    assert_eq!(source, ORDER);

    let fields = payload(
        mcp.configure_activity(args(json!({
            "loader":MILL, "json":source, "run_id":"fields", "limit":1, "offset":3
        })))
        .await,
    );
    assert_eq!(
        fields["configuration"]["fields"][0]["id"],
        "/mills/wet/grid"
    );
    assert_eq!(fields["page"]["omitted"]["fields"], 4);
    assert!(fields["configuration"]["document"].is_null());

    let changed = payload(
        mcp.configure_activity(args(json!({
            "loader":MILL, "json":source, "run_id":"edit",
            "changes":[{"id":"/mills/wet/grid","value":"blue"}]
        })))
        .await,
    );
    let edited = changed["configuration"]["document"].as_str().unwrap();
    let preview = payload(run(&mcp, edited, json!("preview")).await);
    assert_eq!(preview["report"], changed["configuration"]["preview"]);
    let page = payload(
        mcp.evaluate_activity_catalog(args(json!({
            "loader":MILL, "json":edited, "request":"preview", "run_id":"page", "offset":2,"limit":1
        })))
        .await,
    );
    assert_eq!(page["page"]["totals"], json!({"rows":5,"activities":3}));
    assert_eq!(page["page"]["omitted"], json!({"rows":4,"activities":2}));
    assert_eq!(page["page"]["truncated"], json!(["rows", "activities"]));
    assert!(page["page"]["hint"].is_string());
    let wet = &page["report"]["activities"][0];
    assert_eq!(wet, &preview["report"]["activities"][2]);
    assert_eq!(wet["terms"].as_array().unwrap().len(), 4);

    // Dry x + 2*wet y = 12, 10y <= 50. The red grid x + 4y <= 18
    // first caps y at 3. Rewiring permits y = 5. Cost = 12 + 2x + 2y.
    for (document, cost) in [(source, 30.), (edited, 26.)] {
        let mut modes = vec![full(false)];
        if metatorio_solver::LpSolver::Highs.is_available() {
            modes.push(json!({"column-generation":{"allow_approximate":false}}));
        }
        for mode in modes {
            let answer = payload(run(&mcp, document, mode).await);
            let report = &answer["report"];
            assert!((report["cost"].as_f64().unwrap() - cost).abs() < 1e-6);
            let export: Value =
                serde_json::from_str(report["export"]["json"].as_str().unwrap()).unwrap();
            assert_eq!(export["points"], report["cost"]);
            assert_eq!(export["notes"]["batches"], json!([]));
            assert_eq!(export["machines"].as_array().unwrap().len(), 2);
        }
    }
    let runtime = mcp.host.state().runtime.lock().unwrap();
    assert_eq!(runtime.state().project_rows().len(), 0);
    assert!(!runtime.state().history_status().can_undo);
}

#[tokio::test]
async fn consent_and_loader_selection_stay_explicit() {
    let plain = handler(metatorio_bundle::BUNDLED.install().unwrap());
    let error = plain
        .activity_loaders(args(json!({"loader":MILL})))
        .await
        .unwrap_err();
    assert!(error.message.contains("unknown-loader"));
    // A valid catalog would succeed if an uninstalled loader silently fell back.
    let default = payload(
        plain
            .activity_loaders(args(json!({"loader":"catalog"})))
            .await,
    );
    let json = default["loaders"][0]["example"]["document"]
        .as_str()
        .unwrap();
    let error = run(&plain, json, json!("preview")).await.unwrap_err();
    assert!(error.message.contains("unknown-loader"));
    let mcp = mill();
    let order = ORDER.replace("once", "recover");
    let preview = payload(run(&mcp, &order, json!("preview")).await);
    assert_eq!(preview["report"]["model"]["fidelity"], "approximate");
    let denied = run(&mcp, &order, full(false)).await.unwrap_err();
    assert!(denied.message.contains("approximation-not-authorized"));
    let approved = payload(run(&mcp, &order, full(true)).await);
    assert_eq!(approved["report"]["model"], preview["report"]["model"]);
    let unsupported = run(&mcp, &ORDER.replace("once", "batch"), full(true))
        .await
        .unwrap_err();
    assert!(unsupported.message.contains("unsupported-model"));
    assert!(unsupported.message.contains("初始库存"));
    let duplicate = ORDER.replace("\"schema\": 1", "\"schema\": 0, \"schema\": 1");
    assert!(run(&mcp, &duplicate, json!("preview")).await.is_err());
}

#[tokio::test]
async fn cancellation_targets_the_mcp_job_and_never_a_desktop_operation() {
    use crate::activities::{
        Failure,
        loaders::{Loader, Loaders},
    };
    use ecs_app::{App, order::Node};
    use std::{sync::Mutex, time::Duration};
    let (started, mut wait) = tokio::sync::mpsc::unbounded_channel();
    let (release, wait_for_release) = std::sync::mpsc::channel();
    let wait_for_release = Mutex::new(wait_for_release);
    let timeout = Duration::from_secs(30);
    let mut assembly = App::new().add(metatorio_bundle::bundled_catalog);
    assembly.provide::<Loaders>(Node::new(
        "gate",
        Loader::new("gate", "wait for cancellation", move |_| {
            started.send(()).unwrap();
            wait_for_release
                .lock()
                .unwrap()
                .recv_timeout(timeout)
                .unwrap();
            Err(Failure::invalid("released before cancellation"))
        }),
    ));
    let mcp = handler(Extensions::assemble(assembly).unwrap());
    let worker = mcp.clone();
    let task = tokio::spawn(async move {
        worker
            .evaluate_activity_catalog(args(json!({
                "loader":"gate","json":"{}","request":"preview","run_id":"shared"
            })))
            .await
    });
    tokio::time::timeout(timeout, wait.recv())
        .await
        .unwrap()
        .unwrap();
    let catalog = payload(
        mcp.activity_loaders(args(json!({"loader":"catalog"})))
            .await,
    );
    let document = catalog["loaders"][0]["example"]["document"]
        .as_str()
        .unwrap();
    app::evaluate_activity_catalog(
        mcp.host.state(),
        "shared".into(),
        document.into(),
        ActivityRequest::Preview,
        "catalog".into(),
    )
    .await
    .unwrap();
    let busy = mcp
        .evaluate_activity_catalog(args(json!({
            "loader":"catalog","json":document,"request":"preview","run_id":"shared"
        })))
        .await
        .unwrap_err();
    assert!(busy.message.contains("重复"));
    payload(mcp.cancel_analysis(args(json!({"run_id":"shared"}))).await);
    release.send(()).unwrap();
    let cancelled = task.await.unwrap().unwrap_err();
    assert!(cancelled.message.contains("已取消"), "{cancelled:?}");
}

#[tokio::test]
async fn paging_and_solving_can_be_bound_to_the_reviewed_model() {
    let mcp = mill();
    let query = |source: &str, request: Value, revision: Option<&str>, offset: usize| {
        args(
            json!({"loader":MILL,"json":source,"request":request, "run_id":"bound",
            "offset":offset,"limit":1,"expected_revision":revision}),
        )
    };
    let first = payload(
        mcp.evaluate_activity_catalog(query(ORDER, json!("preview"), None, 0))
            .await,
    );
    let revision = first["report"]["revision"].as_str().unwrap();
    let next = payload(
        mcp.evaluate_activity_catalog(query(ORDER, json!("preview"), Some(revision), 1))
            .await,
    );
    assert_eq!(next["report"]["revision"], revision);
    assert_ne!(next["report"]["activities"], first["report"]["activities"]);
    let mut changed: Value = serde_json::from_str(ORDER).unwrap();
    changed["mills"]["wet"]["grid"] = json!("blue");
    for mode in [json!("preview"), full(true)] {
        let failed = mcp
            .evaluate_activity_catalog(query(&changed.to_string(), mode, Some(revision), 1))
            .await
            .unwrap_err();
        assert!(failed.message.contains("stale-preview"));
    }
}

#[tokio::test]
async fn custom_text_survives_field_edits_and_recovery_in_a_different_host() {
    use crate::activities::{
        Failure,
        editor::Editor,
        loaders::{self, Adapter, Loader},
    };
    use ecs_app::App;

    fn price(input: &str) -> Result<f64, Failure> {
        input
            .strip_prefix("报价\t")
            .and_then(|s| s.trim_end().parse().ok())
            .ok_or_else(|| Failure::invalid("expected a tab-separated quote"))
    }
    let editor = Editor::with_writer(
        |input, fields| {
            let mut cost = price(input)?;
            fields.number("price", "Quote", "credits/t", &mut cost)?;
            Ok(cost)
        },
        |cost| Ok(format!("报价\t{cost}\r\n")),
    );
    let loader = Loader::new("Quotes", "Text order", |input| {
        let model = json!({
            "version": 1,
            "model": {"id":"quotes","cost_unit":"credits/hour","fidelity":"exact","assumptions":[]},
            "rows": [{"id":"demand","unit":"t/hour","bound":{"equal":1}}],
            "activities": [{
                "id":"purchase","unit":"t/hour","cost":price(input)?,
                "terms":[{"row":"demand","rate":1}]
            }]
        });
        Ok(serde_json::from_str(&model.to_string()).unwrap())
    })
    .with_revision(&["quote/1"]);
    let mut plugins = App::new().add(loaders::install);
    plugins.provide::<Adapter>(Adapter::new("quote", loader).with_editor(editor));
    let custom = handler(Extensions::assemble(plugins).unwrap());
    let edited = payload(
        custom
            .configure_activity(args(json!({
                "run_id":"edit","loader":"quote","json":"报价\t7",
                "changes":[{"id":"price","value":"8"}]
            })))
            .await,
    );
    let config = &edited["configuration"];
    assert_eq!(config["document"], "报价\t8\r\n");
    assert_eq!(config["preview"]["activities"][0]["cost"], 8.);
    let packed = payload(
        custom
            .pack_activity_project(args(json!({
                "run_id":"save","loader":"quote","document":config["document"],
                "expected_revision":config["preview"]["revision"]
            })))
            .await,
    );
    let offline = handler(metatorio_bundle::BUNDLED.install().unwrap());
    let read = payload(
        offline
            .inspect_activity_project(args(json!({
                "run_id":"read","json":packed["project"]
            })))
            .await,
    );
    assert_eq!(read["recovery"]["state"], "missing");
    assert_eq!(read["recovery"]["source"], "报价\t8\r\n");
    assert_eq!(read["recovery"]["revision"], config["preview"]["revision"]);
}

#[tokio::test]
async fn package_replays_all_columns_even_from_a_paged_preview_without_the_loader() {
    let mcp = mill();
    let p = payload(
        mcp.evaluate_activity_catalog(args(json!({
            "run_id":"review","loader":MILL,"json":ORDER,"request":"preview","limit":1
        })))
        .await,
    );
    let rev = &p["report"]["revision"];
    assert_eq!(p["report"]["activities"].as_array().unwrap().len(), 1);
    let pack = |r: &Value| {
        args(json!({
            "run_id":"save","loader":MILL,"document":ORDER,"expected_revision":r
        }))
    };
    assert!(
        mcp.pack_activity_project(pack(&json!("wrong")))
            .await
            .is_err()
    );
    let file = payload(mcp.pack_activity_project(pack(rev)).await);
    let offline = handler(metatorio_bundle::BUNDLED.install().unwrap());
    for (client, expected) in [(&mcp, "matching"), (&offline, "missing")] {
        let contents = payload(
            client
                .inspect_activity_project(args(json!({
                    "run_id":"inspect","json":file["project"]
                })))
                .await,
        );
        let doc = &contents["recovery"];
        assert_eq!(doc["state"], expected);
        assert_eq!(doc["revision"], *rev);
        assert_eq!(doc["source"], ORDER);
        let replay = payload(
            offline
                .evaluate_activity_catalog(args(json!({
                    "run_id":"replay","loader":"catalog","json":doc["catalog"],
                    "request":"preview","expected_revision":doc["revision"]
                })))
                .await,
        );
        assert_eq!(replay["report"]["revision"], *rev);
        assert!(replay["report"]["activities"].as_array().unwrap().len() > 1);
    }
    let broken = MetatorioMcp::for_tests(Arc::new(MemoryHost(AppState::from_assembly(Err(
        "broken plugin".into(),
    )))));
    let contents = payload(
        broken
            .inspect_activity_project(args(json!({
                "run_id":"rescue","json":file["project"]
            })))
            .await,
    );
    assert_eq!(contents["recovery"]["source"], ORDER);
    assert_eq!(contents["recovery"]["state"], "missing");
    let rescue = &contents["recovery"];
    let replay = payload(
        broken
            .evaluate_activity_catalog(args(json!({
                "run_id":"rescue-portable","loader":"catalog","json":rescue["catalog"],
                "request":"preview","expected_revision":rescue["revision"]
            })))
            .await,
    );
    assert_eq!(replay["report"]["revision"], *rev);
    let refused = broken
        .evaluate_activity_catalog(args(json!({
            "run_id":"rescue-mill","loader":MILL,"json":rescue["source"],"request":"preview"
        })))
        .await
        .unwrap_err();
    assert!(refused.message.contains("broken plugin"));
    assert!(
        serde_json::from_value::<Inspect>(json!({
            "run_id":"a","json":"{}","script":"malformed.lua"
        }))
        .is_err()
    );
}
