//! Disk paths come from the launcher or a trusted native picker. The UI
//! can retry companion selection with the same resource, but cannot send a
//! path or substitute the contents to be written to it.
use metatorio_games::Games;
use std::{path::PathBuf, sync::Mutex};
use tauri::{AppHandle, Manager};
use tauri_plugin_dialog::DialogExt;

#[derive(serde::Serialize, specta::Type)]
pub struct InitialGame {
    pub game: Option<String>,
    pub source: Option<ChosenDocument>,
}

#[derive(serde::Serialize, specta::Type)]
pub struct ChosenDocument {
    pub name: String,
    pub file: u32,
}

struct PickedFile(PathBuf);
impl tauri::Resource for PickedFile {}

impl ChosenDocument {
    pub(crate) fn register(app: &AppHandle, path: PathBuf) -> Result<Self, String> {
        let name = path
            .file_name()
            .ok_or("文档缺少文件名")?
            .to_string_lossy()
            .into_owned();
        let file = app.resources_table().add(PickedFile(path));
        Ok(Self { name, file })
    }

    pub(crate) fn resolve(app: &AppHandle, file: u32) -> Result<PathBuf, String> {
        app.resources_table()
            .get::<PickedFile>(file)
            .map(|p| p.0.clone())
            .map_err(|_| "文件选择已失效，请重新选择".to_owned())
    }
}

struct Launch {
    game: Option<String>,
    file: Option<PathBuf>,
}

/// Consume once, so remounting a panel cannot reopen the launch file.
pub struct StartupDocument(Mutex<Option<Launch>>);

impl StartupDocument {
    pub fn chooser() -> Self {
        Self(Mutex::new(Some(Launch {
            game: None,
            file: None,
        })))
    }

    pub fn new(games: &Games, game: String, file: Option<PathBuf>) -> Result<Self, String> {
        games.companion(&game)?;
        if let Some(path) = &file
            && !path.is_file()
        {
            return Err(format!("找不到文档文件 {}", path.display()));
        }
        Ok(Self(Mutex::new(Some(Launch {
            game: Some(game),
            file,
        }))))
    }

    pub(crate) fn take(&self, app: &AppHandle) -> Result<Option<InitialGame>, String> {
        let entry = self.0.lock().map_err(|_| "启动文档不可用")?.take();
        entry
            .map(|Launch { game, file }| {
                Ok(InitialGame {
                    game,
                    source: file.map(|p| ChosenDocument::register(app, p)).transpose()?,
                })
            })
            .transpose()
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
