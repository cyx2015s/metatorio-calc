//! Choose the installation once, independently of its transport.
use metatorio_game_mcp::GameServer;

#[cfg(feature = "factorio-editor")]
use crate::workspace::server;

#[cfg(not(feature = "factorio-editor"))]
fn server() -> Result<GameServer, String> {
    #[cfg(feature = "catalog")]
    {
        use metatorio_activity_io::host::ActivityHost;
        let installation = metatorio_bundle::CATALOG.configured();
        let server = GameServer::new(installation.games?);
        let activities =
            ActivityHost::new(server.documents().tasks().clone(), installation.loaders);
        server.with_activities(activities.into())
    }
    #[cfg(not(feature = "catalog"))]
    {
        Ok(GameServer::new(metatorio_bundle::configured_games()?))
    }
}

pub(super) fn run<F: Future<Output = Result<(), String>>>(
    start: impl FnOnce(GameServer) -> F,
) -> Result<(), String> {
    let server = server()?;
    tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .map_err(|e| e.to_string())?
        .block_on(start(server))
}

#[cfg(all(test, feature = "catalog", not(feature = "factorio-editor")))]
#[test]
fn detached_catalog_serves_its_example_and_game_tools() {
    use metatorio_activity_io::loaders::DEFAULT_ID;
    use rmcp::{
        RoleServer, ServerHandler,
        model::{CallToolRequestParams, CallToolResponse, NumberOrString},
        service::{RequestContext, serve_directly},
    };

    run(|server| async move {
        assert!(server.has_tool("game_capabilities"));
        assert!(!server.has_tool("dispatch"));
        let (wire, _client) = tokio::io::duplex(4096);
        let session = serve_directly::<RoleServer, _, _, _, _>(server.clone(), wire, None);
        let context = RequestContext::new(NumberOrString::Number(1), session.peer().clone());
        let request = CallToolRequestParams::new("activity_loaders").with_arguments(
            serde_json::Map::from_iter([("loader".into(), DEFAULT_ID.into())]),
        );
        let CallToolResponse::Complete(reply) = server.call_tool(request, context).await.unwrap()
        else {
            panic!("expected a completed catalogue lookup")
        };
        let response = reply.structured_content.unwrap();
        let loader = &response["loaders"][0];
        assert_eq!(loader["id"], DEFAULT_ID);
        assert!(loader["example"]["document"].is_string());
        Ok(())
    })
    .unwrap();
}
