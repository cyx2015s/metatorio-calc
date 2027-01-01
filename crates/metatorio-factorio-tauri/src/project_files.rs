use crate::HostState;
use crate::bindings::{CommandErrorEvent, ProjectOpenRequestedEvent};
use metatorio_factorio_host::app;
use std::{path::PathBuf, sync::Mutex};
use tauri::{AppHandle, Manager};
use tauri_plugin_dialog::DialogExt;
use tauri_specta::Event;

/// 暂存系统文件打开请求，直到前端完成启动并订阅事件。
#[derive(Default)]
pub struct OpenRequests(Mutex<Vec<PathBuf>>);

impl OpenRequests {
    pub fn push(&self, files: impl IntoIterator<Item = PathBuf>) {
        if let Ok(mut pending) = self.0.lock() {
            for file in files {
                if !pending.contains(&file) {
                    pending.push(file);
                }
            }
        }
    }
    pub fn take(&self) -> Result<Vec<String>, String> {
        let paths = std::mem::take(&mut *self.0.lock().map_err(|error| error.to_string())?);
        paths
            .iter()
            .map(|path| app::project_path_text(path).map(str::to_owned))
            .collect::<Result<_, _>>()
            .map_err(|e| format!("未打开本批工程文件。{e}"))
    }
}

pub fn request(app: &AppHandle, files: impl IntoIterator<Item = PathBuf>) {
    app.state::<OpenRequests>().push(files);
    let _ = ProjectOpenRequestedEvent(()).emit(app);
}

pub fn report_error(app: &AppHandle, error: String) {
    let _ = CommandErrorEvent(vec![error.into()]).emit(app);
}

/// OS 文件对话框：选一个工程文件路径。真正的导入走
/// `ApplicationAction::OpenProject` 消息（`RuntimeCommand::LoadProject`），
/// 这样 GUI 与 MCP agent 共用同一条导入路径。
#[tauri::command]
#[specta::specta]
pub(crate) async fn pick_project_file(app: AppHandle) -> Result<Option<String>, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let picked = app
            .dialog()
            .file()
            .add_filter("Metatorio 工程", &["metatorio", "json", "fpp"])
            .blocking_pick_file();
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
pub(crate) fn take_project_open_requests(app: AppHandle) -> Result<Vec<String>, String> {
    app.state::<OpenRequests>().take()
}

#[tauri::command]
#[specta::specta]
pub(crate) async fn open_project_file(
    host: HostState<'_>,
    path: String,
) -> Result<app::ProjectFileOpen, String> {
    app::open_project_file(&host, path).await
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn pending_requests_survive_before_subscription_and_drain_once() {
        let requests = OpenRequests::default();
        requests.push([
            PathBuf::from("中文 空格.metatorio"),
            PathBuf::from("two.json"),
        ]);
        requests.push([PathBuf::from("中文 空格.metatorio")]);
        assert_eq!(
            requests.take().unwrap(),
            ["中文 空格.metatorio", "two.json"]
        );
        assert!(requests.take().unwrap().is_empty());
        requests.push([PathBuf::from("later.metatorio")]);
        assert_eq!(requests.take().unwrap(), ["later.metatorio"]);
    }
}
