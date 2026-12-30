use super::*;
use tauri::Manager;
use tauri_plugin_dialog::DialogExt;

type Documents<'a> = tauri::State<'a, Arc<DocumentHost>>;

#[tauri::command]
#[specta::specta]
pub fn game_capabilities(
    documents: Documents<'_>,
) -> Result<Vec<metatorio_games::GameDescriptor>, String> {
    Ok(documents.games()?.descriptors())
}

/// The only file here is the one supplied to this process at launch.
/// There is no argument for the webview to substitute a path or a reader.
#[tauri::command]
#[specta::specta]
pub fn take_initial_game(app: tauri::AppHandle) -> Result<Option<InitialGame>, String> {
    match app.try_state::<StartupDocument>() {
        Some(entry) => entry.take(),
        None => Ok(None),
    }
}

#[tauri::command]
#[specta::specta]
pub async fn open_game_document(
    app: tauri::AppHandle,
    documents: Documents<'_>,
    run_id: String,
    game: String,
    document: Option<String>,
    selection: String,
    directory: bool,
) -> Result<Option<metatorio_games::host::GameDocumentTicket>, String> {
    let id = game.clone();
    metatorio_games::host::open_local_game_document(
        documents.new_tab(),
        run_id,
        game,
        document,
        selection,
        directory,
        move |label| {
            if let Some(picker) = app.try_state::<CompanionPicker>() {
                return (picker.inner().0)(&id, label, directory);
            }
            let dialog = app.dialog().file().set_title(format!("选择 {label}"));
            let picked = if directory {
                dialog.blocking_pick_folder()
            } else {
                dialog.blocking_pick_file()
            };
            picked
                .map(|p| p.into_path().map_err(|e| e.to_string()))
                .transpose()
        },
    )
    .await
}

#[tauri::command]
#[specta::specta]
pub async fn edit_game_document(
    documents: Documents<'_>,
    run_id: String,
    session: String,
    edit: metatorio_games::host::GameDocumentEdit,
) -> Result<metatorio_games::host::GameDocumentTicket, String> {
    metatorio_games::host::edit_game_document(&documents, run_id, session, edit).await
}

#[tauri::command]
#[specta::specta]
pub async fn save_game_document(
    documents: Documents<'_>,
    run_id: String,
    session: String,
) -> Result<metatorio_games::SavedDocument, String> {
    metatorio_games::host::save_game_document(&documents, run_id, session).await
}

#[tauri::command]
#[specta::specta]
pub async fn close_game_document(documents: Documents<'_>, session: String) -> Result<(), String> {
    metatorio_games::host::close_game_document(&documents, &session)
}

#[tauri::command]
#[specta::specta]
pub async fn query_game_document(
    documents: Documents<'_>,
    run_id: String,
    session: String,
    capability: Option<String>,
    provider: Option<String>,
    input: String,
) -> Result<metatorio_games::host::GameQuery, String> {
    metatorio_games::host::query_game_document(
        &documents, run_id, session, capability, provider, input,
    )
    .await
}

#[tauri::command]
#[specta::specta]
pub fn cancel_analysis(documents: Documents<'_>, run_id: String) -> Result<(), String> {
    documents.tasks().cancel(&run_id)
}
