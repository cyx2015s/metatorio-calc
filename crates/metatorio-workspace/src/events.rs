//! Synchronous publication after releasing the document locks. A view owns
//! its subscription. Dropping it releases the callback even if a worker
//! keeps the document host alive. No queue, serialization or replay.
use crate::DocumentHost;
use std::sync::{Arc, Mutex, Weak};

#[derive(Clone, Debug, serde::Serialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
pub struct WorkspaceChange {
    pub game: String,
    pub revision: Option<u64>,
}

type Observer<T> = dyn Fn(&T) + Send + Sync;

#[must_use = "keep the subscription for the lifetime of the view"]
pub struct Subscription {
    _listener: Arc<dyn Send + Sync>,
}

/// A typed publication point owned by its producer. A handler may reenter
/// the editor or add/remove listeners. Handlers already in flight can finish.
pub struct Signal<T>(Mutex<Vec<Weak<Observer<T>>>>);

impl<T> Default for Signal<T> {
    fn default() -> Self {
        Self(Mutex::new(Vec::new()))
    }
}

impl<T> Signal<T> {
    pub fn listen(&self, observe: impl Fn(&T) + Send + Sync + 'static) -> Subscription {
        let listener = Arc::new(observe);
        let weak = Arc::downgrade(&listener);
        let mut slots = self.0.lock().unwrap_or_else(|e| e.into_inner());
        slots.retain(|slot| slot.strong_count() != 0);
        slots.push(weak);
        Subscription {
            _listener: listener,
        }
    }

    pub fn publish(&self, update: &T) {
        let listeners: Vec<_> = self
            .0
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .iter()
            .filter_map(Weak::upgrade)
            .collect();
        for notify in listeners {
            notify(update)
        }
    }
}

impl DocumentHost {
    /// A save, rebinding or history move can change a tab without changing
    /// the serialized data. This is a hint to re-read the workspace.
    pub fn changed(&self, game: &str, revision: Option<u64>) {
        self.changes.publish(&WorkspaceChange {
            game: game.to_owned(),
            revision,
        });
    }
}
