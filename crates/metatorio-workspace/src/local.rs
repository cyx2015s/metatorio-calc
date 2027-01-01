//! The window chooses a path. Only the native document text is passed to
//! a reader. The same file queue protects rich project editors and tabs.
use crate::{
    DocumentHost, GameDocumentTicket,
    files::{Binding, DiskVersion, SaveTarget, Staged},
};
use metatorio_games::Session;
use metatorio_tasks::Running;
use std::path::PathBuf;

/// A picker can read the current file. Opening a menu choice must read
/// exactly the bytes from which the choices were produced. The opaque tag
/// stays on the host side of the game reader and is never parsed by UI code.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize, Default)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[serde(untagged)]
pub enum FileRead {
    Pinned(String),
    #[default]
    Latest,
}

/// Wire adapters substitute their own opaque, host-issued file reference.
/// Empty text is a real input, distinct from a request for a starter.
#[derive(serde::Deserialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[serde(untagged, deny_unknown_fields)]
pub enum DocumentSource<F> {
    Text(String),
    File { file: F, version: FileRead },
    Starter,
}
impl<F> DocumentSource<F> {
    pub fn resolve<T>(
        self,
        select: impl FnOnce(F) -> Result<T, String>,
    ) -> Result<DocumentSource<T>, String> {
        Ok(match self {
            Self::Text(text) => DocumentSource::Text(text),
            Self::File { file, version } => DocumentSource::File {
                file: select(file)?,
                version,
            },
            Self::Starter => DocumentSource::Starter,
        })
    }
}

#[derive(Debug, Clone, serde::Serialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
pub struct DocumentFile {
    /// Session-local identity. A Save As can change it without an edit.
    pub binding: String,
    /// Display only. A basename is never used to authorize the next write.
    pub name: String,
    pub protected: bool,
    /// Some readers need a scope or provider selection to reopen the copy.
    pub selection: Option<String>,
    /// The in-memory edit succeeded but the file could not be updated.
    pub error: Option<String>,
}

impl Binding {
    pub(super) fn opened(mut self, document: &Session) -> Self {
        self.protect(document.protects_source() || !document.writable());
        self
    }
}

#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(serde::Serialize, Debug)]
pub struct GameDocumentMenu {
    pub choices: Vec<metatorio_games::SelectionChoice>,
    /// Opaque file revision to echo when opening the selected entry.
    pub version: FileRead,
}

/// Preflight does not bind a tab or touch its history. A native path is
/// reread on open, before companion selection, and must still match.
pub async fn game_document_menu(
    state: &DocumentHost,
    run_id: String,
    game: String,
    document: DocumentSource<PathBuf>,
) -> Result<GameDocumentMenu, String> {
    let games = state.games()?;
    let running = state.tasks().begin(&run_id)?;
    let (text, version) = match document {
        DocumentSource::File { file, version } => {
            let (text, binding) = read(state, file, version, &running).await?;
            (Some(text), FileRead::Pinned(binding.version().tag()))
        }
        DocumentSource::Text(text) => (Some(text), FileRead::Latest),
        DocumentSource::Starter => (None, FileRead::Latest),
    };
    running
        .compute(move || {
            let text = match text {
                Some(text) => text,
                None => games.example(&game, "{}")?,
            };
            let choices = games.document_menu(&game, &text)?;
            Ok::<_, String>(GameDocumentMenu { choices, version })
        })
        .await
}

pub(super) async fn read(
    state: &DocumentHost,
    path: PathBuf,
    expected: FileRead,
    run: &Running<'_>,
) -> Result<(String, Binding), String> {
    let mut queue = state.files().lock().await;
    run.compute(move || {
        let path = dunce::canonicalize(&path)
            .map_err(|e| format!("无法打开「{}」：{e}", path.display()))?;
        let claim = queue.reserve(&path, None)?;
        if !path.is_file() {
            return Err("文档路径不是普通文件".to_owned());
        }
        let text = std::fs::read_to_string(&path)
            .map_err(|e| format!("读取「{}」失败：{e}", path.display()))?;
        let version = DiskVersion::of(text.as_bytes());
        if let FileRead::Pinned(tag) = expected
            && tag != version.tag()
        {
            return Err("选择读取范围后文件已变化，请重新打开并确认范围".into());
        }
        let binding = claim.bind(version);
        Ok((text, binding))
    })
    .await
}

impl crate::TabStore for crate::Editor<crate::Documents> {
    fn tabs(&self, wait: bool, out: &mut Vec<GameDocumentTicket>) -> Result<(), String> {
        self.read(wait, |live| {
            out.extend(live.tabs.iter().map(|tab| tab.receipt()));
            Ok(())
        })
    }

    fn assets(&self, game: &str, scope: &str) -> Result<Option<metatorio_games::Assets>, String> {
        let mut live = self.lock()?;
        let tab = live.current(scope)?;
        if tab.game != game {
            return Err(crate::STALE.to_owned());
        }
        Ok(tab.document().assets().cloned())
    }

    fn close(&self, expected: &crate::TabStamp) -> Result<Option<u64>, String> {
        let mut live = self.lock()?;
        expected.verify(&live.current(&expected.session)?.receipt())?;
        let removed = live.remove(&expected.session);
        drop(live);
        drop(removed);
        Ok(None)
    }

    fn persist(
        &self,
        queue: &mut crate::files::Directory,
        expected: &crate::TabStamp,
        destination: Option<PathBuf>,
    ) -> Result<GameDocumentTicket, String> {
        let target = {
            let mut documents = self.lock()?;
            let live = documents.current(&expected.session)?;
            expected.verify(&live.receipt())?;
            match destination {
                Some(path) => SaveTarget::selected(path),
                None => live
                    .file
                    .as_ref()
                    .and_then(Binding::target)
                    .ok_or("文档尚无可写的原文件，请另存为")?,
            }
        };
        let result = (|| {
            let (plan, reader) = target.prepare(|origin| {
                let mut jobs = self.lock()?;
                let live = jobs.current(&expected.session)?;
                expected.verify(&live.receipt())?;
                let file = live.file.as_ref();
                if file.is_some_and(|f| !f.linked() && f.path() == origin) {
                    return Err("原件受保护，请另存到不同的文件".to_owned());
                }
                Ok((queue.reserve(origin, file)?, live.document().clone()))
            })?;
            let copy = reader.save()?;
            let staged = Staged::text(plan.path(), &copy.document).map_err(|e| e.to_string())?;
            plan.commit(self, staged, |jobs, pending| {
                let live = jobs.current(&expected.session)?;
                expected.verify(&live.receipt())?;
                let mut binding = pending.publish().map_err(|e| e.to_string())?;
                binding.selection(copy.selection);
                live.file = Some(binding);
                live.saved = Some(live.revision().created);
                Ok(live.receipt())
            })
        })();
        result.or_else(|error| {
            if !target.is_bound() {
                return Err(format!("保存「{}」失败：{error}", target.path().display()));
            }
            let mut jobs = self.lock()?;
            let live = jobs.current(&expected.session)?;
            expected.verify(&live.receipt())?;
            live.saved = None;
            if let Some(file) = &mut live.file {
                file.failed(error.clone());
            }
            Err(error)
        })
    }
}
