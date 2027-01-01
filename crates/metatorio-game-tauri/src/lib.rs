//! One command list serves standalone windows and larger Tauri apps.
//! The latter supply their existing shared document host, including the
//! cancellation registry used by their other long-running tasks.

use metatorio_games::Games;
use metatorio_workspace::DocumentHost;
use std::{path::PathBuf, sync::Arc};
#[cfg(feature = "activities")]
pub mod activities;
pub mod commands;
#[cfg(feature = "activities")]
pub use activities::activity_ipc;
mod startup;
pub use startup::{ChosenDocument, DocumentPicker, FileDialog, InitialGame, StartupDocument};

type Choose = dyn Fn(&str, &str, bool) -> Result<Option<PathBuf>, String> + Send + Sync;

/// Optional per-app override for the native companion dialog. An embedding
/// desktop can supply its own trusted catalog or prompt via Builder::manage.
/// The web client still receives no path and cannot choose an arbitrary file.
pub struct CompanionPicker(Box<Choose>);

impl CompanionPicker {
    /// The callback receives the game ID, display label and whether a
    /// directory was requested. Return Ok(None) on cancellation. It runs on
    /// the open worker, outside the document lock.
    pub fn new(
        choose: impl Fn(&str, &str, bool) -> Result<Option<PathBuf>, String> + Send + Sync + 'static,
    ) -> Self {
        Self(Box::new(choose))
    }
}

/// Tauri supports one invoke handler. Append app-specific commands before
/// building it so embedding these commands never displaces another handler.
#[macro_export]
macro_rules! game_commands {
    ($($extra:tt)*) => {{
        use $crate::commands as game_api;
        tauri_specta::collect_commands![
            game_api::game_capabilities,
            game_api::take_initial_game,
            game_api::pick_game_document,
            game_api::game_document_menu,
            game_api::open_game_document,
            game_api::query_game_document,
            game_api::edit_game_document,
            game_api::save_game_document,
            game_api::persist_game_document,
            game_api::close_game_document,
            game_api::cancel_analysis,
            game_api::workspace_tabs,
            game_api::prepare_workspace_exit,
            game_api::document_asset,
            $($extra)*
        ]
    }};
}

/// Register the standard edit payload carried by the native editor command.
pub fn ipc_builder() -> tauri_specta::Builder<tauri::Wry> {
    tauri_specta::Builder::new().typ::<metatorio_games::worksheet::RowEdit>()
}

pub fn ipc() -> tauri_specta::Builder<tauri::Wry> {
    ipc_builder()
        .events(tauri_specta::collect_events![WorkspaceChangedEvent])
        .commands(game_commands![])
        .error_handling(tauri_specta::ErrorHandlingMode::Throw)
        .dangerously_cast_bigints_to_number()
}

#[derive(Debug, Clone, serde::Serialize, specta::Type, tauri_specta::Event)]
#[serde(transparent)]
#[tauri_specta(event_name = "workspace-changed")]
struct WorkspaceChangedEvent(metatorio_workspace::WorkspaceChange);

/// Every desktop, including the standalone picker, listens to this one
/// invalidation stream. No editor needs to know the Tauri event contract.
pub fn mount(app: &tauri::App, documents: Arc<DocumentHost>) {
    use tauri::{Emitter, Manager};
    use tauri_specta::Event;
    let sender = app.handle().clone();
    app.manage(documents.changes.listen(move |notice| {
        let _ = sender.emit(WorkspaceChangedEvent::NAME, notice);
    }));
    app.manage(documents);
}

/// A standalone desktop needs no project shell, updater or game-specific API.
pub fn desktop(games: Games) -> tauri::Builder<tauri::Wry> {
    tauri::Builder::default()
        .plugin(tauri_plugin_dialog::init())
        .setup(move |app| {
            mount(app, Arc::new(DocumentHost::new(games)));
            Ok(())
        })
        .invoke_handler(ipc().invoke_handler())
}
