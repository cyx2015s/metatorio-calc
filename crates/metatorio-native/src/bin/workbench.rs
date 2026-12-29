//! Document-only desktop. No workspace, application data directory or MCP.
fn main() -> Result<(), Box<dyn std::error::Error>> {
    metatorio_native::desktop::run_games("Metatorio", metatorio_bundle::configured_games()?)
}
