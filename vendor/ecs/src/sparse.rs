use crate::{Entity, EntityMap, pages::Pages};
use std::num::NonZeroU32;
use std::sync::Arc;

const PAGE_SIZE: usize = 256;
// One-based offsets leave a niche for missing components.
type Page = [Option<NonZeroU32>; PAGE_SIZE];

// Both layouts use exactly the same sparse index and entity checks. An
// immutable catalog can trade a whole-column detach for contiguous reads.
#[derive(Clone)]
enum Dense<T> {
    Packed(Vec<T>),
    Paged(Pages<T, 64>),
}
impl<T> Dense<T> {
    fn new(packed: bool) -> Self {
        if packed {
            Self::Packed(Vec::new())
        } else {
            Self::Paged(Pages::default())
        }
    }
    fn len(&self) -> usize {
        match self {
            Self::Packed(v) => v.len(),
            Self::Paged(v) => v.len(),
        }
    }
    #[inline]
    fn get(&self, i: usize) -> Option<&T> {
        match self {
            Self::Packed(v) => v.get(i),
            Self::Paged(v) => v.get(i),
        }
    }
    fn shares_chunk(&self, earlier: &Self, i: usize) -> bool {
        match (self, earlier) {
            (Self::Paged(a), Self::Paged(b)) => b
                .chunks()
                .get(i)
                .is_some_and(|previous| Arc::ptr_eq(&a.chunks()[i], previous)),
            _ => false,
        }
    }
    fn chunks(&self) -> impl Iterator<Item = &[T]> {
        let (single, pages): (_, &[Arc<Vec<T>>]) = match self {
            Self::Packed(v) => (Some(v.as_slice()), &[]),
            Self::Paged(v) => (None, v.chunks()),
        };
        single.into_iter().chain(pages.iter().map(|p| p.as_slice()))
    }
}
impl<T: Clone> Dense<T> {
    fn value_mut(&mut self, i: usize) -> &mut T {
        match self {
            Self::Packed(v) => &mut v[i],
            Self::Paged(v) => &mut v[i],
        }
    }
    fn push(&mut self, value: T) {
        match self {
            Self::Packed(v) => v.push(value),
            Self::Paged(v) => v.push(value),
        }
    }
    fn swap_remove(&mut self, i: usize) -> T {
        match self {
            Self::Packed(v) => v.swap_remove(i),
            Self::Paged(v) => v.swap_remove(i),
        }
    }
    fn move_to_back(&mut self, i: usize) {
        match self {
            Self::Packed(v) => v[i..].rotate_left(1),
            Self::Paged(v) => v.move_to_back(i),
        }
    }
}

pub(crate) type Remap<T> = fn(&T, &EntityMap) -> Option<T>;

#[derive(Clone)]
pub(crate) struct SparseSet<T> {
    sparse: Arc<Vec<Option<Arc<Page>>>>,
    entities: Dense<Entity>,
    components: Dense<T>,
    pub remap: Option<Remap<T>>,
}

impl<T> SparseSet<T> {
    pub fn new(packed: bool) -> Self {
        Self {
            sparse: Arc::default(),
            entities: Dense::new(packed),
            components: Dense::new(packed),
            remap: None,
        }
    }
    #[inline]
    pub fn dense_index(&self, entity: Entity) -> Option<usize> {
        let index = entity.index();
        let page = self.sparse.get(index / PAGE_SIZE)?.as_deref()?;
        let dense = page[index % PAGE_SIZE]?.get() as usize - 1;
        (*self.entities.get(dense)? == entity).then_some(dense)
    }

    pub fn get(&self, entity: Entity) -> Option<&T> {
        self.components.get(self.dense_index(entity)?)
    }

    pub fn len(&self) -> usize {
        self.entities.len()
    }

    pub fn changed_pages<'a>(
        &'a self,
        earlier: Option<&'a Self>,
    ) -> impl Iterator<Item = (Entity, &'a T)> {
        self.entities
            .chunks()
            .zip(self.components.chunks())
            .enumerate()
            .filter(move |(i, _)| {
                !earlier.is_some_and(|prev| {
                    self.entities.shares_chunk(&prev.entities, *i)
                        && self.components.shares_chunk(&prev.components, *i)
                })
            })
            .flat_map(|(_, (keys, values))| keys.iter().copied().zip(values))
    }

    pub fn iter(&self) -> impl Iterator<Item = (Entity, &T)> {
        self.entities
            .chunks()
            .zip(self.components.chunks())
            .flat_map(|(keys, values)| keys.iter().copied().zip(values))
    }
}

