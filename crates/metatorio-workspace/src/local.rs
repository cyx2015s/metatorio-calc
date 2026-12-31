//! The window chooses a path. Only the native document text is passed to
//! a reader. The same file queue protects rich project editors and tabs.
use crate::{
    DocumentHost, Documents, GameDocumentTicket, Publication,
    files::{self, Binding, DiskVersion, Staged},
};
use metatorio_games::Session;
use metatorio_tasks::Running;
use std::{
    path::PathBuf,
    sync::{Mutex, MutexGuard},
};

/// Wire adapters substitute their own opaque, host-issued file reference.
/// Empty text is a real input, distinct from a request for a starter.
#[derive(serde::Deserialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[serde(untagged, deny_unknown_fields)]
pub enum DocumentSource<F> {
    Text(String),
    File { file: F },
    Starter,
}
impl<F> DocumentSource<F> {
    pub fn resolve<T>(
        self,
        select: impl FnOnce(F) -> Result<T, String>,
    ) -> Result<DocumentSource<T>, String> {
        Ok(match self {
            Self::Text(text) => DocumentSource::Text(text),
            Self::File { file } => DocumentSource::File {
                file: select(file)?,
            },
            Self::Starter => DocumentSource::Starter,
        })
    }
}

#[derive(Debug, Clone, serde::Serialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
pub struct DocumentFile {
    /// Display only. A basename is never used to authorize the next write.
    pub name: String,
    pub protected: bool,
    /// Some readers need a scope or provider selection to reopen the copy.
    pub selection: Option<String>,
    /// The in-memory edit succeeded but the file could not be updated.
    pub error: Option<String>,
}

pub(super) struct LocalFile {
    binding: Binding,
    protected: bool,
    selection: Option<String>,
    error: Option<String>,
}

impl LocalFile {
    pub(super) fn opened(binding: Binding, document: &Session) -> Self {
        Self {
            binding,
            protected: document.protects_source() || !document.writable(),
            selection: None,
            error: None,
        }
    }
    pub(super) fn linked(&self) -> bool {
        !self.protected
    }
    pub(super) fn info(&self) -> DocumentFile {
        DocumentFile {
            name: self
                .binding
                .path()
                .file_name()
                .unwrap_or_default()
                .to_string_lossy()
                .into_owned(),
            protected: self.protected,
            selection: self.selection.clone(),
            error: self.error.clone(),
        }
    }
}

pub(super) async fn read(
    state: &DocumentHost,
    path: PathBuf,
    replace: Option<Publication>,
    run: &Running<'_>,
) -> Result<(String, Binding), String> {
    let mut queue = state.files().lock().await;
    let documents = state.documents.clone();
    run.compute(move || {
        let path = dunce::canonicalize(&path)
            .map_err(|e| format!("无法打开「{}」：{e}", path.display()))?;
        let claim = {
            let all = lock(&documents)?;
            let own = all
                .panel
                .as_ref()
                .filter(|current| Some(current.ticket) == replace)
                .and_then(|panel| panel.file.as_ref())
                .map(|f| &f.binding);
            queue.reserve(&path, own)?
        };
        if !path.is_file() {
            return Err("文档路径不是普通文件".to_owned());
        }
        let text = std::fs::read_to_string(&path)
            .map_err(|e| format!("读取「{}」失败：{e}", path.display()))?;
        let binding = claim.bind(DiskVersion::of(text.as_bytes()));
        Ok((text, binding))
    })
    .await
}

pub(super) fn lock(documents: &Mutex<Documents>) -> Result<MutexGuard<'_, Documents>, String> {
    documents.lock().map_err(|_| "游戏文档锁已损坏".into())
}

/// Save the exact published version. None always means *the current
/// binding*, never a path provided by a document. A picker cancellation
/// must return to the caller without calling this function.
///
/// A failed in-place save returns the live ticket with a file error, so an
/// already committed edit never becomes inaccessible. A failed Save As
/// leaves the previous file and save point alone.
pub async fn persist_game_document(
    state: &DocumentHost,
    session: String,
    destination: Option<PathBuf>,
) -> Result<GameDocumentTicket, String> {
    let mut queue = state.files().lock().await;
    let documents = state.documents.clone();
    let (target, bound, reader) = {
        let mut jobs = lock(&documents)?;
        let live = jobs.current(&session)?;
        let (path, version) = match destination {
            Some(path) => (path, None),
            None => {
                let file = live
                    .file
                    .as_ref()
                    .filter(|f| f.linked())
                    .ok_or("文档尚无可写的原文件，请另存为")?;
                (file.binding.path().to_owned(), Some(file.binding.version()))
            }
        };
        (path, version, live.document().clone())
    };
    // Cancellation of the caller must not release the path while a
    // replacement is pending. No game code or flush runs under the lock.
    tokio::task::spawn_blocking(move || {
        let result = (|| {
            let origin = files::canonical_destination(&target).map_err(|e| e.to_string())?;
            let reservation = {
                let mut jobs = lock(&documents)?;
                let file = jobs.current(&session)?.file.as_ref();
                if file.is_some_and(|f| f.protected && f.binding.path() == origin) {
                    return Err("原件受保护，请另存到不同的文件".to_owned());
                }
                queue.reserve(&origin, file.map(|f| &f.binding))?
            };
            let destination = reservation
                .prepare(&target, bound)
                .map_err(|e| e.to_string())?;
            let copy = reader.save()?;
            let staged = Staged::text(&origin, &copy.document).map_err(|e| e.to_string())?;
            // Hashing an existing file can be slow. If another editor is
            // publishing, discard the check and repeat after the wait.
            loop {
                let checked = destination.check().map_err(|e| e.to_string())?;
                let Ok(mut jobs) = documents.try_lock() else {
                    drop(checked);
                    drop(lock(&documents)?);
                    continue;
                };
                let live = jobs.current(&session)?;
                let binding = checked.publish(staged).map_err(|e| e.to_string())?;
                live.file = Some(LocalFile {
                    binding,
                    protected: false,
                    selection: Some(copy.selection),
                    error: None,
                });
                live.saved = Some(live.revision().created);
                return Ok(live.receipt());
            }
        })();
        result.or_else(|error| {
            let error = format!("保存「{}」失败：{error}", target.display());
            if bound.is_none() {
                return Err(error);
            }
            let mut jobs = lock(&documents)?;
            let live = jobs.current(&session)?;
            live.saved = None;
            if let Some(file) = &mut live.file {
                file.error = Some(error);
            }
            Ok(live.receipt())
        })
    })
    .await
    .map_err(|e| e.to_string())?
}
