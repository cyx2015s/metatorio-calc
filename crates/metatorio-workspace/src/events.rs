//! Invalidate views after publication. Payloads are hints, never a second
//! document store. Consumers re-read tabs or request a delta from the editor.
use crate::DocumentHost;
use std::sync::{Arc, Mutex};

#[derive(Clone, Debug, serde::Serialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
pub struct WorkspaceChange {
    pub game: String,
    pub revision: Option<u64>,
}

type Observer = dyn Fn(&WorkspaceChange) + Send + Sync;
#[derive(Default)]
pub(super) struct Changes(Mutex<Vec<Arc<Observer>>>);

impl DocumentHost {
    /// Listeners live for the lifetime of this host. Capture a weak reference
    /// when calling back into the host.
    pub fn on_change(&self, observe: impl Fn(&WorkspaceChange) + Send + Sync + 'static) {
        self.changes
            .0
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push(Arc::new(observe));
    }
    /// Called by the built-in sessions and mounted editors after releasing
    /// document locks. A save, rebinding or history move can change a tab
    /// even if the serialized contents are identical.
    pub fn changed(&self, game: &str, revision: Option<u64>) {
        let observers = self
            .changes
            .0
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        if !observers.is_empty() {
            let notice = WorkspaceChange {
                game: game.to_owned(),
                revision,
            };
            for send in observers {
                send(&notice)
            }
        }
    }
}
