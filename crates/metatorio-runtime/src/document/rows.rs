//! Storage of the ordered production rows in an immutable document view.
//! The World owns row entities. History checkpoints and worker snapshots
//! may share this view until a transaction actually changes its contents.
use std::{
    ops::{Deref, DerefMut},
    sync::Arc,
};

/// The project-file and IPC representation is an ordinary array.
/// Use `vec![...].into()` or `iter.collect()` to initialize it.
#[derive(Debug, Clone, Default, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(transparent)]
pub struct MechanicRows<T>(Arc<Vec<T>>);

impl<T> MechanicRows<T> {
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
