//! An independent document host has no mounted project workspace.
//! Every writer (including external commands and background jobs) acquires
//! the same gate. Exit is the only operation which can pause it.
use super::{AppState, DocumentCursor, ProjectId};
use metatorio_runtime::Runtime;
use std::sync::{
    Arc, Mutex, MutexGuard, TryLockError,
    atomic::{AtomicBool, Ordering},
};

pub(super) const NOT_MOUNTED: &str = "此宿主未挂载 Factorio 编辑工作区";
const POISONED: &str = "runtime 锁已损坏（poisoned）";
const CLOSING: &str = "窗口正在退出，工作区暂不可用";

#[derive(Default)]
pub(crate) struct Workspace(Option<Box<Mounted>>);

struct Mounted {
    runtime: Mutex<Runtime>,
    closing: Arc<AtomicBool>,
}

impl Workspace {
    pub(super) fn new(runtime: Runtime) -> Self {
        Self(Some(Box::new(Mounted {
            runtime: Mutex::new(runtime),
            closing: Arc::default(),
        })))
    }

    fn editor(&self) -> Result<&Mounted, &'static str> {
        self.0.as_deref().ok_or(NOT_MOUNTED)
    }

    pub(super) fn mounted(&self) -> Result<(), &'static str> {
        self.editor().map(|_| ())
    }

    pub(super) fn get_mut(&mut self) -> Result<&mut Runtime, &'static str> {
        let editor = self.0.as_deref_mut().ok_or(NOT_MOUNTED)?;
        if editor.closing.load(Ordering::Acquire) {
            return Err(CLOSING);
        }
        editor.runtime.get_mut().map_err(|_| POISONED)
    }

    pub(crate) fn lock(&self) -> Result<MutexGuard<'_, Runtime>, &'static str> {
        let editor = self.editor()?;
        let guard = editor.runtime.lock().map_err(|_| POISONED)?;
        // Check after acquiring the lock, including writers already waiting
        // when the window made its final decision.
        if editor.closing.load(Ordering::Acquire) {
            return Err(CLOSING);
        }
        Ok(guard)
    }

    fn available(&self) -> Result<Option<MutexGuard<'_, Runtime>>, &'static str> {
        let editor = self.editor()?;
        match editor.runtime.try_lock() {
            Ok(_) if editor.closing.load(Ordering::Acquire) => Err(CLOSING),
            Ok(runtime) => Ok(Some(runtime)),
            Err(TryLockError::WouldBlock) => Ok(None),
            Err(TryLockError::Poisoned(_)) => Err(POISONED),
        }
    }

    pub(crate) fn try_lock(&self) -> Result<MutexGuard<'_, Runtime>, &'static str> {
        self.available()?.ok_or("工作区忙")
    }
}

/// Hold only for the final close or installation. No document lock is
/// retained across a system call. Dropping a rejected exit restores access.
#[must_use]
pub struct WorkspaceExit(Arc<AtomicBool>);

impl Drop for WorkspaceExit {
    fn drop(&mut self) {
        self.0.store(false, Ordering::Release);
    }
}

impl AppState {
    /// Pin a read snapshot and its version/guards under the same short lock.
    /// A busy writer returns None. The native host can reuse its last frame.
    pub fn try_read<T>(&self, read: impl FnOnce(&Runtime) -> T) -> Result<Option<T>, String> {
        Ok(self.runtime.available()?.map(|runtime| read(&runtime)))
    }

    /// The UI authorizes exactly the snapshot and unsaved projects it
    /// displayed. A failed save can change dirty status without a revision.
    pub fn prepare_workspace_exit(
        &self,
        expected: &DocumentCursor,
        dirty: &[ProjectId],
    ) -> Result<WorkspaceExit, String> {
        let _idle = self
            .documents()
            .files()
            .try_lock()
            .map_err(|_| "工程文件正在读写，请稍后重试")?;
        let runtime = self.runtime.try_lock()?;
        if runtime.workspace_id().wire_session() != expected.session
            || runtime.state().revision() != expected.revision
            || runtime.state().dirty_projects() != &dirty.iter().copied().collect()
        {
            return Err("工程或保存状态已更改，请核对最新内容后重试".into());
        }
        let closing = self.runtime.editor()?.closing.clone();
        closing.store(true, Ordering::Release);
        Ok(WorkspaceExit(closing))
    }
}
