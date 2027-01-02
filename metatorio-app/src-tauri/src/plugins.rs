//! The desktop supplies native file selection. No game, companion archive
//! or worksheet is identified by name here.
use metatorio_bundle::plugins::{Change, Inventory, Manager};
use metatorio_game_tauri::Interface;
use std::sync::{Arc, Mutex};
use tauri_plugin_dialog::DialogExt;

type Plugins<'a> = tauri::State<'a, Arc<Mutex<Manager>>>;

pub fn ipc() -> Interface {
    Interface::new(
        "plugin-bindings.ts",
        tauri_specta::Builder::new(),
        tauri_specta::collect_commands![
            plugin_inventory,
            add_plugin,
            change_plugin,
            save_companion
        ],
    )
}

async fn with_plugins(
    plugins: Plugins<'_>,
    f: impl FnOnce(&mut Manager) -> Result<Inventory, String> + Send + 'static,
) -> Result<Inventory, String> {
    let manager = plugins.inner().clone();
    tauri::async_runtime::spawn_blocking(move || {
        let mut state = manager.lock().map_err(|_| "插件设置不可用")?;
        f(&mut state)
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
#[specta::specta]
async fn plugin_inventory(plugins: Plugins<'_>) -> Result<Inventory, String> {
    with_plugins(plugins, |m| Ok(m.inventory())).await
}

#[tauri::command]
#[specta::specta]
async fn add_plugin(
    app: tauri::AppHandle,
    plugins: Plugins<'_>,
) -> Result<Option<Inventory>, String> {
    let picked = tauri::async_runtime::spawn_blocking(move || {
        app.dialog()
            .file()
            .set_title("选择计算器插件清单")
            .add_filter("Lua 插件清单", &["json"])
            .blocking_pick_file()
    })
    .await
    .map_err(|e| e.to_string())?;
    let Some(file) = picked else { return Ok(None) };
    let path = file.into_path().map_err(|e| e.to_string())?;
    with_plugins(plugins, move |m| m.add(path)).await.map(Some)
}

#[tauri::command]
#[specta::specta]
async fn change_plugin(plugins: Plugins<'_>, change: Change) -> Result<Inventory, String> {
    with_plugins(plugins, move |m| m.change(change)).await
}

/// The user picks a new archive. No access to a running game, mods list,
/// Steam profile or save directory is required to install the helper.
#[tauri::command]
#[specta::specta]
async fn save_companion(app: tauri::AppHandle, provider: String) -> Result<bool, String> {
    use std::io::{Cursor, Write};
    let plugin = metatorio_bundle::NATIVE
        .iter()
        .find(|p| p.id == provider)
        .ok_or("未安装此插件")?;
    let (folder, files) = plugin.companion.ok_or("该插件没有伴随 Mod")?;
    tauri::async_runtime::spawn_blocking(move || {
        let name = format!("{folder}.zip");
        let Some(file) = app
            .dialog()
            .file()
            .set_title(format!("保存{}伴随 Mod", plugin.title))
            .set_file_name(&name)
            .add_filter("Factorio Mod", &["zip"])
            .blocking_save_file()
        else {
            return Ok(false);
        };
        let path = file.into_path().map_err(|e| e.to_string())?;
        if path.file_name().and_then(|n| n.to_str()) != Some(name.as_str()) {
            return Err(format!("异星工厂根据文件名识别 Mod，请保留名称 {name}"));
        }
        let mut zip = zip::ZipWriter::new(Cursor::new(Vec::new()));
        for (filename, text) in files {
            zip.start_file(
                format!("{folder}/{filename}"),
                zip::write::SimpleFileOptions::default()
                    .compression_method(zip::CompressionMethod::Stored),
            )
            .map_err(|e| e.to_string())?;
            zip.write_all(text.as_bytes()).map_err(|e| e.to_string())?;
        }
        let bytes = zip.finish().map_err(|e| e.to_string())?.into_inner();
        std::fs::write(path, bytes).map_err(|e| e.to_string())?;
        Ok(true)
    })
    .await
    .map_err(|e| e.to_string())?
}
