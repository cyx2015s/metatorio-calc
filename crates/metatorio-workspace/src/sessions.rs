//! A window has one set of editable documents, regardless of its renderers.
//! Registered editors keep their own data and history. A tab read projects
//! them under the same lock as a write; it never reconciles a second model.

use crate::{DocumentHost, GameDocumentTicket};
use metatorio_games::{AssetKey, Assets};
use std::sync::{
    Arc, Mutex, MutexGuard, OnceLock, TryLockError,
    atomic::{AtomicBool, Ordering},
};

const BUSY: &str = "工作区忙";
const CLOSING: &str = "窗口正在退出，工作区暂不可用";
const POISONED: &str = "文档锁已损坏";

/// A reservation covers *all* editors. Check after acquiring a lock so that
/// a writer already waiting when the user approved closing is also stopped.
pub struct Editor<T> {
    value: Arc<Mutex<T>>,
    closing: Arc<AtomicBool>,
}

impl<T> Clone for Editor<T> {
    fn clone(&self) -> Self {
        Self {
            value: self.value.clone(),
            closing: self.closing.clone(),
        }
    }
}

impl<T> Editor<T> {
    pub(super) fn new(value: T, closing: Arc<AtomicBool>) -> Self {
        Self {
            value: Arc::new(Mutex::new(value)),
            closing,
        }
    }
    /// Read-only publication for rendering or exit review, including while
    /// the exit gate prevents writers from entering the editor.
    pub fn read<R>(
        &self,
        wait: bool,
        read: impl FnOnce(&T) -> Result<R, String>,
    ) -> Result<R, String> {
        let live = snapshot(&self.value, wait)?;
        read(&live)
    }

    fn admit<'a>(&self, lock: MutexGuard<'a, T>) -> Result<MutexGuard<'a, T>, &'static str> {
        if self.closing.load(Ordering::Acquire) {
            return Err(CLOSING);
        }
        Ok(lock)
    }
    pub fn lock(&self) -> Result<MutexGuard<'_, T>, &'static str> {
        self.admit(self.value.lock().map_err(|_| POISONED)?)
    }
    pub fn available(&self) -> Result<Option<MutexGuard<'_, T>>, &'static str> {
        match self.value.try_lock() {
            Ok(lock) => self.admit(lock).map(Some),
            Err(TryLockError::WouldBlock) => Ok(None),
            Err(TryLockError::Poisoned(_)) => Err(POISONED),
        }
    }
    pub fn try_lock(&self) -> Result<MutexGuard<'_, T>, &'static str> {
        self.available()?.ok_or(BUSY)
    }

    /// Never carry a filesystem check across a wait for an editor lock.
    pub fn commit_after_check<V, S>(
        &self,
        mut check: impl FnMut() -> V,
        publish: impl FnOnce(&mut T, V) -> Result<S, String>,
    ) -> Result<S, String> {
        loop {
            let proof = check();
            if let Some(mut live) = self.available()? {
                return publish(&mut live, proof);
            }
            drop(proof);
            drop(self.lock()?);
        }
    }
}

// A native frame and close approval must never block on another reader.
// IPC can wait on a worker, avoiding a missed update during a concurrent edit.
fn snapshot<T>(state: &Mutex<T>, wait: bool) -> Result<MutexGuard<'_, T>, String> {
    if wait {
        state.lock().map_err(|_| POISONED.into())
    } else {
        state.try_lock().map_err(|_| BUSY.into())
    }
}

/// One document store can expose several tabs sharing a model and a history.
/// A new game normally uses the built-in store for immutable game sessions.
/// Implement this only when the game's editor owns the live documents.
pub trait TabStore: Send + Sync + 'static {
    fn tabs(&self, wait: bool, out: &mut Vec<GameDocumentTicket>) -> Result<(), String>;

    /// Called off the UI thread, with the workspace file queue held. Recheck
    /// the displayed stamp before staging and again before publishing.
    fn persist(
        &self,
        directory: &mut crate::files::Directory,
        expected: &TabStamp,
        destination: Option<std::path::PathBuf>,
    ) -> Result<GameDocumentTicket, String>;

    /// Discard only the indicated publication. A structured editor can
    /// return a revision to invalidate other views of the same model.
    fn close(&self, expected: &TabStamp) -> Result<Option<u64>, String>;

    fn assets(&self, _game: &str, _scope: &str) -> Result<Option<Assets>, String> {
        Ok(None)
    }
}

