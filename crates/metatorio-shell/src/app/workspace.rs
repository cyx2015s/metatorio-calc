//! The live Factorio editor is optional. Detached game sessions and
//! activity readers do not need an empty World, a catalog or a writer.
use metatorio_runtime::Runtime;
use std::sync::{Mutex, MutexGuard};

pub(super) const NOT_MOUNTED: &str = "此宿主未挂载 Factorio 编辑工作区";
const POISONED: &str = "runtime 锁已损坏（poisoned）";

#[derive(Default)]
pub(crate) struct Workspace(Option<Box<Mutex<Runtime>>>);

impl Workspace {
    pub(super) fn new(runtime: Runtime) -> Self {
        Self(Some(Box::new(Mutex::new(runtime))))
    }

    pub(super) fn mounted(&self) -> Result<&Mutex<Runtime>, &'static str> {
        self.0.as_deref().ok_or(NOT_MOUNTED)
    }

    pub(super) fn get_mut(&mut self) -> Result<&mut Runtime, &'static str> {
        self.0
            .as_deref_mut()
            .ok_or(NOT_MOUNTED)?
            .get_mut()
            .map_err(|_| POISONED)
    }

    pub(crate) fn lock(&self) -> Result<MutexGuard<'_, Runtime>, &'static str> {
        self.mounted()?.lock().map_err(|_| POISONED)
    }

    pub(crate) fn try_lock(&self) -> Result<MutexGuard<'_, Runtime>, &'static str> {
        self.mounted()?.try_lock().map_err(|e| match e {
            std::sync::TryLockError::WouldBlock => "工作区忙",
            std::sync::TryLockError::Poisoned(_) => POISONED,
        })
    }
}
