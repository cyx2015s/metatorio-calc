//! Call the actual MCP handlers with isolated provider lists. No listener,
//! application directory, ambient adapter configuration or project is needed.
use super::*;
use crate::{extensions::Extensions, host::testing::memory};
use metatorio_activity_io::host::{ActivityHost, ActivityRequest, evaluate_activity_catalog};
use serde_json::{Value, json};
use std::path::PathBuf;
use test_client::call;

mod exchange;

const MILL: &str = "twin-mill";
const ORDER: &str = include_str!("../../../../example/extensions/twin-mill/order.json");

fn detached(extensions: Extensions) -> (GameServer, Arc<ActivityHost>) {
    let server = GameServer::new(extensions.games().clone());
    let host = Arc::new(ActivityHost::new(
        server.documents().tasks().clone(),
        Ok(extensions.into_loaders()),
    ));
    (server.with_activities(host.clone()).unwrap(), host)
}

fn mill() -> Extensions {
    let adapter = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../example/extensions/twin-mill/adapter.json");
    metatorio_bundle::BUNDLED.with_lua([adapter]).unwrap()
}

fn payload(result: Result<CallToolResult, McpError>) -> Value {
    let result = result.unwrap();
    assert_ne!(result.is_error, Some(true));
    result.structured_content.unwrap()
}

fn full(allow: bool) -> Value {
    json!({"full":{"allow_approximate":allow}})
}

async fn run(mcp: &GameServer, document: &str, request: Value) -> Result<CallToolResult, McpError> {
    call(
        mcp,
        "evaluate_activity_catalog",
        json!({
            "loader":MILL, "json":document, "request":request, "run_id":"mill"
        }),
    )
    .await
}

