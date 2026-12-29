//! A real composition root: replacing the two installers changes the game
//! without rebuilding the web client or editing its command schema.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use ecs_app::App;
use metatorio_games::Games;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let app = App::new().add(metatorio_dsp::install);
    #[cfg(feature = "logistics")]
    let app = app.add(metatorio_dsp_logistics::install);
    let games = metatorio_games::finish(app, Games::assemble)?.with_provider_env()?;
    metatorio_game_tauri::desktop(games).run(tauri::generate_context!())?;
    Ok(())
}
