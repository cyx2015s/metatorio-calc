//! One command list serves standalone windows and larger Tauri apps.
//! The latter supply their existing shared document host, including the
//! cancellation registry used by their other long-running tasks.

use metatorio_games::{Games, host::DocumentHost};
use std::sync::Arc;
pub mod commands;

/// Tauri supports one invoke handler. Append app-specific commands before
/// building it so embedding these commands never displaces another handler.
#[macro_export]
macro_rules! game_commands {
    ($($extra:ident),* $(,)?) => {{
        use $crate::commands as game_api;
        tauri_specta::collect_commands![
            game_api::game_capabilities,
            game_api::open_game_document,
            game_api::query_game_document,
            game_api::edit_game_document,
            game_api::save_game_document,
            game_api::close_game_document,
            game_api::cancel_analysis,
            $($extra,)*
        ]
    }};
}

pub fn ipc() -> tauri_specta::Builder<tauri::Wry> {
    tauri_specta::Builder::new()
        .commands(game_commands![])
        .error_handling(tauri_specta::ErrorHandlingMode::Throw)
        .dangerously_cast_bigints_to_number()
}

/// A standalone desktop needs no project shell, updater or game-specific API.
pub fn desktop(games: Games) -> tauri::Builder<tauri::Wry> {
    tauri::Builder::default()
        .plugin(tauri_plugin_dialog::init())
        .manage(Arc::new(DocumentHost::new(games)))
        .invoke_handler(ipc().invoke_handler())
}
