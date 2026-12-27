use crate::pages::Pages;
use std::num::NonZeroU32;
use std::sync::atomic::{AtomicU32, Ordering};

// Identity survives a move. Never recycle an ID, even after its world drops.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
struct AllocatorId(NonZeroU32);

impl Default for AllocatorId {
    fn default() -> Self {
        static NEXT: AtomicU32 = AtomicU32::new(0);
        // Only uniqueness is required. No allocator data is published here.
        let id = NEXT
            .try_update(Ordering::Relaxed, Ordering::Relaxed, |n| n.checked_add(1))
            .expect("entity allocator ID exhausted");
        Self(NonZeroU32::new(id + 1).unwrap())
    }
}

/// A handle shared by snapshots containing the same live incarnation.
/// New entities belong to one branch. Use application IDs for persistence.
/// The generation tracks slot reuse, not changes to component values.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Entity {
    owner: AllocatorId,
    index: u32,
    generation: u32,
}

impl Entity {
    pub(crate) fn index(self) -> usize {
        self.index as usize
    }
}

#[derive(Default)]
pub(crate) struct EntityAllocator {
    issuer: Option<AllocatorId>,
    slots: Pages<EntitySlot, 256>,
    free: Pages<u32, 256>,
}

#[derive(Clone, Copy)]
struct EntitySlot {
    generation: u32,
    owner: Option<AllocatorId>,
}

impl Clone for EntityAllocator {
    fn clone(&self) -> Self {
        // Forks can reuse the same free slot, with the same generation.
        // Give each branch a fresh issuer on its first allocation.
        Self {
            issuer: None,
            slots: self.slots.clone(),
            free: self.free.clone(),
        }
    }
}

impl EntityAllocator {
    pub fn spawn(&mut self) -> Entity {
        let owner = *self.issuer.get_or_insert_with(AllocatorId::default);
        let index = if let Some(index) = self.free.pop() {
            let slot = &mut self.slots[index as usize];
            slot.generation += 1;
            slot.owner = Some(owner);
            index
        } else {
            // Dense component indices use one-based u32 offsets.
            assert!(
                self.slots.len() < u32::MAX as usize,
                "entity index exhausted"
            );
            let index = self.slots.len() as u32;
            self.slots.push(EntitySlot {
                generation: 0,
                owner: Some(owner),
            });
            index
        };
        Entity {
            index,
            generation: self.slots[index as usize].generation,
            owner,
        }
    }

    pub fn contains(&self, entity: Entity) -> bool {
        self.slots.get(entity.index()).is_some_and(|slot| {
            slot.owner == Some(entity.owner) && slot.generation == entity.generation
        })
    }

    pub fn despawn(&mut self, entity: Entity) -> bool {
        if !self.contains(entity) {
            return false;
        }
        // Retire an exhausted slot permanently. Generation zero must never repeat.
        if entity.generation != u32::MAX {
            self.free.push(entity.index);
        }
        self.slots[entity.index()].owner = None;
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stale_handle_and_double_despawn() {
        let mut ids = EntityAllocator::default();
        let a = ids.spawn();
        let b = ids.spawn();
        assert!(ids.despawn(a));
        assert!(!ids.despawn(a));
        let c = ids.spawn();
        assert_eq!(a.index, c.index);
        assert_ne!(a.generation, c.generation);
        assert!(!ids.contains(a));
        assert!(!ids.despawn(a));
        assert!(ids.contains(b) && ids.contains(c));
    }

    #[test]
    fn last_generation_retires_the_slot() {
        let mut ids = EntityAllocator::default();
        let old = ids.spawn();
        ids.slots[0].generation = u32::MAX - 1;
        assert!(ids.despawn(Entity {
            generation: u32::MAX - 1,
            ..old
        }));
        let last = ids.spawn();
        assert_eq!(last.generation, u32::MAX);
        assert!(ids.despawn(last));
        let next = ids.spawn();
        assert_ne!(next.index, last.index);
        assert!(!ids.contains(last) && !ids.contains(old));
    }

    #[test]
    fn entity_size_includes_owner_in_all_builds() {
        assert_eq!(size_of::<Entity>(), 12);
        assert_eq!(size_of::<Option<Entity>>(), 12);
    }
}