#[tokio::test]
async fn installed_mill_rewires_a_private_document_with_a_complete_export() {
    let mixed = FactoryTools::new(memory(FactorioEditor::with_extensions(mill()).unwrap()));
    let mcp = mixed.server.clone();
    let listed = payload(call(&mcp, "activity_loaders", json!({})).await);
    let loaders = listed["loaders"].as_array().unwrap();
    assert!(loaders.iter().all(|item| item.get("example").is_none()));
    let mill = loaders.iter().find(|item| item["id"] == MILL).unwrap();
    assert!(mill["example_label"].is_string());
    assert_eq!(mill["editable"], true);
    let selected = payload(call(&mcp, "activity_loaders", json!({"loader":MILL})).await);
    let source = selected["loaders"][0]["example"]["document"]
        .as_str()
        .unwrap();
    assert_eq!(source, ORDER);

    let fields = payload(
        call(
            &mcp,
            "configure_activity",
            json!({
                "loader":MILL, "json":source, "run_id":"fields", "limit":1, "offset":3
            }),
        )
        .await,
    );
    assert_eq!(
        fields["configuration"]["fields"][0]["id"],
        "/mills/wet/grid"
    );
    assert_eq!(fields["page"]["omitted"]["fields"], 4);
    assert!(fields["configuration"]["document"].is_null());

    let changed = payload(
        call(
            &mcp,
            "configure_activity",
            json!({
                "loader":MILL, "json":source, "run_id":"edit",
                "changes":[{"id":"/mills/wet/grid","value":"blue"}]
            }),
        )
        .await,
    );
    let edited = changed["configuration"]["document"].as_str().unwrap();
    let preview = payload(run(&mcp, edited, json!("preview")).await);
    assert_eq!(preview["report"], changed["configuration"]["preview"]);
    let page = payload(
        call(&mcp, "evaluate_activity_catalog", json!({
            "loader":MILL, "json":edited, "request":"preview", "run_id":"page", "offset":2,"limit":1
        }))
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
    let runtime = mixed.host.state().runtime.lock().unwrap();
    assert_eq!(runtime.state().project_rows().len(), 0);
    assert!(runtime.state().history_status().workspace.undo.is_none());
}

#[tokio::test]
async fn consent_and_loader_selection_stay_explicit() {
    let (plain, _) = detached(metatorio_bundle::BUNDLED.install().unwrap());
    assert!(plain.get_tool("activity_loaders").is_some());
    assert!(plain.get_tool("analyze_exchange").is_none());
    let error = call(&plain, "activity_loaders", json!({"loader":MILL}))
        .await
        .unwrap_err();
    assert!(error.message.contains("unknown-loader"));
    // A valid catalog would succeed if an uninstalled loader silently fell back.
    let default = payload(call(&plain, "activity_loaders", json!({"loader":"catalog"})).await);
    let json = default["loaders"][0]["example"]["document"]
        .as_str()
        .unwrap();
    let error = run(&plain, json, json!("preview")).await.unwrap_err();
    assert!(error.message.contains("unknown-loader"));
    let (mcp, _) = detached(mill());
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
    let (mcp, desktop) = detached(Extensions::assemble(assembly).unwrap());
    let worker = mcp.clone();
    let task = tokio::spawn(async move {
        call(
            &worker,
            "evaluate_activity_catalog",
            json!({
                "loader":"gate","json":"{}","request":"preview","run_id":"shared"
            }),
        )
        .await
    });
    tokio::time::timeout(timeout, wait.recv())
        .await
        .unwrap()
        .unwrap();
    let catalog = payload(call(&mcp, "activity_loaders", json!({"loader":"catalog"})).await);
    let document = catalog["loaders"][0]["example"]["document"]
        .as_str()
        .unwrap();
    evaluate_activity_catalog(
        &desktop,
        "shared".into(),
        document.into(),
        ActivityRequest::Preview,
        "catalog".into(),
    )
    .await
    .unwrap();
    let busy = call(
        &mcp,
        "evaluate_activity_catalog",
        json!({
            "loader":"catalog","json":document,"request":"preview","run_id":"shared"
        }),
    )
    .await
    .unwrap_err();
    assert!(busy.message.contains("重复"));
    payload(call(&mcp, "cancel_analysis", json!({"run_id":"shared"})).await);
    release.send(()).unwrap();
    let cancelled = task.await.unwrap().unwrap_err();
    assert!(cancelled.message.contains("已取消"), "{cancelled:?}");
}

#[tokio::test]
async fn paging_and_solving_can_be_bound_to_the_reviewed_model() {
    let (mcp, _) = detached(mill());
    let query = |source: &str, request: Value, revision: Option<&str>, offset: usize| {
        json!({"loader":MILL,"json":source,"request":request, "run_id":"bound",
            "offset":offset,"limit":1,"expected_revision":revision})
    };
    let first = payload(
        call(
            &mcp,
            "evaluate_activity_catalog",
            query(ORDER, json!("preview"), None, 0),
        )
        .await,
    );
    let revision = first["report"]["revision"].as_str().unwrap();
    let next = payload(
        call(
            &mcp,
            "evaluate_activity_catalog",
            query(ORDER, json!("preview"), Some(revision), 1),
        )
        .await,
    );
    assert_eq!(next["report"]["revision"], revision);
    assert_ne!(next["report"]["activities"], first["report"]["activities"]);
    let mut changed: Value = serde_json::from_str(ORDER).unwrap();
    changed["mills"]["wet"]["grid"] = json!("blue");
    for mode in [json!("preview"), full(true)] {
        let failed = call(
            &mcp,
            "evaluate_activity_catalog",
            query(&changed.to_string(), mode, Some(revision), 1),
        )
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
    let (custom, _) = detached(Extensions::assemble(plugins).unwrap());
    let edited = payload(
        call(
            &custom,
            "configure_activity",
            json!({
                "run_id":"edit","loader":"quote","json":"报价\t7",
                "changes":[{"id":"price","value":"8"}]
            }),
        )
        .await,
    );
    let config = &edited["configuration"];
    assert_eq!(config["document"], "报价\t8\r\n");
    assert_eq!(config["preview"]["activities"][0]["cost"], 8.);
    let packed = payload(
        call(
            &custom,
            "pack_activity_project",
            json!({
                "run_id":"save","loader":"quote","document":config["document"],
                "expected_revision":config["preview"]["revision"]
            }),
        )
        .await,
    );
    let (offline, _) = detached(metatorio_bundle::BUNDLED.install().unwrap());
    let read = payload(
        call(
            &offline,
            "inspect_activity_project",
            json!({
                "run_id":"read","json":packed["project"]
            }),
        )
        .await,
    );
    assert_eq!(read["recovery"]["state"], "missing");
    assert_eq!(read["recovery"]["source"], "报价\t8\r\n");
    assert_eq!(read["recovery"]["revision"], config["preview"]["revision"]);
}

#[tokio::test]
async fn package_replays_all_columns_even_from_a_paged_preview_without_the_loader() {
    let (mcp, _) = detached(mill());
    let p = payload(
        call(
            &mcp,
            "evaluate_activity_catalog",
            json!({
                "run_id":"review","loader":MILL,"json":ORDER,"request":"preview","limit":1
            }),
        )
        .await,
    );
    let rev = &p["report"]["revision"];
    assert_eq!(p["report"]["activities"].as_array().unwrap().len(), 1);
    let pack = |r: &Value| {
        json!({
            "run_id":"save","loader":MILL,"document":ORDER,"expected_revision":r
        })
    };
    assert!(
        call(&mcp, "pack_activity_project", pack(&json!("wrong")))
            .await
            .is_err()
    );
    let file = payload(call(&mcp, "pack_activity_project", pack(rev)).await);
    let (offline, _) = detached(metatorio_bundle::BUNDLED.install().unwrap());
    for (client, expected) in [(&mcp, "matching"), (&offline, "missing")] {
        let contents = payload(
            call(
                client,
                "inspect_activity_project",
                json!({
                    "run_id":"inspect","json":file["project"]
                }),
            )
            .await,
        );
        let doc = &contents["recovery"];
        assert_eq!(doc["state"], expected);
        assert_eq!(doc["revision"], *rev);
        assert_eq!(doc["source"], ORDER);
        let replay = payload(
            call(
                &offline,
                "evaluate_activity_catalog",
                json!({
                    "run_id":"replay","loader":"catalog","json":doc["catalog"],
                    "request":"preview","expected_revision":doc["revision"]
                }),
            )
            .await,
        );
        assert_eq!(replay["report"]["revision"], *rev);
        assert!(replay["report"]["activities"].as_array().unwrap().len() > 1);
    }
    let server = GameServer::new(Default::default());
    let host = ActivityHost::new(
        server.documents().tasks().clone(),
        Err("broken plugin".into()),
    );
    let broken = server.with_activities(Arc::new(host)).unwrap();
    let contents = payload(
        call(
            &broken,
            "inspect_activity_project",
            json!({
                "run_id":"rescue","json":file["project"]
            }),
        )
        .await,
    );
    assert_eq!(contents["recovery"]["source"], ORDER);
    assert_eq!(contents["recovery"]["state"], "missing");
    let rescue = &contents["recovery"];
    let replay = payload(
        call(
            &broken,
            "evaluate_activity_catalog",
            json!({
                "run_id":"rescue-portable","loader":"catalog","json":rescue["catalog"],
                "request":"preview","expected_revision":rescue["revision"]
            }),
        )
        .await,
    );
    assert_eq!(replay["report"]["revision"], *rev);
    let refused = call(
        &broken,
        "evaluate_activity_catalog",
        json!({
            "run_id":"rescue-mill","loader":MILL,"json":rescue["source"],"request":"preview"
        }),
    )
    .await
    .unwrap_err();
    assert!(refused.message.contains("broken plugin"));
}
