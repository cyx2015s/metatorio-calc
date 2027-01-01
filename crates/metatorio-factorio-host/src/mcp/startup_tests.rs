#[path = "../../../../tests/support/purchases.rs"]
mod purchases;
use super::*;
use crate::host::testing::memory;
use rmcp::{
    RoleServer,
    model::{CallToolRequestParams, NumberOrString},
    service::{RequestContext, serve_directly},
};
use test_client::call;

#[tokio::test]
async fn tool_selection_is_per_server_for_discovery_and_invocation() {
    let host = memory(FactorioEditor::default());
    let all = FactoryTools::new(host.clone()).server;
    let game = all.clone().select(&["game_capabilities".into()]).unwrap();
    let live = all.clone().select(&["list_contexts".into()]).unwrap();
    for name in [
        "dispatch",
        "evaluate_game",
        "activity_loaders",
        "analyze_exchange",
    ] {
        assert!(all.get_tool(name).is_some());
    }
    assert!(all.clone().select(&["all".into(), "typo".into()]).is_err());
    assert!(mount(all, host).is_err());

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
    let installed = metatorio_bundle::BUNDLED.install().unwrap();
    let games = installed.games().clone();
    let live = FactorioEditor::with_extensions(installed).unwrap();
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
}

#[tokio::test]
async fn copy_game_document_uses_the_same_writer_as_a_session_without_an_editor() {
    use base64::Engine;
    use metatorio_games::Games;
    use serde_json::json;

    let games = ecs_app::App::new()
        .add(metatorio_runtime::factorio::install_game)
        .try_finish(Games::assemble)
        .unwrap();
    let session = games
        .open(
            "factorio",
            purchases::input(purchases::ORDERS),
            purchases::ORBIT,
        )
        .unwrap();
    let expected = session.save().unwrap();
    let service = GameServer::new(games);
    for name in [
        "dispatch",
        "list_contexts",
        "activity_loaders",
        "analyze_exchange",
    ] {
        assert!(service.get_tool(name).is_none());
        assert!(service.clone().select(&[name.into()]).is_err());
    }
    let service = service.select(&["copy_game_document".into()]).unwrap();
    let params = |encoded: &str| {
        json!({
                    "run_id":"copy-only",
                    "document":purchases::ORDERS,
                    "request":{"game":"factorio", "selection":purchases::ORBIT},
                    "data":{"base64":encoded}
        })
    };
    let invalid = call(&service, "copy_game_document", params("!"))
        .await
        .unwrap_err();
    assert!(invalid.message.contains("Base64"), "{invalid:?}");
    let encoded = base64::engine::general_purpose::STANDARD.encode(purchases::DATA);
    let saved = call(&service, "copy_game_document", params(&encoded))
        .await
        .unwrap();
    assert_eq!(saved.structured_content.unwrap(), json!(expected));
}
