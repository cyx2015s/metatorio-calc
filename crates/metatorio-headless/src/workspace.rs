//! Install Factorio tools into the same MCP router as the other games.
use metatorio_factorio_host::{FactorioEditor, app::restore_contexts, mcp};
use metatorio_game_mcp::GameServer;
use std::sync::Arc;

pub(super) fn server() -> Result<GameServer, String> {
    let editor = Arc::new(FactorioEditor::configured(metatorio_bundle::BUNDLED)?);
    let server = GameServer::with_host(editor.documents().clone())
        .with_activities(editor.activities().clone())?;
    restore_contexts(&editor, &metatorio_bundle::app_data_dir()?);
    mcp::mount(server, editor)
}
