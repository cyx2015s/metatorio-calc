//! A CECS world with exclusive structural writes and ordinary Rust borrows.
//! Components are registered lazily by concrete type. Storage order is private.
#![forbid(unsafe_code)]

mod entity;
mod hash;
mod membership;
mod pages;
mod sparse;

pub use entity::Entity;
use entity::EntityAllocator;
use membership::Membership;
use sparse::SparseSet;
use std::any::{Any, TypeId};
use std::collections::HashMap;
use std::panic::{AssertUnwindSafe, catch_unwind, resume_unwind};
use std::sync::Arc;

trait Column: Any + Send + Sync {
    fn fork(&self) -> Arc<dyn Column>;
    fn prepare_remove(&mut self, entity: Entity);
    fn erase(&mut self, entity: Entity);
}

impl dyn Column {
    fn set_mut<T: 'static>(&mut self) -> &mut SparseSet<T> {
        (self as &mut dyn Any).downcast_mut().unwrap()
    }
}

fn writable(column: &mut Arc<dyn Column>) -> &mut dyn Column {
    // Erased columns are private, with no weak owners. A unique strong
    // reference stays unique while we have exclusive access.
    if Arc::strong_count(column) != 1 {
        *column = column.fork();
    }
    Arc::get_mut(column).unwrap()
}

impl<T: Clone + Send + Sync + 'static> Column for SparseSet<T> {
    fn fork(&self) -> Arc<dyn Column> {
        Arc::new(self.clone())
    }

    fn prepare_remove(&mut self, entity: Entity) {
        SparseSet::prepare_remove(self, entity);
    }

    fn erase(&mut self, entity: Entity) {
        // Detach the value and fix the moved slot before running user Drop.
        drop(self.remove(entity));
    }
}

/// Owns entity lifetimes and one sparse column per component type.
/// Reads never register a column. All mutations require exclusive access.
///
/// Cloning shares the page tables in constant time. The first write detaches
/// the affected pages. Components must have value semantics for snapshot
/// isolation: Clone of an Arc<Mutex<_>> still shares the mutable payload.
#[derive(Default, Clone)]
pub struct World {
    packed: bool,
    ids: EntityAllocator,
    members: Membership,
    indices: Arc<HashMap<TypeId, usize, hash::TypeIdHasher>>,
    columns: Arc<Vec<Arc<dyn Column>>>,
}

impl World {
    /// Store dense columns contiguously. Snapshots still share all data, but
    /// the first write to each shared column copies its entire dense buffer.
    /// Useful for catalogs built once and subsequently read many times.
    pub fn packed() -> Self {
        Self {
            packed: true,
            ..Self::default()
        }
    }

    /// Allocate an empty entity owned by this world.
    pub fn spawn(&mut self) -> Entity {
        self.ids.spawn()
    }

    pub fn contains(&self, entity: Entity) -> bool {
        self.ids.contains(entity)
    }

    /// Remove an entity and all its components. Returns false for foreign or
    /// stale handles. On unwind, finish cleanup and resume the first panic.
    pub fn despawn(&mut self, entity: Entity) -> bool {
        if !self.contains(entity) {
            return false;
        }
        // Clone may unwind. Keep the entire entity live until all columns
        // are writable, including the tail rows moved by swap_remove.
        let columns = Arc::make_mut(&mut self.columns);
        for id in self.members.columns(entity) {
            writable(&mut columns[id]).prepare_remove(entity);
        }
        self.ids.despawn(entity);
        let mut ids = self.members.drain(entity);
        let mut first = None;
        while let Err(payload) = catch_unwind(AssertUnwindSafe(|| {
            for id in ids.by_ref() {
                writable(&mut columns[id]).erase(entity);
            }
        })) {
            if first.is_none() {
                first = Some(payload);
            } else if let Err(nested) = catch_unwind(AssertUnwindSafe(|| drop(payload))) {
                // Even a secondary panic payload can have a panicking Drop.
                std::mem::forget(nested);
            }
        }
        if let Some(payload) = first {
            resume_unwind(payload);
        }
        true
    }

