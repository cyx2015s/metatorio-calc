//! Install Factorio tools into the same MCP router as the other games.
use metatorio_factorio_host::{FactorioEditor, mcp};
use metatorio_game_mcp::GameServer;

pub(super) fn server() -> Result<GameServer, String> {
    let editor = FactorioEditor::configured(metatorio_bundle::BUNDLED)?
        .start(&metatorio_bundle::app_data_dir()?);
    let server = GameServer::with_host(editor.documents().clone())
        .with_activities(editor.activities().clone())?;
    mcp::mount(server, editor)
}
