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
pub use startup::{ChosenDocument, DocumentPicker, FileDialog, OpenRequest, request};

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

mod registry;
pub use registry::Interface;

pub fn ipc() -> Interface {
    Interface::new(
        "game-bindings.ts",
        tauri_specta::Builder::new()
            .typ::<metatorio_games::worksheet::RowEdit>()
            .events(tauri_specta::collect_events![
                WorkspaceChangedEvent,
                startup::DocumentsRequestedEvent
            ]),
        tauri_specta::collect_commands![
            commands::game_capabilities,
            commands::take_open_requests,
            commands::pick_game_document,
            commands::game_document_menu,
            commands::open_game_document,
            commands::query_game_document,
            commands::edit_game_document,
            commands::save_game_document,
            commands::persist_tab,
            commands::close_tab,
            commands::cancel_analysis,
            commands::workspace_tabs,
            commands::prepare_workspace_exit,
            commands::document_asset,
        ],
    )
}

#[derive(Debug, Clone, serde::Serialize, specta::Type, tauri_specta::Event)]
#[serde(transparent)]
#[tauri_specta(event_name = "workspace-changed")]
struct WorkspaceChangedEvent(metatorio_workspace::WorkspaceChange);

/// Install the session and its event subscriptions independently of
/// application setup (window creation, editor setup or smoke harness).
pub fn workspace(
    builder: tauri::Builder<tauri::Wry>,
    documents: Arc<DocumentHost>,
    requests: Vec<OpenRequest<PathBuf>>,
    interfaces: Vec<Interface>,
) -> Result<tauri::Builder<tauri::Wry>, String> {
    use tauri::{Emitter, Manager};
    use tauri_specta::Event;
    // Register the inbox before the first plugin initializes. Single-instance
    // forwarding can race plugin setup on a second launch.
    let invoke = registry::handler(&interfaces)?;
    Ok(builder
        .invoke_handler(invoke)
        .manage(startup::OpenRequests(std::sync::Mutex::new(requests)))
        .plugin(tauri_plugin_dialog::init())
        .plugin(
            tauri::plugin::Builder::<tauri::Wry>::new("metatorio-workspace")
                .setup(move |app, _| {
                    for api in &interfaces {
                        api.mount_events(app);
                    }
                    let sender = app.clone();
                    app.manage(documents.changes.listen(move |notice| {
                        let _ = sender.emit(WorkspaceChangedEvent::NAME, notice);
                    }));
                    app.manage(documents);
                    Ok(())
                })
                .on_event(|app, event| {
                    if let tauri::RunEvent::WindowEvent {
                        event:
                            tauri::WindowEvent::DragDrop(tauri::DragDropEvent::Drop { paths, .. }),
                        ..
                    } = event
                    {
                        request(
                            app,
                            Ok(paths
                                .iter()
                                .map(|path| OpenRequest {
                                    game: None,
                                    source: Some(path.clone()),
                                })
                                .collect()),
                        );
                    }
                })
                .build(),
        ))
}

pub fn desktop(
    games: Games,
    requests: Vec<OpenRequest<PathBuf>>,
) -> Result<tauri::Builder<tauri::Wry>, String> {
    workspace(
        tauri::Builder::default(),
        Arc::new(DocumentHost::new(games)),
        requests,
        vec![ipc()],
    )
}
