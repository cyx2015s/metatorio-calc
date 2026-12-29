//! Optional CLI input for the same document tools used by the embedded
//! and standalone hosts. Disk access ends at this boundary. The caller
//! chooses the installed game, never the contents of a document.

use metatorio_games::Games;
use std::{path::PathBuf, sync::Mutex};

#[derive(serde::Serialize, specta::Type)]
pub struct InitialGame {
    pub game: String,
    pub source: Option<InitialSource>,
}

#[derive(serde::Serialize, specta::Type)]
pub struct InitialSource {
    pub name: String,
    pub document: String,
}

/// Install with `Builder::manage` only for an explicit game request.
/// Consume once, so closing a panel or switching games cannot silently
/// reopen the original file over a later selection.
pub struct StartupDocument(Mutex<Option<InitialGame>>);

impl StartupDocument {
    pub fn new(games: &Games, game: String, file: Option<PathBuf>) -> Result<Self, String> {
        // Check that this installation has its own document reader before
        // doing any I/O. Companion choice stays with the normal UI workflow.
        games.companion(&game)?;
        let source = file.map(InitialSource::read).transpose()?;
        Ok(Self(Mutex::new(Some(InitialGame { game, source }))))
    }

    pub(crate) fn take(&self) -> Result<Option<InitialGame>, String> {
        Ok(self.0.lock().map_err(|_| "启动文档不可用")?.take())
    }
}

impl InitialSource {
    fn read(path: PathBuf) -> Result<Self, String> {
        let name = path
            .file_name()
            .ok_or("启动文档缺少文件名")?
            .to_string_lossy()
            .into_owned();
        if !path.is_file() {
            return Err(format!("找不到文档文件 {name}"));
        }
        // Preserve exact UTF-8, including the BOM, line endings and
        // integers that would change on a round trip through JS Number.
        let document = std::fs::read_to_string(&path)
            .map_err(|e| format!("读取启动文档 {name} 失败，请核对 UTF-8 编码和文件权限：{e}"))?;
        Ok(Self { name, document })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pass_the_native_text_once_without_the_launch_directory() {
        let path = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("Cargo.toml");
        let source = InitialSource::read(path).unwrap();
        assert_eq!(source.name, "Cargo.toml");
        assert_eq!(source.document, include_str!("../Cargo.toml"));
        let launch = StartupDocument(Mutex::new(Some(InitialGame {
            game: "other".into(),
            source: Some(source),
        })));
        assert_eq!(launch.take().unwrap().unwrap().game, "other");
        assert!(launch.take().unwrap().is_none());
        assert!(InitialSource::read(PathBuf::from(env!("CARGO_MANIFEST_DIR"))).is_err());
    }
}
