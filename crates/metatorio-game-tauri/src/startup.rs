//! Only native pickers, file drops and the OS launcher supply paths.
//! A webview receives a handle scoped to the chosen file.
use std::{path::PathBuf, sync::Mutex};
use tauri::{AppHandle, Manager};
use tauri_plugin_dialog::DialogExt;
use tauri_specta::Event;

#[derive(serde::Serialize, specta::Type)]
pub struct ChosenDocument {
    pub name: String,
    pub file: u32,
}

struct PickedFile(PathBuf);
impl tauri::Resource for PickedFile {}

impl ChosenDocument {
    pub(crate) fn register(app: &AppHandle, path: PathBuf) -> Self {
        let name = path
            .file_name()
            .unwrap_or(path.as_os_str())
            .to_string_lossy()
            .into_owned();
        let file = app.resources_table().add(PickedFile(path));
        Self { name, file }
    }

    pub fn resolve(app: &AppHandle, file: u32) -> Result<PathBuf, String> {
        app.resources_table()
            .get::<PickedFile>(file)
            .map(|p| p.0.clone())
            .map_err(|_| "文件选择已失效，请重新选择".to_owned())
    }
}

#[derive(Debug, Clone, serde::Serialize, specta::Type, tauri_specta::Event)]
#[serde(transparent)]
#[tauri_specta(event_name = "documents-requested")]
pub(crate) struct DocumentsRequestedEvent(Option<String>);

/// The OS can deliver files before the client subscribes. Store the
/// actual paths here until the single desktop window takes ownership.
pub(crate) struct OpenRequests(pub Mutex<Vec<PathBuf>>);

pub fn request(app: &AppHandle, requests: Result<Vec<PathBuf>, String>) {
    use tauri::Emitter;
    let error = match requests {
        Err(message) => Some(message),
        Ok(incoming) if incoming.is_empty() => return,
        Ok(incoming) => {
            let inbox = app.state::<OpenRequests>();
            let mut pending = inbox.0.lock().unwrap_or_else(|e| e.into_inner());
            for entry in incoming {
                if !pending.contains(&entry) {
                    pending.push(entry);
                }
            }
            None
        }
    };
    let _ = app.emit(DocumentsRequestedEvent::NAME, error);
}

impl OpenRequests {
    pub fn take(&self, app: &AppHandle) -> Vec<ChosenDocument> {
        let batch = std::mem::take(&mut *self.0.lock().unwrap_or_else(|e| e.into_inner()));
        batch
            .into_iter()
            .map(|path| ChosenDocument::register(app, path))
            .collect()
    }
}
#[derive(Debug, Clone, Copy)]
pub enum FileDialog {
    Open,
    SaveAs,
}

impl FileDialog {
    pub(crate) async fn choose(self, app: AppHandle) -> Result<Option<PathBuf>, String> {
        tauri::async_runtime::spawn_blocking(move || {
            let file = app.dialog().file();
            let picked = match self {
                Self::Open => file.set_title("打开工程").blocking_pick_file(),
                Self::SaveAs => file.set_title("工程另存为").blocking_save_file(),
            };
            picked
                .map(|p| p.into_path().map_err(|e| e.to_string()))
                .transpose()
        })
        .await
        .map_err(|e| e.to_string())?
    }
}
