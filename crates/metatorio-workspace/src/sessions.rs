//! A window has one set of editable documents, regardless of its renderers.
//! Registered editors keep their own data and history. A tab read projects
//! them under the same lock as a write; it never reconciles a second model.

use crate::{DocumentHost, GameDocumentTicket};
use metatorio_games::{AssetKey, Assets};
use std::sync::{
    Arc, Mutex, MutexGuard, TryLockError,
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

type Collect = dyn Fn(&mut Vec<GameDocumentTicket>, bool) -> Result<(), String> + Send + Sync;
pub(super) struct Registration {
    pub game: &'static str,
    collect: Box<Collect>,
    assets: Box<dyn Fn(&str) -> Option<Assets> + Send + Sync>,
}

/// Capture exactly what was displayed, including changes in save status that
/// do not advance the content revision (e.g. a failed automatic save).
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(serde::Serialize, serde::Deserialize, Debug, PartialEq, Eq, Clone)]
#[serde(deny_unknown_fields)]
pub struct TabStamp {
    pub game: String,
    pub id: String,
    pub session: String,
    pub modified: bool,
    pub binding: Option<String>,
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
    pub fn mount<T: Send + 'static>(
        &mut self,
        game: &'static str,
        value: T,
        assets: impl Fn(&str) -> Option<Assets> + Send + Sync + 'static,
        tabs: impl Fn(&T, &mut Vec<GameDocumentTicket>) -> Result<(), String> + Send + Sync + 'static,
    ) -> Result<Editor<T>, String> {
        if self.mounted(game) || self.tabs()?.tabs.iter().any(|t| t.game == game) {
            return Err(format!("游戏 {game} 已有编辑器或打开的文档"));
        }
        let editor = Editor::new(value, self.documents.closing.clone());
        let state = editor.value.clone();
        self.editors.push(Registration {
            game,
            assets: Box::new(assets),
            collect: Box::new(move |out, wait| {
                let guard = snapshot(&state, wait)?;
                tabs(&guard, out)
            }),
        });
        Ok(editor)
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
        let reader = if let Some(editor) = self.editors.iter().find(|e| e.game == game) {
            (editor.assets)(scope)
        } else {
            let mut documents = self.documents()?;
            let live = documents.current(scope)?;
            if live.game != game {
                return Err(crate::STALE.into());
            }
            live.document().assets().cloned()
        };
        match reader {
            Some(assets) => assets.png(key),
            None => Ok(None),
        }
    }

    pub fn mounted(&self, game: &str) -> bool {
        self.editors.iter().any(|e| e.game == game)
    }

    fn collect(&self, wait: bool) -> Result<WorkspaceTabs, String> {
        let mut tabs = Vec::new();
        for editor in &self.editors {
            (editor.collect)(&mut tabs, wait)?;
        }
        let jobs = snapshot(&self.documents.value, wait)?;
        tabs.extend(jobs.tabs.iter().map(|doc| doc.receipt()));
        Ok(WorkspaceTabs {
            editors: self.editors.iter().map(|e| e.game.to_owned()).collect(),
            tabs,
        })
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
