//! Choose the installation once, independently of its transport.
use metatorio_game_mcp::GameServer;

fn server() -> Result<GameServer, String> {
    let services = metatorio_bundle::Services::configured()?;
    #[cfg(feature = "factorio-mcp")]
    let editor = services
        .factorio()?
        .start(&metatorio_bundle::app_data_dir()?);
    let server = GameServer::with_host(services.documents);
    #[cfg(feature = "factorio-mcp")]
    let server = server.with_tabs()?;
    #[cfg(feature = "factorio-mcp")]
    let server = metatorio_factorio_mcp::mount(server, editor)?;
    Ok(server)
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
