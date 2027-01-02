use super::*;
use tauri::Manager;

type Documents<'a> = tauri::State<'a, Arc<DocumentHost>>;

#[tauri::command]
#[specta::specta]
pub fn game_capabilities(
    documents: Documents<'_>,
) -> Result<Vec<metatorio_games::GameDescriptor>, String> {
    Ok(documents.games()?.descriptors())
}

/// Drain startup, forwarding and drop requests. The webview may only
/// open or release the returned handles.
#[tauri::command]
#[specta::specta]
pub fn take_open_requests(app: tauri::AppHandle) -> Vec<ChosenDocument> {
    app.state::<startup::OpenRequests>().take(&app)
}

#[tauri::command]
#[specta::specta]
pub async fn pick_game_document(app: tauri::AppHandle) -> Result<Option<ChosenDocument>, String> {
    Ok(FileDialog::Open
        .choose(app.clone())
        .await?
        .map(|p| ChosenDocument::register(&app, p)))
}

#[tauri::command]
#[specta::specta]
pub async fn persist_tab(
    app: tauri::AppHandle,
    documents: Documents<'_>,
    expected: metatorio_workspace::TabStamp,
    save_as: bool,
    close: bool,
) -> Result<Option<metatorio_workspace::DocumentTab>, String> {
    let destination = if save_as {
        let Some(path) = FileDialog::SaveAs.choose(app).await? else {
            return Ok(None);
        };
        Some(path)
    } else {
        None
    };
    documents
        .persist_tab(expected, destination, close)
        .await
        .map(Some)
}

#[tauri::command]
#[specta::specta]
pub async fn close_tab(
    documents: Documents<'_>,
    expected: metatorio_workspace::TabStamp,
) -> Result<(), String> {
    let host = documents.inner().clone();
    tauri::async_runtime::spawn_blocking(move || host.close_tab(&expected))
        .await
        .map_err(|e| e.to_string())?
}

#[tauri::command]
#[specta::specta]
pub fn cancel_analysis(documents: Documents<'_>, run_id: String) -> Result<(), String> {
    documents.tasks().cancel(&run_id)
}

/// Snapshot all open documents, including any live editor registrations.
#[tauri::command]
#[specta::specta]
pub async fn workspace_tabs(
    documents: Documents<'_>,
) -> Result<metatorio_workspace::WorkspaceTabs, String> {
    let host = documents.inner().clone();
    tauri::async_runtime::spawn_blocking(move || host.read_tabs())
        .await
        .map_err(|e| e.to_string())?
}

struct ExitReservation(#[allow(dead_code)] metatorio_workspace::WorkspaceExit);
impl tauri::Resource for ExitReservation {}

#[tauri::command]
#[specta::specta]
pub fn prepare_workspace_exit(
    app: tauri::AppHandle,
    documents: Documents<'_>,
    expected: Vec<metatorio_workspace::TabStamp>,
) -> Result<u32, String> {
    let guard = documents.prepare_exit(&expected)?;
    Ok(app.resources_table().add(ExitReservation(guard)))
}

/// PNG payloads are fetched lazily, outside the document lock. Base64 keeps
/// the typed webview contract compact without a filesystem/URL interface.
#[tauri::command]
#[specta::specta]
pub async fn document_asset(
    documents: Documents<'_>,
    game: String,
    scope: String,
    key: metatorio_games::AssetKey,
) -> Result<Option<String>, String> {
    use base64::{Engine, engine::general_purpose::STANDARD};
    let host = documents.inner().clone();
    tauri::async_runtime::spawn_blocking(move || {
        Ok(host
            .asset(&game, &scope, &key)?
            .map(|bytes| STANDARD.encode(bytes)))
    })
    .await
    .map_err(|e| e.to_string())?
}
