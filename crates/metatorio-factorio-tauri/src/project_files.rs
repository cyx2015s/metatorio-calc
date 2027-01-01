use crate::HostState;
use metatorio_factorio_host::app;
use metatorio_game_tauri::ChosenDocument;
use tauri::AppHandle;
use tauri_plugin_dialog::DialogExt;
/// OS 文件对话框：选「另存为」的路径。写盘走
/// `ApplicationAction::SaveProjectAs` 消息（`RuntimeCommand::Persist`）。
#[tauri::command]
#[specta::specta]
pub(crate) async fn pick_project_save_path(app: AppHandle) -> Result<Option<String>, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let picked = app
            .dialog()
            .file()
            .set_file_name("metatorio-project.metatorio")
            .add_filter("Metatorio 工程", &["metatorio"])
            .add_filter("JSON 工程（兼容）", &["json"])
            .blocking_save_file();
        picked
            .map(|file| {
                let path = file.into_path().map_err(|e| e.to_string())?;
                app::project_path_text(&path)
                    .map(str::to_owned)
                    .map_err(|e| e.to_string())
            })
            .transpose()
    })
    .await
    .map_err(|error| error.to_string())?
}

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