pub(super) struct EditorSlot {
    pub game: String,
    store: OnceLock<Arc<dyn TabStore>>,
}

impl EditorSlot {
    pub(super) fn new(game: &str) -> Self {
        Self {
            game: game.to_owned(),
            store: OnceLock::new(),
        }
    }
}

/// Capture exactly what was displayed, including changes in save status that
/// do not advance the content revision (e.g. a failed automatic save).
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(serde::Serialize, serde::Deserialize, Debug, PartialEq, Eq, Clone)]
#[serde(deny_unknown_fields)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct TabStamp {
    pub game: String,
    pub id: String,
    pub session: String,
    pub modified: bool,
    pub binding: Option<String>,
}

impl GameDocumentTicket {
    pub fn stamp(&self) -> TabStamp {
        self.into()
    }
}

impl TabStamp {
    pub fn verify(&self, actual: &GameDocumentTicket) -> Result<(), String> {
        if self == &actual.stamp() {
            Ok(())
        } else {
            Err(crate::STALE.into())
        }
    }
}

impl From<&GameDocumentTicket> for TabStamp {
    fn from(t: &GameDocumentTicket) -> Self {
        Self {
            game: t.game.clone(),
            id: t.id.clone(),
            session: t.session.clone(),
            modified: t.modified,
            binding: t.file.as_ref().map(|f| f.binding.clone()),
        }
    }
}

#[derive(serde::Serialize, Debug)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
pub struct WorkspaceTabs {
    pub editors: Vec<String>,
    pub tabs: Vec<GameDocumentTicket>,
}

/// Stable within an open workspace. The session token changes on edit,
/// and IDs from different mounted editors are allowed to coincide.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct TabId {
    pub game: String,
    pub id: String,
}

impl TabId {
    pub fn matches(&self, tab: &GameDocumentTicket) -> bool {
        self.id == tab.id && self.game == tab.game
    }
}

impl From<&GameDocumentTicket> for TabId {
    fn from(tab: &GameDocumentTicket) -> Self {
        Self {
            game: tab.game.clone(),
            id: tab.id.clone(),
        }
    }
}

impl WorkspaceTabs {
    pub fn get(&self, key: &TabId) -> Option<&GameDocumentTicket> {
        self.tabs.iter().find(|tab| key.matches(tab))
    }

    pub fn stamps(&self) -> Vec<TabStamp> {
        self.tabs.iter().map(TabStamp::from).collect()
    }
}

#[must_use]
pub struct WorkspaceExit(Arc<AtomicBool>);

impl Drop for WorkspaceExit {
    fn drop(&mut self) {
        self.0.store(false, Ordering::Release);
    }
}

