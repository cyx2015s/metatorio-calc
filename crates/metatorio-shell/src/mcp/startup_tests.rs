use super::*;
use crate::extensions::Extensions;
use rmcp::{
    RoleServer,
    model::{CallToolRequestParams, NumberOrString},
    service::{RequestContext, serve_directly},
};

struct NoDisk(AppState);
impl Host for NoDisk {
    fn state(&self) -> &AppState {
        &self.0
    }
    fn app_data_dir(&self) -> std::path::PathBuf {
        panic!("independent tools must not restore a desktop catalog")
    }
    fn emit(&self, _: &str, _: serde_json::Value) {}
}

fn config(names: &[&str]) -> ServerConfig {
    ServerConfig {
        bind: "127.0.0.1".into(),
        port: 0,
        token: None,
        allow_hosts: Vec::new(),
        tools: names.iter().map(|s| s.to_string()).collect(),
    }
}

#[test]
fn only_self_contained_tools_skip_headless_workspace_startup() {
    for names in [
        &["game_capabilities", "evaluate_game", "cancel_analysis"][..],
        &["activity_loaders", "configure_activity"],
        &["evaluate_activity_catalog", "cancel_analysis"],
        &[
            "inspect_activity_project",
            "pack_activity_project",
            "evaluate_game",
        ],
    ] {
        let config = config(names);
        let host: Arc<dyn Host> = Arc::new(NoDisk(config.headless_state().unwrap()));
        assert!(!host.state().has_workspace());
        crate::app::start_host(&host, None);
        let handler = MetatorioMcp::configured(host, &config.tools).unwrap();
        assert_eq!(handler.tools.list_all().len(), names.len());
        for name in names {
            assert!(handler.get_tool(name).is_some());
        }
    }
    for names in [
        &[][..],
        &["all"],
        &["evaluate_game", "all"],
        &["game_capabilities", "list_contexts"],
        &["evaluate_activity_catalog", "analyze_exchange"],
    ] {
        assert!(config(names).headless_state().unwrap().has_workspace());
    }
    assert!(config(&["evaluate_game", "typo"]).headless_state().is_err());
    assert!(config(&["all", "typo"]).headless_state().is_err());
}

#[tokio::test]
async fn tool_selection_is_per_server_for_discovery_and_invocation() {
    let host: Arc<dyn Host> = Arc::new(NoDisk(AppState::with_extensions(
        Extensions::bundled().unwrap(),
    )));
    let game = MetatorioMcp::configured(host.clone(), &["game_capabilities".into()]).unwrap();
    let live = MetatorioMcp::configured(host.clone(), &["list_contexts".into()]).unwrap();
    let all = MetatorioMcp::configured(host, &[]).unwrap();
    assert!(all.tools.get("dispatch").is_some());
    assert!(all.tools.get("evaluate_game").is_some());
    assert_eq!(all.tools.list_all().len(), all_tool_names().len());

    // Use the actual rmcp list/get/call implementations with an in-memory peer.
    let (server, _client) = tokio::io::duplex(4096);
    let session = serve_directly::<RoleServer, _, _, _, _>(game.clone(), server, None);
    let context = || RequestContext::new(NumberOrString::Number(1), session.peer().clone());
    for (handler, shown, hidden) in [
        (&game, "game_capabilities", "list_contexts"),
        (&live, "list_contexts", "game_capabilities"),
    ] {
        let listed = handler.list_tools(None, context()).await.unwrap();
        assert_eq!(listed.tools.len(), 1);
        assert_eq!(listed.tools[0].name, shown);
        assert!(handler.get_tool(hidden).is_none());
        handler
            .call_tool(CallToolRequestParams::new(shown), context())
            .await
            .unwrap();
        assert!(
            handler
                .call_tool(CallToolRequestParams::new(hidden), context())
                .await
                .is_err()
        );
    }
}

#[test]
fn installed_games_do_not_require_a_live_editor_or_its_lock() {
    let installed = Extensions::bundled().unwrap();
    let games = installed.games().clone();
    let live = AppState::with_extensions(installed);
    std::thread::scope(|scope| {
        let writer = live.runtime.lock().unwrap();
        let (tx, rx) = std::sync::mpsc::channel();
        let state = &live;
        scope.spawn(move || {
            let _ = tx.send(state.games());
        });
        let result = rx.recv_timeout(std::time::Duration::from_secs(15));
        drop(writer);
        assert!(result.unwrap().unwrap().same_instance(&games));
    });

    let host: Arc<dyn Host> = Arc::new(NoDisk(AppState::without_workspace(
        Extensions::bundled().unwrap(),
    )));
    let tools = MetatorioMcp::configured(host.clone(), &[]).unwrap();
    assert!(tools.get_tool("evaluate_game").is_some());
    assert!(tools.get_tool("activity_loaders").is_some());
    assert!(tools.get_tool("dispatch").is_none());
    assert!(tools.get_tool("analyze_exchange").is_none());
    let error = MetatorioMcp::configured(host, &["dispatch".into()])
        .err()
        .unwrap();
    assert!(error.contains("dispatch") && error.contains("工作区"));
}
