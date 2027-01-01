use crate::HostState;
use metatorio_factorio_host::app;
use metatorio_game_tauri::ChosenDocument;
use tauri::AppHandle;

#[tauri::command]
#[specta::specta]
pub(crate) async fn open_project_file(
    app: AppHandle,
    host: HostState<'_>,
    file: u32,
) -> Result<app::ProjectFileOpen, String> {
    let source = ChosenDocument::resolve(&app, file)?;
    let path = app::project_path_text(&source).map_err(|e| e.to_string())?;
    app::open_project_file(&host, path.to_owned()).await
}
