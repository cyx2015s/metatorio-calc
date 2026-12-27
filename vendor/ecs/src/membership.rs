//! Each group covers 64 stable column IDs. Only columns present on a
//! despawned entity need to be accessed through their erased type.
use crate::Entity;

#[derive(Default)]
pub(crate) struct Membership {
    groups: Vec<Vec<u64>>,
}

impl Membership {
    pub fn insert(&mut self, entity: Entity, column: usize) {
        let group = column / 64;
        let i = entity.index();
        if self.groups.len() <= group {
            self.groups.resize_with(group + 1, Vec::new);
        }
        let words = &mut self.groups[group];
        if words.len() <= i {
            words.resize(i + 1, 0);
        }
        words[i] |= 1 << (column % 64);
    }

    pub fn remove(&mut self, entity: Entity, column: usize) {
        self.groups[column / 64][entity.index()] &= !(1 << (column % 64));
    }

    // The caller must exhaust this iterator even if a component drop unwinds.
    pub fn drain(&mut self, entity: Entity) -> impl Iterator<Item = usize> + '_ {
        let i = entity.index();
        self.groups
            .iter_mut()
            .enumerate()
            .flat_map(move |(group, words)| {
                let mut mask = words.get_mut(i).map_or(0, std::mem::take);
                std::iter::from_fn(move || {
                    if mask == 0 {
                        return None;
                    }
                    let bit = mask.trailing_zeros() as usize;
                    mask &= mask - 1;
                    Some(group * 64 + bit)
                })
            })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::entity::EntityAllocator;

    #[test]
    fn sparse_groups_and_recycled_slots() {
        let mut ids = EntityAllocator::default();
        let mut members = Membership::default();
        let entity = (0..16_384).map(|_| ids.spawn()).last().unwrap();
        for id in [0, 1, 63, 64, 127, 256, 319] {
            members.insert(entity, id);
        }
        assert_eq!(members.groups.len(), 5);
        assert_eq!(members.groups[2].capacity(), 0);
        assert_eq!(members.groups[3].capacity(), 0);
        assert_eq!(
            members.groups.iter().map(Vec::len).sum::<usize>(),
            3 * 16_384
        );
        members.remove(entity, 63);
        assert!(members.drain(entity).eq([0, 1, 64, 127, 256, 319]));
        assert!(ids.despawn(entity));
        let reused = ids.spawn();
        assert_eq!(entity.index(), reused.index());
        assert!(members.drain(reused).next().is_none());
        members.insert(reused, 319);
        assert!(members.drain(reused).eq([319]));
    }
}
