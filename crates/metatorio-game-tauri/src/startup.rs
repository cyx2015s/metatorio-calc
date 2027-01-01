//! Disk paths come from the launcher or a trusted native picker. The UI
//! can retry companion selection with the same resource, but cannot send a
//! path or substitute the contents to be written to it.
use std::{path::PathBuf, sync::Mutex};
use tauri::{AppHandle, Manager};
use tauri_plugin_dialog::DialogExt;
use tauri_specta::Event;

/// No game with a source asks the window to choose a reader. No game
/// and no source opens the chooser. Only a native launcher can supply a path.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, specta::Type)]
#[specta(inline)]
pub struct OpenRequest<File> {
    pub game: Option<String>,
    pub source: Option<File>,
}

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
pub(crate) struct OpenRequests(pub Mutex<Vec<OpenRequest<PathBuf>>>);

pub fn request(app: &AppHandle, requests: Result<Vec<OpenRequest<PathBuf>>, String>) {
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
    pub fn take(&self, app: &AppHandle) -> Vec<OpenRequest<ChosenDocument>> {
        let batch = std::mem::take(&mut *self.0.lock().unwrap_or_else(|e| e.into_inner()));
        batch
            .into_iter()
            .map(|entry| OpenRequest {
                game: entry.game,
                source: entry.source.map(|p| ChosenDocument::register(app, p)),
            })
            .collect()
    }
}
#[derive(Debug, Clone, Copy)]
pub enum FileDialog {
    Open,
    SaveAs,
}

/// Optional embedding hook, kept on the native side of the IPC boundary.
pub struct DocumentPicker(Box<dyn Fn(FileDialog) -> Result<Option<PathBuf>, String> + Send + Sync>);

impl DocumentPicker {
    pub fn new(
        choose: impl Fn(FileDialog) -> Result<Option<PathBuf>, String> + Send + Sync + 'static,
    ) -> Self {
        Self(Box::new(choose))
    }
}

impl FileDialog {
    pub(crate) async fn choose(self, app: AppHandle) -> Result<Option<PathBuf>, String> {
        tauri::async_runtime::spawn_blocking(move || {
            if let Some(picker) = app.try_state::<DocumentPicker>() {
                return (picker.inner().0)(self);
            }
            let file = app.dialog().file();
            let picked = match self {
                Self::Open => file.set_title("打开游戏文档").blocking_pick_file(),
                Self::SaveAs => file.set_title("另存游戏文档").blocking_save_file(),
            };
            picked
                .map(|p| p.into_path().map_err(|e| e.to_string()))
                .transpose()
        })
        .await
        .map_err(|e| e.to_string())?
    }
}