    /// Return the previous component, or None on the first insertion.
    ///
    /// # Panics
    /// Panics for a stale or foreign entity. Use [`Self::try_insert`] to
    /// recover the rejected value instead.
    #[track_caller]
    pub fn insert<T: Clone + Send + Sync + 'static>(
        &mut self,
        entity: Entity,
        value: T,
    ) -> Option<T> {
        match self.try_insert(entity, value) {
            Ok(old) => old,
            Err(rejected) => {
                drop(rejected);
                panic!("cannot insert into stale or foreign entity {entity:?}");
            }
        }
    }

    /// Like [`Self::insert`], returning the supplied value unchanged on rejection.
    pub fn try_insert<T: Clone + Send + Sync + 'static>(
        &mut self,
        entity: Entity,
        value: T,
    ) -> Result<Option<T>, T> {
        if !self.contains(entity) {
            return Err(value);
        }
        let key = TypeId::of::<T>();
        let columns = Arc::make_mut(&mut self.columns);
        let id = if let Some(&id) = self.indices.get(&key) {
            id
        } else {
            let id = columns.len();
            columns.push(Arc::new(SparseSet::<T>::new(self.packed)));
            Arc::make_mut(&mut self.indices).insert(key, id);
            id
        };
        let set = writable(&mut columns[id]).set_mut::<T>();
        Ok(set.insert(entity, value, || self.members.insert(entity, id)))
    }

    fn column<T: 'static>(&self) -> Option<&SparseSet<T>> {
        let id = self.indices.get(&TypeId::of::<T>())?;
        (&*self.columns[*id] as &dyn Any).downcast_ref()
    }

    /// Resolve a registered column, distinguishing an unknown type from
    /// a missing value. This also allows a catalog to choose one storage
    /// representation for a type without doing two lookups per sparse miss.
    #[inline]
    pub fn try_reader<'a, T: Send + Sync + 'static>(
        &'a self,
    ) -> Option<impl Fn(Entity) -> Option<&'a T> + Copy + 'a> {
        let set = self.column::<T>()?;
        Some(move |id| set.get(id))
    }

    /// Resolve a column once for a group traversal or join. The returned
    /// borrow prevents mutation and still checks world and generation.
    pub fn reader<'a, T: Send + Sync + 'static>(
        &'a self,
    ) -> impl Fn(Entity) -> Option<&'a T> + Copy + 'a {
        let read = self.try_reader::<T>();
        move |id| read?(id)
    }

    /// Return None for missing components, stale handles or foreign worlds.
    pub fn get<T: Send + Sync + 'static>(&self, entity: Entity) -> Option<&T> {
        self.column::<T>()?.get(entity)
    }

    pub fn get_mut<T: Clone + Send + Sync + 'static>(&mut self, entity: Entity) -> Option<&mut T> {
        let id = *self.indices.get(&TypeId::of::<T>())?;
        let set = (&*self.columns[id] as &dyn Any).downcast_ref::<SparseSet<T>>()?;
        let dense = set.dense_index(entity)?;
        Some(
            writable(&mut Arc::make_mut(&mut self.columns)[id])
                .set_mut::<T>()
                .value_mut(dense),
        )
    }

    pub fn remove<T: Clone + Send + Sync + 'static>(&mut self, entity: Entity) -> Option<T> {
        let id = *self.indices.get(&TypeId::of::<T>())?;
        self.get::<T>(entity)?;
        let removed = writable(&mut Arc::make_mut(&mut self.columns)[id])
            .set_mut::<T>()
            .remove(entity)?;
        self.members.remove(entity, id);
        Some(removed)
    }

    /// Iterate the dense column. Removal may move its last row to fill a hole.
    /// Keep application order separately when serializing or displaying rows.
    pub fn iter<T: Send + Sync + 'static>(&self) -> impl Iterator<Item = (Entity, &T)> {
        self.column::<T>().into_iter().flat_map(SparseSet::iter)
    }
}

#[cfg(test)]
mod tests;
