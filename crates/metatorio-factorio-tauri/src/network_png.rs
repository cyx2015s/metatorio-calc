use metatorio_factorio_host::network_png::{ExportInfo, NetworkPngExports};
use tauri::{AppHandle, Manager};
use tauri_plugin_dialog::DialogExt;

/// 打开一次保存对话框；后续画布分块流式写入原生 PNG 编码器。
#[tauri::command]
#[specta::specta]
pub(crate) async fn begin_network_png(
    app: AppHandle,
    file_name: String,
    width: u32,
    height: u32,
) -> Result<Option<ExportInfo>, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let Some(picked) = app
            .dialog()
            .file()
            .set_file_name(&file_name)
            .add_filter("PNG 图片", &["png"])
            .blocking_save_file()
        else {
            return Ok(None);
        };
        let path = picked.into_path().map_err(|e| e.to_string())?;
        app.state::<NetworkPngExports>()
            .begin(path, width, height)
            .map(Some)
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
#[specta::specta]
pub(crate) async fn write_network_png_tile(
    app: AppHandle,
    export_id: u64,
    x: u32,
    y: u32,
    image_base64: String,
) -> Result<(), String> {
    tauri::async_runtime::spawn_blocking(move || {
        app.state::<NetworkPngExports>()
            .tile(export_id, x, y, &image_base64)
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
#[specta::specta]
pub(crate) async fn finish_network_png(app: AppHandle, export_id: u64) -> Result<String, String> {
    tauri::async_runtime::spawn_blocking(move || app.state::<NetworkPngExports>().finish(export_id))
        .await
        .map_err(|e| e.to_string())?
}

#[tauri::command]
#[specta::specta]
pub(crate) async fn abort_network_png(app: AppHandle, export_id: u64) -> Result<(), String> {
    tauri::async_runtime::spawn_blocking(move || app.state::<NetworkPngExports>().abort(export_id))
        .await
        .map_err(|e| e.to_string())?
}
