//! Exercise the installed rmcp router without opening a network listener.
use super::*;
use rmcp::{
    RoleServer,
    model::{CallToolRequestParams, CallToolResponse, NumberOrString},
    service::{RequestContext, serve_directly},
};

impl FactoryTools {
    pub(super) fn new(host: Arc<FactorioEditor>) -> Self {
        let state = &host;
        let base = GameServer::with_host(state.documents().clone())
            .with_tabs()
            .unwrap()
            .with_activities(state.activities().clone())
            .unwrap();
        Self::install(base, host).unwrap()
    }
}

/// Even an unreadable optional group must leave the configured inspectors
/// and the frozen catalog loader usable.
pub(super) fn configured_host(
    installed: Result<metatorio_extensions::Extensions, String>,
    inspectors: &[std::path::PathBuf],
) -> FactorioEditor {
    let (games, loaders) = match installed {
        Ok(ext) => (ext.games().clone(), Ok(ext.into_loaders())),
        Err(e) => (
            metatorio_bundle::BUNDLED.install().unwrap().games().clone(),
            Err(e),
        ),
    };
    let inspections = metatorio_bundle::BUNDLED
        .inspection_group_for(&games, inspectors)
        .unwrap();
    let documents = Arc::new(metatorio_workspace::DocumentHost::new(games));
    let activities =
        metatorio_activity_io::host::ActivityHost::new(documents.tasks().clone(), loaders);
    FactorioEditor::mount(
        documents,
        Arc::new(activities),
        inspections,
        Ok(Default::default()),
    )
    .unwrap()
}

pub(super) async fn call(
    server: &GameServer,
    name: &'static str,
    params: serde_json::Value,
) -> Result<CallToolResult, McpError> {
    let serde_json::Value::Object(args) = params else {
        panic!("named tool arguments expected")
    };
    let (wire, _client) = tokio::io::duplex(4096);
    let session = serve_directly::<RoleServer, _, _, _, _>(server.clone(), wire, None);
    let context = RequestContext::new(NumberOrString::Number(1), session.peer().clone());
    let request = CallToolRequestParams::new(name).with_arguments(args);
    let CallToolResponse::Complete(reply) = server.call_tool(request, context).await? else {
        panic!("expected a completed MCP response")
    };
    Ok(reply)
}
