use crate::Entity;
use std::num::NonZeroU32;

const PAGE_SIZE: usize = 256;
// One-based offsets leave a niche for missing components.
type Page = [Option<NonZeroU32>; PAGE_SIZE];

pub(crate) struct SparseSet<T> {
    sparse: Vec<Option<Box<Page>>>,
    entities: Vec<Entity>,
    components: Vec<T>,
}

impl<T> Default for SparseSet<T> {
    fn default() -> Self {
        Self {
            sparse: Vec::new(),
            entities: Vec::new(),
            components: Vec::new(),
        }
    }
}

impl<T> SparseSet<T> {
    fn dense_index(&self, entity: Entity) -> Option<usize> {
        let index = entity.index();
        let page = self.sparse.get(index / PAGE_SIZE)?.as_deref()?;
        let dense = page[index % PAGE_SIZE]?.get() as usize - 1;
        (self.entities[dense] == entity).then_some(dense)
    }

    pub fn get(&self, entity: Entity) -> Option<&T> {
        self.components.get(self.dense_index(entity)?)
    }

    pub fn get_mut(&mut self, entity: Entity) -> Option<&mut T> {
        let dense = self.dense_index(entity)?;
        self.components.get_mut(dense)
    }

    pub fn iter(&self) -> impl Iterator<Item = (Entity, &T)> {
        self.entities.iter().copied().zip(&self.components)
    }

    // The world has already checked liveness. Publish membership only after
    // both dense buffers have room, and never on replacement.
    pub fn insert(&mut self, entity: Entity, value: T, on_new: impl FnOnce()) -> Option<T> {
        let index = entity.index();
        let page = index / PAGE_SIZE;
        if self.sparse.len() <= page {
            self.sparse.resize_with(page + 1, || None);
        }
        let entries = self.sparse[page].get_or_insert_with(|| Box::new([None; PAGE_SIZE]));
        let slot = &mut entries[index % PAGE_SIZE];
        if let Some(offset) = slot {
            let dense = offset.get() as usize - 1;
            assert_eq!(self.entities[dense], entity, "entity slot already occupied");
            return Some(std::mem::replace(&mut self.components[dense], value));
        }
        self.entities.reserve(1);
        self.components.reserve(1);
        let offset = NonZeroU32::new(self.entities.len() as u32 + 1).unwrap();
        on_new();
        *slot = Some(offset);
        self.entities.push(entity);
        self.components.push(value);
        None
    }

    pub fn remove(&mut self, entity: Entity) -> Option<T> {
        let dense = self.dense_index(entity)?;
        let index = entity.index();
        let offset = self.sparse[index / PAGE_SIZE].as_mut().unwrap()[index % PAGE_SIZE].take();
        self.entities.swap_remove(dense);
        let removed = self.components.swap_remove(dense);
        if let Some(moved) = self.entities.get(dense) {
            let index = moved.index();
            self.sparse[index / PAGE_SIZE].as_mut().unwrap()[index % PAGE_SIZE] = offset;
        }
        Some(removed)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::entity::EntityAllocator;

    #[test]
    fn paged_sparse_only_allocates_touched_pages() {
        let mut ids = EntityAllocator::default();
        let low = ids.spawn();
        let high = (0..65_536).map(|_| ids.spawn()).last().unwrap();
        let mut set = SparseSet::default();
        assert_eq!(set.insert(high, 7, || {}), None);
        assert_eq!(set.sparse.iter().flatten().count(), 1);
        assert_eq!(set.get(low), None);
        assert_eq!(set.remove(low), None);
        assert_eq!(set.sparse.iter().flatten().count(), 1);
        assert_eq!(set.insert(high, 8, || panic!("already present")), Some(7));
        assert_eq!(set.remove(high), Some(8));
    }
}
