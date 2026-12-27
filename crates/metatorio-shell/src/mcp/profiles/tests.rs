//! Exercise the public tools through a real temporary context registry.
use super::super::{AppState, MetatorioMcp, Parameters};
use super::*;
use crate::extensions::Extensions;
use serde_json::Value;
use std::{fs, path::PathBuf};

struct MemoryHost(AppState, PathBuf);
impl Host for MemoryHost {
    fn state(&self) -> &AppState {
        &self.0
    }
    fn app_data_dir(&self) -> PathBuf {
        self.1.clone()
    }
    fn emit(&self, _: &str, _: Value) {}
}

fn args<T: serde::de::DeserializeOwned>(value: Value) -> Parameters<T> {
    Parameters(serde_json::from_value(value).unwrap())
}

fn response(result: Result<CallToolResult, McpError>) -> Value {
    result.unwrap().structured_content.unwrap()
}

async fn setup(name: &str, dump: &[u8]) -> (tempfile::TempDir, MetatorioMcp, String) {
    let temp = tempfile::tempdir().unwrap();
    let mut plugins = Extensions::bundled().unwrap();
    plugins.compilers = Extensions::profiles([PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../example/extensions")
        .join(name)
        .join("profile.json")])
    .unwrap();
    let host: Arc<dyn Host> = Arc::new(MemoryHost(
        AppState::with_extensions(plugins),
        temp.path().to_owned(),
    ));
    app::restore_contexts(&host);
    let path = temp.path().join("base.json");
    fs::write(&path, dump).unwrap();
    let base = app::load_dump(&host, path.to_string_lossy().into_owned())
        .await
        .unwrap()
        .id;
    (temp, MetatorioMcp { host }, base)
}

#[tokio::test]
async fn changes_require_an_exact_preview_and_never_rebind_the_project() {
    let (temp, mcp, base) =
        setup("recipe-permit", br#"{"recipe":{"gear":{"enabled":true}}}"#).await;
    let capture = json!({"version":1,"base_context":base,"force":"f","save":"s","revision":"123",
        "providers":[{"id":"metatorio-permit","version":"0.1.0","payload":{"recipe":"gear","enabled":true}}]});
    let mut input = json!({"capture":capture.to_string(),"base_context":base});
    let view = response(
        mcp.preview_profile(args(json!({"input":input,"query":"gear"})))
            .await,
    );
    assert_eq!(view["fields"][0]["field"]["value"], "yes");
    let by_help = response(
        mcp.preview_profile(args(json!({"input":input,"query":"只影响此计算副本"})))
            .await,
    );
    assert_eq!(by_help, view);
    assert!(view.get("rules").is_none());
    let version = &view["rules_revision"];
    assert!(version.is_string());
    let page = response(
        mcp.preview_profile(args(json!({"input":input,"offset":1})))
            .await,
    );
    assert_eq!(page["page"]["totals"]["fields"], 1);
    assert_eq!(page["fields"], json!([]));
    assert_eq!(page["rules_revision"], *version);
    input["changes"] = json!([{"id":"metatorio-permit/permission","value":"no"}]);
    assert!(
        mcp.publish_profile(args(json!({"input":input,"expected_revision":version})))
            .await
            .is_err()
    );
    assert_eq!(app::list_contexts(mcp.host.state()).contexts.len(), 1);
    let edit = response(mcp.preview_profile(args(json!({"input":input}))).await);
    let published = response(
        mcp.publish_profile(args(
            json!({"input":input,"expected_revision":edit["rules_revision"]}),
        ))
        .await,
    );
    let context = &published["context"];
    assert_eq!(context["active"], false);
    assert_eq!(context["profile"]["replayable"], true);
    assert_eq!(context["profile"]["disabled_recipes"], 1);
    assert_eq!(
        app::list_contexts(mcp.host.state()).active.as_deref(),
        Some(base.as_str())
    );
    input["source_context"] = context["id"].clone();
    assert!(
        mcp.preview_profile(args(json!({"input":input})))
            .await
            .is_err()
    );
    input.as_object_mut().unwrap().remove("capture");
    input.as_object_mut().unwrap().remove("changes");
    let again = response(mcp.preview_profile(args(json!({"input":input}))).await);
    assert_eq!(again, edit);
    assert_eq!(again["fields"][0]["captured"], "yes");
    assert_eq!(again["fields"][0]["field"]["value"], "no");

    let file = temp
        .path()
        .join("contexts")
        .join(context["id"].as_str().unwrap())
        .join("data-raw-dump.json");
    fs::write(file, "{}").unwrap();
    assert!(
        mcp.preview_profile(args(json!({"input":input})))
            .await
            .is_err()
    );
}

#[tokio::test]
async fn numeric_edits_require_a_complete_matching_preview_and_survive_reopening() {
    let (_dir, mcp, base) = setup("refinery-lab", br#"{
        "recipe":{"basic-oil-processing":{},"advanced-oil-processing":{"enabled":false}},
        "assembling-machine":{"oil-refinery":{"effect_receiver":{"base_effect":{"productivity":0.1}}}}
    }"#).await;
    let capture = include_str!("../../../../../example/extensions/refinery-lab/capture.json")
        .replace("003847031bc6add9", &base);
    let mut input = json!({
        "capture":capture, "base_context":base, "changes":[
            {"id":"refinery-lab/recipe","value":"advanced"},
            {"id":"refinery-lab/speed","value":"-1.25e1"},
            {"id":"refinery-lab/consumption","value":"37.5"}
        ]
    });
    let page = response(
        mcp.preview_profile(args(json!({"input":input,"query":"%","limit":1})))
            .await,
    );
    let row = &page["fields"][0];
    assert_eq!(page["page"]["totals"]["fields"], 2);
    assert_eq!(row["field"]["value"], "-12.5");
    assert_eq!(row["captured"], "25");
    let revision = page["rules_revision"].as_str().unwrap();
    // The other value is outside the displayed page. Both an invalid
    // number and a valid but different value must prevent publishing.
    for unreviewed in ["-81", "0", "1e-400"] {
        input["changes"][2]["value"] = json!(unreviewed);
        assert!(
            mcp.publish_profile(args(json!({"input":input,"expected_revision":revision})))
                .await
                .is_err()
        );
    }
    assert_eq!(app::list_contexts(mcp.host.state()).contexts.len(), 1);
    input["changes"][2]["value"] = json!("37.5");
    let published = response(
        mcp.publish_profile(args(json!({"input":input,"expected_revision":revision})))
            .await,
    );
    let context = &published["context"];
    let replay = json!({"base_context":base,"source_context":context["id"]});
    let view = response(mcp.preview_profile(args(json!({"input":replay}))).await);
    assert_eq!(&view["fields"][1], row);
    assert_eq!(view["fields"][2]["field"]["value"], "37.5");
    assert_eq!(view["fields"][0]["field"]["value"], "advanced");
    assert_eq!(view["rules_revision"], revision);
}

#[test]
fn remote_tools_never_accept_code_or_paths() {
    for input in [
        json!({"base_context":"a","capture":"{}","compiler":"untrusted.json"}),
        json!({"base_context":"a","source_context":"b","script":"return nil"}),
        json!({"base_context":"a","capture_path":"a.json"}),
    ] {
        assert!(serde_json::from_value::<Preview>(json!({"input":input})).is_err());
    }
}
