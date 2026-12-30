//! The same small installation runs the ordinary game CLI, an MCP stdio
//! server, or interactive documents for the standalone browser regression.
#[path = "../tests/support/kiln.rs"]
mod kiln;

#[path = "../../../tests/support/game_session.rs"]
mod game_session;
use metatorio_game_mcp::GameServer;
use metatorio_games::Games;
use rmcp::ServiceExt;
use std::process::ExitCode;

#[tokio::main(flavor = "current_thread")]
async fn main() -> Result<ExitCode, Box<dyn std::error::Error>> {
    let app = kiln::app(|pieces| pieces);
    let mut args = std::env::args_os().skip(1);
    let command = args.next();
    let Some(mode @ ("game-stdio" | "session")) =
        command.as_deref().and_then(std::ffi::OsStr::to_str)
    else {
        return Ok(metatorio_games::cli::run(app));
    };
    let games = metatorio_games::finish(app, Games::assemble)?.with_provider_env()?;
    if mode == "game-stdio" {
        GameServer::new(games)
            .serve(rmcp::transport::stdio())
            .await?
            .waiting()
            .await?;
    } else {
        game_session::run(games, args.next()).await?;
    }
    Ok(ExitCode::SUCCESS)
}
