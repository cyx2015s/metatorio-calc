//! The stable key namespace belongs to the parent and the type. Sibling
//! order is presentation state, never a sparse-column index. A child that
//! survives a reorder keeps its handle. Undo of deletion allocates a new one.
use super::*;
use std::hash::Hash;

pub(super) trait Key: Copy + Eq + Hash + Send + Sync + 'static {}
impl<K: Copy + Eq + Hash + Send + Sync + 'static> Key for K {}

#[derive(Clone)]
pub(super) struct Links<K> {
    order: Arc<Vec<Entity>>,
    by_id: Arc<HashMap<K, usize>>,
}
impl<K: Key> EntityLinks for Links<K> {
    fn remap(&self, map: &EntityMap) -> Option<Self> {
        let mut result = None;
        for (pos, &old) in self.order.iter().enumerate() {
            if let Some(new) = map.get(old) {
                let links = result.get_or_insert_with(|| self.clone());
                Arc::make_mut(&mut links.order)[pos] = new;
            }
        }
        result
    }
}

pub(super) fn lookup<K: Key>(world: &World, parent: Entity, key: K) -> Option<(usize, Entity)> {
    let links = world.get::<Links<K>>(parent)?;
    let i = *links.by_id.get(&key)?;
    Some((i, links.order[i]))
}

// Adjacent history entries identify exact positions, even when a manually
// built document contains more than one occurrence of the same file key.
pub(super) fn at<K: Key>(w: &World, parent: Entity, index: usize, key: K) -> Entity {
    let id = part::<Links<K>>(w, parent).order[index];
    assert!(*part::<K>(w, id) == key, "stale document position");
    id
}

pub(super) fn order<K: Key>(world: &World, parent: Entity) -> &[Entity] {
    world
        .get::<Links<K>>(parent)
        .map_or(&[], |links| &links.order)
}

pub(super) fn nodes<K: Key>(world: &World, parent: Entity) -> impl Iterator<Item = Entity> + '_ {
    order::<K>(world, parent).iter().copied()
}

pub(super) fn part<T: Send + Sync + 'static>(world: &World, id: Entity) -> &T {
    world.get::<T>(id).unwrap_or_else(|| {
        panic!(
            "document entity {id:?} missing {}",
            std::any::type_name::<T>()
        )
    })
}

/// Each document node owns its immediate child tables. Leaves can store a
/// single typed value. Composite nodes read/write their individual columns.
pub(super) trait Node: Sized + PartialEq {
    type Id: Key;
    fn key(&self) -> Self::Id;
    fn put(&self, w: &mut World, id: Entity, parent: Entity, previous: Option<&Self>, rev: u64);
    fn read(w: &World, id: Entity) -> Self;
    fn children(_: &World, _: Entity, _: &mut Vec<Entity>) {}
    fn changed(&self, old: &Self) -> bool {
        self != old
    }
}

pub(super) fn materialize<T: Node>(w: &World, owner: Entity) -> Vec<T> {
    nodes::<T::Id>(w, owner).map(|e| T::read(w, e)).collect()
}

/// Children precede parents. Used for recursive deletion and when
/// transferring non-persistent edit versions to a newly allocated world.
pub(super) fn collect<T: Node>(w: &World, owner: Entity, out: &mut Vec<Entity>) {
    for id in nodes::<T::Id>(w, owner) {
        T::children(w, id, out);
        out.push(id);
    }
}

/// Reconcile an ordered table by stable ID and return whether its contents
/// changed, independent of order. A minimal hand-crafted fixture may repeat
/// IDs. Preserve all values and address the first one, as in file lookup.
pub(super) fn reconcile<T: Node>(
    w: &mut World,
    parent: Entity,
    old: &[T],
    next: &[T],
    rev: u64,
) -> bool {
    if old == next {
        return false;
    }
    let previous = w.remove::<Links<T::Id>>(parent);
    let mut old_ids: Vec<_> = previous
        .as_ref()
        .into_iter()
        .flat_map(|t| t.order.iter().copied().map(Some))
        .collect();
    let mut order = Vec::with_capacity(next.len());
    let mut by_id = HashMap::with_capacity(next.len());
    let mut dirty = false;
    for value in next {
        let key = value.key();
        let prior = previous
            .as_ref()
            .and_then(|t| t.by_id.get(&key))
            .and_then(|&i| old_ids[i].take().map(|e| (e, &old[i])));
        let (id, old_value) = match prior {
            Some((e, last)) => (e, Some(last)),
            None => {
                let id = w.spawn();
                w.insert(id, key);
                w.insert_linked(id, ChildOf(parent));
                (id, None)
            }
        };
        if old_value != Some(value) {
            value.put(w, id, parent, old_value, rev);
            dirty = true;
            if rev != 0 && old_value.is_none_or(|old| value.changed(old)) {
                w.insert(id, Changed(rev));
            }
        }
        by_id.entry(key).or_insert(order.len());
        order.push(id);
    }
    let mut removed = Vec::new();
    for id in old_ids.into_iter().flatten() {
        T::children(w, id, &mut removed);
        removed.push(id);
    }
    dirty |= !removed.is_empty();
    for id in removed {
        assert!(w.despawn(id));
    }
    if !order.is_empty() {
        w.insert_linked(
            parent,
            Links {
                order: Arc::new(order),
                by_id: Arc::new(by_id),
            },
        );
    }
    dirty
}