impl<T: Clone> SparseSet<T> {
    // Restoring a checkpoint can change dense keys without changing the
    // slot-to-dense index. Inserting/removing any member detaches that index.
    pub fn replay_values(&self, from: &Self, to: &Self) -> Option<Self> {
        let (Dense::Paged(current), Dense::Paged(previous)) = (&self.components, &from.components)
        else {
            return None;
        };
        if self.remap.is_some()
            || from.remap.is_some()
            || to.remap.is_some()
            || !current.shares_table(previous)
            || !Arc::ptr_eq(&self.sparse, &from.sparse)
            || !Arc::ptr_eq(&from.sparse, &to.sparse)
        {
            return None;
        }
        Some(Self {
            components: to.components.clone(),
            ..self.clone()
        })
    }

    pub fn rekey(&mut self, from: Entity, to: Entity) {
        let dense = self.dense_index(from).expect("live key in member column");
        *self.entities.value_mut(dense) = to;
    }

    pub fn relink(&mut self, map: &EntityMap) {
        let remap = self.remap.expect("registered entity links");
        for i in 0..self.components.len() {
            if let Some(value) = remap(self.components.get(i).unwrap(), map) {
                *self.components.value_mut(i) = value;
            }
        }
    }

    pub fn value_mut(&mut self, dense: usize) -> &mut T {
        self.components.value_mut(dense)
    }

    fn slot(&mut self, entity: Entity) -> &mut Option<NonZeroU32> {
        let index = entity.index();
        let page = index / PAGE_SIZE;
        let sparse = Arc::make_mut(&mut self.sparse);
        if sparse.len() <= page {
            sparse.resize_with(page + 1, || None);
        }
        let entries = sparse[page].get_or_insert_with(|| Arc::new([None; PAGE_SIZE]));
        &mut Arc::make_mut(entries)[index % PAGE_SIZE]
    }

    // The world has already checked liveness. Publish only after the user
    // component has been cloned successfully.
    pub fn insert(&mut self, entity: Entity, value: T, on_new: impl FnOnce()) -> Option<T> {
        if let Some(dense) = self.dense_index(entity) {
            return Some(std::mem::replace(self.components.value_mut(dense), value));
        }
        let offset = NonZeroU32::new(self.entities.len() as u32 + 1).unwrap();
        self.components.push(value);
        self.entities.push(entity);
        on_new();
        *self.slot(entity) = Some(offset);
        None
    }

    pub fn prepare_remove(&mut self, entity: Entity) {
        let dense = self.dense_index(entity).expect("component membership");
        if let Dense::Paged(values) = &mut self.components {
            values.prepare_remove(dense);
        }
    }

    pub fn move_to_back(&mut self, dense: usize) {
        if dense + 1 == self.len() {
            return;
        }
        // Detach every affected value page before changing keys or offsets.
        self.components.move_to_back(dense);
        self.entities.move_to_back(dense);
        for index in dense..self.len() {
            let entity = *self.entities.get(index).unwrap();
            *self.slot(entity) = NonZeroU32::new(index as u32 + 1);
        }
    }

    pub fn remove(&mut self, entity: Entity) -> Option<T> {
        let dense = self.dense_index(entity)?;
        // User Clone must run before we detach either key or offset.
        let removed = self.components.swap_remove(dense);
        self.entities.swap_remove(dense);
        let offset = self.slot(entity).take();
        if let Some(&moved) = self.entities.get(dense) {
            *self.slot(moved) = offset;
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
        let mut set = SparseSet::new(false);
        assert_eq!(set.insert(high, 7, || {}), None);
        assert_eq!(set.sparse.iter().flatten().count(), 1);
        assert_eq!(set.get(low), None);
        assert_eq!(set.remove(low), None);
        assert_eq!(set.sparse.iter().flatten().count(), 1);
        assert_eq!(set.insert(high, 8, || panic!("already present")), Some(7));
        assert_eq!(set.remove(high), Some(8));
    }
}
