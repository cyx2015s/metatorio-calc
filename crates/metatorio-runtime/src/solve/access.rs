//! Access is a function of a prototype store and the complete set of
//! reachability choices. A project ID alone cannot name this function.
use super::*;
use std::{collections::VecDeque, sync::Weak};

#[derive(Debug)]
struct Entry {
    store: Weak<PrototypeStore>,
    options: AccessibilityOptions,
    result: Accessibility,
}

#[derive(Debug, Default)]
pub(super) struct Cache(VecDeque<Entry>);

impl Cache {
    // Keep a bounded number of recent scenarios, independent of project,
    // factory count and the number of branches retained by the undo stack.
    const CAPACITY: usize = 8;

    pub(super) fn find(
        &mut self,
        store: &Arc<PrototypeStore>,
        options: &AccessibilityOptions,
    ) -> Option<Accessibility> {
        let ptr = Arc::as_ptr(store);
        let index = self.0.iter().position(|e| {
            e.store.as_ptr() == ptr
                    && e.options == *options
                    // IndexSet equality ignores order. The selector's array
                    // includes these seeds in document order, even on a hit.
                    && e.options.forced_accessible.iter().eq(&options.forced_accessible)
        })?;
        let hit = self.0.remove(index)?;
        let value = hit.result.clone();
        self.0.push_front(hit);
        Some(value)
    }

    fn insert(&mut self, snapshot: &ProjectSnapshot, value: Accessibility) {
        if self
            .find(&snapshot.store, &snapshot.accessibility_options)
            .is_some()
        {
            return;
        }
        self.0.retain(|entry| entry.store.strong_count() > 0);
        if self.0.len() == Self::CAPACITY {
            self.0.pop_back();
        }
        self.0.push_front(Entry {
            store: Arc::downgrade(&snapshot.store),
            options: snapshot.accessibility_options.clone(),
            result: value,
        });
    }
}

impl Runtime {
    /// Publish only the value computed from this snapshot. The caller
    /// cannot pair a factory's guard with an unrelated reachability set.
    /// Never enter a cold initializer while holding the runtime lock.
    ///
    /// ```compile_fail,E0061
    /// fn mix(r: &metatorio_runtime::Runtime, a: &metatorio_runtime::ProjectSnapshot, b: &metatorio_runtime::ProjectSnapshot) {
    ///     r.cache_accessibility_if_current(b, a.resolve_accessibility());
    /// }
    /// ```
    pub fn cache_accessibility_if_current(&self, snapshot: &ProjectSnapshot) -> bool {
        let Some(accessibility) = snapshot.accessibility.get() else {
            return false;
        };
        if self.workspace_id() != snapshot.session
            || self.state.revision() != snapshot.revision
            || self.accessibility_epoch.load(Ordering::SeqCst) != snapshot.accessibility_epoch
            || self.context_generation(snapshot.project) != Some(snapshot.context_generation)
            || !self
                .context_arc(snapshot.project)
                .is_ok_and(|s| Arc::ptr_eq(&s, &snapshot.store))
        {
            return false;
        }
        self.accessibilities
            .lock()
            .unwrap()
            .insert(snapshot, accessibility.clone());
        true
    }
}
