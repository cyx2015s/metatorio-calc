use crate::HostState;
use metatorio_factorio_host::app::{self, ContextInfo, ContextList};
use tauri::AppHandle;
use tauri_plugin_dialog::DialogExt;

#[tauri::command]
#[specta::specta]
pub(crate) async fn load_bundled_dump(host: HostState<'_>) -> Result<ContextInfo, String> {
    app::load_bundled_dump(&host).await
}

#[tauri::command]
#[specta::specta]
pub(crate) async fn load_game_context(
    host: HostState<'_>,
    executable_path: String,
    mod_dir: Option<String>,
) -> Result<ContextInfo, String> {
    app::load_game_context(&host, executable_path, mod_dir).await
}

#[tauri::command]
#[specta::specta]
pub(crate) async fn load_dump(host: HostState<'_>, path: String) -> Result<ContextInfo, String> {
    app::load_dump(&host, path).await
}

#[tauri::command]
#[specta::specta]
pub(crate) async fn install_profile(
    host: HostState<'_>,
    base: String,
    rules: String,
) -> Result<ContextInfo, String> {
    app::install_profile(&host, base, rules).await
}

#[tauri::command]
#[specta::specta]
pub(crate) async fn preview_profile(
    host: HostState<'_>,
    base: String,
    input: String,
    changes: Vec<metatorio_forms::Change>,
) -> Result<metatorio_factorio_host::profiles::ProfilePreview, String> {
    let host = host.inner().clone();
    tauri::async_runtime::spawn_blocking(move || {
        app::preview_profile(&host, &base, &input, changes)
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
#[specta::specta]
pub(crate) async fn profile_rules(host: HostState<'_>, context: String) -> Result<String, String> {
    let host = host.inner().clone();
    tauri::async_runtime::spawn_blocking(move || app::profile_rules(&host, &context))
        .await
        .map_err(|e| e.to_string())?
}

#[tauri::command]
#[specta::specta]
pub(crate) fn list_contexts(host: HostState<'_>) -> ContextList {
    app::list_contexts(&host)
}

#[tauri::command]
#[specta::specta]
pub(crate) async fn change_context(
    host: HostState<'_>,
    change: app::ContextChange,
) -> Result<ContextList, String> {
    app::change_context(&host, change).await
}

/// 打开系统文件对话框，选择 Factorio 可执行文件（用于导出游戏上下文）。
#[tauri::command]
#[specta::specta]
pub(crate) async fn pick_game_executable(app: AppHandle) -> Result<Option<String>, String> {
    tauri::async_runtime::spawn_blocking(move || {
        #[cfg(windows)]
        let picked = app
            .dialog()
            .file()
            .add_filter("Factorio 可执行文件", &["exe"])
            .blocking_pick_file();
        #[cfg(not(windows))]
        let picked = app.dialog().file().blocking_pick_file();
        Ok(picked
            .and_then(|picked| picked.into_path().ok())
            .map(|path| path.to_string_lossy().to_string()))
    })
    .await
    .map_err(|error| error.to_string())?
}

/// 打开系统文件对话框，选择预生成的 `data-raw-dump.json`。
#[tauri::command]
#[specta::specta]
pub(crate) async fn pick_dump_file(app: AppHandle) -> Result<Option<String>, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let picked = app
            .dialog()
            .file()
            .add_filter("Factorio 数据 dump", &["json"])
            .blocking_pick_file();
        Ok(picked
            .and_then(|picked| picked.into_path().ok())
            .map(|path| path.to_string_lossy().to_string()))
    })
    .await
    .map_err(|error| error.to_string())?
}

/// 打开系统目录对话框，选择 Factorio 模组目录。
#[tauri::command]
#[specta::specta]
pub(crate) async fn pick_mod_dir(app: AppHandle) -> Result<Option<String>, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let picked = app.dialog().file().blocking_pick_folder();
        Ok(picked
            .and_then(|picked| picked.into_path().ok())
            .map(|path| path.to_string_lossy().to_string()))
    })
    .await
    .map_err(|error| error.to_string())?
}
