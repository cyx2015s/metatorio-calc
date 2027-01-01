//! Install Factorio tools into the same MCP router as the other games.
use metatorio_factorio_host::mcp;
use metatorio_game_mcp::GameServer;

pub(super) fn server() -> Result<GameServer, String> {
    let services = metatorio_bundle::Services::configured()?;
    let editor = services
        .factorio()?
        .start(&metatorio_bundle::app_data_dir()?);
    let server = GameServer::with_host(services.documents).with_activities(services.activities)?;
    mcp::mount(server, editor)
}
