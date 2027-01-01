//! Storage of the ordered production rows in an immutable document view.
//! The World owns row entities. History checkpoints and worker snapshots
//! may share this view until a transaction actually changes its contents.
use std::{
    ops::{Deref, DerefMut},
    sync::Arc,
};

/// The project-file and IPC representation is an ordinary array.
/// Use `vec![...].into()` or `iter.collect()` to initialize it.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(transparent)]
pub struct MechanicRows<T>(Arc<Vec<T>>);

impl<T> Default for MechanicRows<T> {
    fn default() -> Self {
        Self(Arc::default())
    }
}

impl<T> MechanicRows<T> {
    /// Cleanup probes start with a shared frozen table. Keep the shared
    /// handle for a no-op and never clone a row the probe will discard.
    pub fn retain(&mut self, mut keep: impl FnMut(&T) -> bool)
    where
        T: Clone,
    {
        if let Some(rows) = Arc::get_mut(&mut self.0) {
            rows.retain(keep);
            return;
        }
        let Some(first) = self.iter().position(|row| !keep(row)) else {
            return;
        };
        let mut rows = self[..first].to_vec();
        rows.extend(self[first + 1..].iter().filter(|row| keep(row)).cloned());
        *self = rows.into();
    }

    /// Discarding an entire shared view must not first copy all its rows.
    pub fn clear(&mut self) {
        if let Some(rows) = Arc::get_mut(&mut self.0) {
            rows.clear();
        } else {
            *self = Vec::new().into();
        }
    }
}

impl<T> From<Vec<T>> for MechanicRows<T> {
    fn from(rows: Vec<T>) -> Self {
        Self(Arc::new(rows))
    }
}

impl<T> FromIterator<T> for MechanicRows<T> {
    fn from_iter<I: IntoIterator<Item = T>>(rows: I) -> Self {
        Self::from(Vec::from_iter(rows))
    }
}

impl<T> Deref for MechanicRows<T> {
    type Target = Vec<T>;

    fn deref(&self) -> &Vec<T> {
        &self.0
    }
}

impl<T: Clone> DerefMut for MechanicRows<T> {
    fn deref_mut(&mut self) -> &mut Vec<T> {
        Arc::make_mut(&mut self.0)
    }
}

impl<'a, T> IntoIterator for &'a MechanicRows<T> {
    type Item = &'a T;
    type IntoIter = std::slice::Iter<'a, T>;

    fn into_iter(self) -> Self::IntoIter {
        self.iter()
    }
}

impl<'a, T: Clone> IntoIterator for &'a mut MechanicRows<T> {
    type Item = &'a mut T;
    type IntoIter = std::slice::IterMut<'a, T>;

    fn into_iter(self) -> Self::IntoIter {
        self.iter_mut()
    }
}

impl<T: Clone> IntoIterator for MechanicRows<T> {
    type Item = T;
    type IntoIter = std::vec::IntoIter<T>;

    fn into_iter(self) -> Self::IntoIter {
        Arc::unwrap_or_clone(self.0).into_iter()
    }
}

/// A generation can have two consumers: a complete ordered list (editing,
/// planning and file export) and a compact list for numerical solves. Hold
/// weak references only. When every row is enabled both views share storage.
#[derive(Clone)]
pub struct FrozenRows<T>(Arc<std::sync::Mutex<Frozen<T>>>);

struct Frozen<T> {
    all: std::sync::Weak<Vec<T>>,
    active: std::sync::Weak<Vec<T>>,
}

impl<T> Default for FrozenRows<T> {
    fn default() -> Self {
        Self(Arc::new(std::sync::Mutex::new(Frozen {
            all: std::sync::Weak::new(),
            active: std::sync::Weak::new(),
        })))
    }
}
impl<T> FrozenRows<T> {
    pub fn shares(&self, rows: &MechanicRows<T>) -> bool {
        let slot = self.0.lock().unwrap_or_else(|e| e.into_inner());
        let ptr = Arc::as_ptr(&rows.0);
        slot.all.as_ptr() == ptr || slot.active.as_ptr() == ptr
    }

    pub fn view(
        &self,
        active_only: bool,
        build: impl FnOnce() -> (Vec<T>, bool),
    ) -> MechanicRows<T> {
        let mut slot = self.0.lock().unwrap_or_else(|e| e.into_inner());
        let current = if active_only { &slot.active } else { &slot.all };
        if let Some(rows) = current.upgrade() {
            return MechanicRows(rows);
        }
        let (rows, all_enabled) = build();
        let rows = Arc::new(rows);
        if !active_only || all_enabled {
            slot.all = Arc::downgrade(&rows);
        }
        if active_only || all_enabled {
            slot.active = Arc::downgrade(&rows);
        }
        MechanicRows(rows)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;

    struct Row<'a>(usize, &'a Cell<usize>);
    impl Clone for Row<'_> {
        fn clone(&self) -> Self {
            self.1.set(self.1.get() + 1);
            Row(self.0, self.1)
        }
    }

    #[test]
    fn shared_cleanup_clones_only_survivors_and_visits_each_row_once() {
        let copied = Cell::new(0);
        let table: MechanicRows<_> = (0..10_000).map(|i| Row(i, &copied)).collect();
        let mut trial = table.clone();
        let mut visited = 0;
        trial.retain(|row| {
            assert_eq!(row.0, visited);
            visited += 1;
            matches!(row.0, 0 | 1 | 9_999)
        });
        assert_eq!(visited, 10_000);
        assert_eq!(copied.get(), 3);
        assert_eq!(table.len(), 10_000);
        assert_eq!(trial.iter().map(|r| r.0).collect::<Vec<_>>(), [0, 1, 9_999]);
        trial.retain(|row| row.0 != 1);
        assert_eq!(copied.get(), 3);
        assert_eq!(trial.len(), 2);

        let mut all = table.clone();
        all.retain(|_| true);
        assert!(Arc::ptr_eq(&table.0, &all.0));
        all.retain(|_| false);
        assert!(all.is_empty());
        assert_eq!(copied.get(), 3);
    }
}

/// One production decision, with its own identity and optional placement.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct ProductionEntry {
    pub id: crate::MechanicId,
    pub enabled: bool,
    pub mechanic: metatorio_core::PlanColumn,
}
impl Default for ProductionEntry {
    fn default() -> Self {
        Self {
            id: Default::default(),
            enabled: true,
            mechanic: metatorio_core::mechanic::MechanicKind::Recipe
                .default_activity()
                .expect("recipe is supported")
                .into(),
        }
    }
}