impl DocumentHost {
    /// Register a game with a live editor (e.g. a multi-project ECS world).
    /// The editor is the sole writer for this game's documents in this host.
    pub fn mount<T: Send + 'static, S: TabStore>(
        &self,
        game: &str,
        value: T,
        build: impl FnOnce(Editor<T>) -> S,
    ) -> Result<Editor<T>, String> {
        let slot = self
            .editors
            .iter()
            .find(|slot| slot.game == game)
            .ok_or_else(|| format!("未安装游戏 {game}"))?;
        let editor = Editor::new(value, self.documents.closing.clone());
        let store = Arc::new(build(editor.clone()));
        let sheets = self.documents.lock()?;
        if sheets.tabs.iter().any(|tab| tab.game == game) {
            return Err(format!("游戏 {game} 已有编辑器或打开的文档"));
        }
        // Only installation writes this slot. Readers and other plugins
        // can already share the host without obtaining a mutable registry.
        slot.store
            .set(store)
            .map_err(|_| format!("游戏 {game} 已有编辑器"))?;
        drop(sheets);
        self.changed(game, None);
        Ok(editor)
    }

    fn editor(&self, game: &str) -> Option<&Arc<dyn TabStore>> {
        self.editors
            .iter()
            .find(|slot| slot.game == game)?
            .store
            .get()
    }

    fn store(&self, game: &str) -> Arc<dyn TabStore> {
        self.editor(game)
            .cloned()
            .unwrap_or_else(|| self.documents.clone())
    }

    /// A user-initiated write names a particular publication and binding.
    /// Closing after save consumes the newly issued stamp, never a later edit.
    /// The blocking job owns the file reservation even if its caller leaves.
    pub async fn persist_tab(
        &self,
        expected: TabStamp,
        destination: Option<std::path::PathBuf>,
        close: bool,
    ) -> Result<GameDocumentTicket, String> {
        let store = self.store(&expected.game);
        let mut files = self.files.lock().await;
        let changes = self.changes.clone();
        tokio::task::spawn_blocking(move || {
            let saved = store.persist(&mut files, &expected, destination);
            let mut revision = None;
            let result = saved.and_then(|ticket| {
                if close {
                    if ticket.modified {
                        return Err("保存期间文档已修改，已保留文档，请重新保存后关闭。".into());
                    }
                    revision = store.close(&ticket.stamp())?;
                }
                Ok(ticket)
            });
            drop(files);
            // A failed write may have detached a destination or made a
            // previously clean tab dirty. Refresh status on either outcome.
            changes.publish(&crate::WorkspaceChange {
                game: expected.game,
                revision,
            });
            result
        })
        .await
        .map_err(|e| e.to_string())?
    }

    pub fn close_tab(&self, expected: &TabStamp) -> Result<(), String> {
        let revision = self.store(&expected.game).close(expected)?;
        self.changed(&expected.game, revision);
        Ok(())
    }

    /// Resolve an opaque asset only in its owning game and current scope.
    /// A live editor selects its own catalog. For native documents the stamp
    /// selects an immutable revision. Never perform image I/O under a lock.
    pub fn asset(
        &self,
        game: &str,
        scope: &str,
        key: &AssetKey,
    ) -> Result<Option<Vec<u8>>, String> {
        match self.store(game).assets(game, scope)? {
            Some(assets) => assets.png(key),
            None => Ok(None),
        }
    }

    pub fn mounted(&self, game: &str) -> bool {
        self.editor(game).is_some()
    }

    fn collect(&self, wait: bool) -> Result<WorkspaceTabs, String> {
        let mut tabs = Vec::new();
        // Synchronize with mounting before asking any plugin to publish.
        // No host lock is held while calling into another editor.
        self.documents.tabs(wait, &mut tabs)?;
        let sheets = tabs.len();
        let mut editors = Vec::new();
        for slot in &self.editors {
            if let Some(store) = slot.store.get() {
                store.tabs(wait, &mut tabs)?;
                editors.push(slot.game.clone());
            }
        }
        tabs.rotate_left(sheets);
        Ok(WorkspaceTabs { editors, tabs })
    }

    pub fn tabs(&self) -> Result<WorkspaceTabs, String> {
        if self.documents.closing.load(Ordering::Acquire) {
            return Err(CLOSING.into());
        }
        self.collect(false)
    }

    pub fn read_tabs(&self) -> Result<WorkspaceTabs, String> {
        let tabs = self.collect(true)?;
        if self.documents.closing.load(Ordering::Acquire) {
            return Err(CLOSING.into());
        }
        Ok(tabs)
    }

    pub fn prepare_exit(&self, expected: &[TabStamp]) -> Result<WorkspaceExit, String> {
        let _idle = self
            .files
            .try_lock()
            .map_err(|_| "文件正在读写，请稍后重试")?;
        let gate = &self.documents.closing;
        gate.compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .map_err(|_| CLOSING)?;
        let reservation = WorkspaceExit(gate.clone());
        if self.collect(false)?.stamps() != expected {
            return Err("文档或保存状态已更改，请核对最新内容后重试".into());
        }
        Ok(reservation)
    }
}
