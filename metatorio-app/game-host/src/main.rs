#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let games = metatorio_dsp_desktop::games()?.with_provider_env()?;
    metatorio_game_tauri::desktop(games, vec![])?.run(tauri::generate_context!())?;
    Ok(())
}
