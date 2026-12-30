//! Test-only standalone browser bridge with the CLI's configured games.
#[path = "../../metatorio-game-mcp/tests/support/game_session.rs"]
mod game_session;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let games = metatorio_bundle::configured_games()?;
    tokio::runtime::Builder::new_current_thread()
        .build()?
        .block_on(game_session::run(games, std::env::args_os().nth(1)))
}
