//! Project tabs, native file selection and task cancellation. The desktop
//! supplies its editor's commands and a shared workspace.
use metatorio_workspace::DocumentHost;
use std::{path::PathBuf, sync::Arc};
pub mod commands;
mod startup;
use startup::FileDialog;
pub use startup::{ChosenDocument, request};

mod registry;
pub use registry::Interface;

pub fn ipc() -> Interface {
    Interface::new(
        "game-bindings.ts",
        tauri_specta::Builder::new().events(tauri_specta::collect_events![
            WorkspaceChangedEvent,
            startup::DocumentsRequestedEvent
        ]),
        tauri_specta::collect_commands![
            commands::game_capabilities,
            commands::take_open_requests,
            commands::pick_game_document,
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
    requests: Vec<PathBuf>,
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
                        request(app, Ok(paths.clone()));
                    }
                })
                .build(),
        ))
}
