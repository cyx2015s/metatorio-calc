//! A CECS world with exclusive structural writes and ordinary Rust borrows.
//! Components are registered lazily by concrete type. Storage order is private.
#![forbid(unsafe_code)]

mod entity;
mod hash;
mod membership;
mod sparse;

pub use entity::Entity;
use entity::EntityAllocator;
use membership::Membership;
use sparse::SparseSet;
use std::any::{Any, TypeId};
use std::collections::HashMap;
use std::panic::{AssertUnwindSafe, catch_unwind, resume_unwind};

trait Column: Any + Send + Sync {
    fn erase(&mut self, entity: Entity);
}

impl dyn Column {
    fn set_mut<T: 'static>(&mut self) -> &mut SparseSet<T> {
        (self as &mut dyn Any).downcast_mut().unwrap()
    }
}

impl<T: Send + Sync + 'static> Column for SparseSet<T> {
    fn erase(&mut self, entity: Entity) {
        // Detach the value and fix the moved slot before running user Drop.
        drop(self.remove(entity));
    }
}

/// Owns entity lifetimes and one sparse column per component type.
/// Reads never register a column. All mutations require exclusive access.
#[derive(Default)]
pub struct World {
    ids: EntityAllocator,
    members: Membership,
    indices: HashMap<TypeId, usize, hash::TypeIdHasher>,
    columns: Vec<Box<dyn Column>>,
}

impl World {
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
        if !self.ids.despawn(entity) {
            return false;
        }
        let mut ids = self.members.drain(entity);
        let mut first = None;
        while let Err(payload) = catch_unwind(AssertUnwindSafe(|| {
            for id in ids.by_ref() {
                self.columns[id].erase(entity);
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
    pub fn insert<T: Send + Sync + 'static>(&mut self, entity: Entity, value: T) -> Option<T> {
        match self.try_insert(entity, value) {
            Ok(old) => old,
            Err(rejected) => {
                drop(rejected);
                panic!("cannot insert into stale or foreign entity {entity:?}");
            }
        }
    }

    /// Like [`Self::insert`], returning the supplied value unchanged on rejection.
    pub fn try_insert<T: Send + Sync + 'static>(
        &mut self,
        entity: Entity,
        value: T,
    ) -> Result<Option<T>, T> {
        if !self.contains(entity) {
            return Err(value);
        }
        let id = *self.indices.entry(TypeId::of::<T>()).or_insert_with(|| {
            let id = self.columns.len();
            self.columns.push(Box::new(SparseSet::<T>::default()));
            id
        });
        let set = self.columns[id].set_mut::<T>();
        Ok(set.insert(entity, value, || self.members.insert(entity, id)))
    }

    fn column<T: 'static>(&self) -> Option<&SparseSet<T>> {
        let id = self.indices.get(&TypeId::of::<T>())?;
        (&*self.columns[*id] as &dyn Any).downcast_ref()
    }

    /// Resolve a column once for a group traversal or join. The returned
    /// borrow prevents mutation and still checks world and generation.
    pub fn reader<'a, T: Send + Sync + 'static>(
        &'a self,
    ) -> impl Fn(Entity) -> Option<&'a T> + Copy + 'a {
        let set = self.column::<T>();
        move |id| set?.get(id)
    }

    /// Return None for missing components, stale handles or foreign worlds.
    pub fn get<T: Send + Sync + 'static>(&self, entity: Entity) -> Option<&T> {
        self.column::<T>()?.get(entity)
    }

    pub fn get_mut<T: Send + Sync + 'static>(&mut self, entity: Entity) -> Option<&mut T> {
        let id = *self.indices.get(&TypeId::of::<T>())?;
        self.columns[id].set_mut::<T>().get_mut(entity)
    }

    pub fn remove<T: Send + Sync + 'static>(&mut self, entity: Entity) -> Option<T> {
        let id = *self.indices.get(&TypeId::of::<T>())?;
        let removed = self.columns[id].set_mut::<T>().remove(entity)?;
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
