//! The stable key namespace belongs to the parent and the type. Sibling
//! order is presentation state, never a sparse-column index. A child that
//! survives a reorder keeps its handle. Undo of deletion allocates a new one.
use super::*;
use std::hash::Hash;

/// The ordered tables form a tree of identities. Deletion and duplication
/// must follow exactly the same children, independently of file codecs or
/// whether a row has a local or located payload.
pub(in crate::state) trait Key: Copy + Eq + Hash + Send + Sync + 'static {
    fn children(_: &World, _: Entity, _: &mut Vec<Entity>) {}
}

impl Key for ProjectId {
    fn children(w: &World, id: Entity, out: &mut Vec<Entity>) {
        collect::<FactoryId>(w, id, out);
        collect::<UniverseId>(w, id, out);
    }
}
fn scope_children(w: &World, id: Entity, out: &mut Vec<Entity>) {
    collect::<MechanicId>(w, id, out);
    collect::<ExternalInputId>(w, id, out);
    collect::<TargetId>(w, id, out);
    collect::<TargetExpressionId>(w, id, out);
}
impl Key for FactoryId {
    fn children(w: &World, id: Entity, out: &mut Vec<Entity>) {
        scope_children(w, id, out)
    }
}
impl Key for UniverseId {
    fn children(w: &World, id: Entity, out: &mut Vec<Entity>) {
        scope_children(w, id, out)
    }
}
impl Key for TargetExpressionId {
    fn children(w: &World, id: Entity, out: &mut Vec<Entity>) {
        collect::<TargetTermId>(w, id, out);
    }
}
impl Key for TargetId {}
impl Key for MechanicId {}
impl Key for ExternalInputId {}
impl Key for TargetTermId {}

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

pub(super) fn lookup<K: Eq + Hash + Send + Sync + 'static>(
    world: &World,
    parent: Entity,
    key: K,
) -> Option<(usize, Entity)> {
    let links = world.get::<Links<K>>(parent)?;
    let i = *links.by_id.get(&key)?;
    Some((i, links.order[i]))
}

/// A public edit by stable ID always addresses the first occurrence. If a
/// malformed legacy table contains duplicates, invalidate both sides of a
/// retargeting, including the row which will become first again on undo.
pub(super) fn mark_retargeted<K: Key>(old: &World, w: &mut World, owner: Entity, rev: u64) -> bool {
    let Some(previous) = old.get::<Links<K>>(owner) else {
        return false;
    };
    if previous.order.len() == previous.by_id.len() {
        return false;
    }
    let Some(next) = w.get::<Links<K>>(owner) else {
        return false;
    };
    if Arc::ptr_eq(&previous.order, &next.order) {
        return false;
    }
    let mut changed = Vec::new();
    for (key, &i) in previous.by_id.iter() {
        if let Some(&j) = next.by_id.get(key)
            && previous.order[i] != next.order[j]
        {
            changed.push(next.order[j]);
            if w.contains(previous.order[i]) {
                changed.push(previous.order[i]);
            }
        }
    }
    for &id in &changed {
        w.insert(id, Changed(rev));
        // An expression's address is also part of every term address.
        // Timestamp its children only on rebinding, not on a constant edit.
        for term in order::<TargetTermId>(w, id).to_vec() {
            w.insert(term, Changed(rev));
        }
    }
    !changed.is_empty()
}

pub(super) fn order<K: Key>(world: &World, parent: Entity) -> &[Entity] {
    world
        .get::<Links<K>>(parent)
        .map_or(&[], |links| &links.order)
}

pub(super) fn nodes<K: Key>(
    world: &World,
    parent: Entity,
) -> impl ExactSizeIterator<Item = Entity> + '_ {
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
pub(in crate::state) trait Node: Sized {
    type Id: Key;
    fn key(&self) -> Self::Id;
    fn put(&self, w: &mut World, id: Entity, parent: Entity, rev: u64);
    fn read(w: &World, id: Entity) -> Self;
}

pub(super) fn materialize<T: Node>(w: &World, owner: Entity) -> Vec<T> {
    nodes::<T::Id>(w, owner).map(|e| T::read(w, e)).collect()
}

/// Children precede parents. Used for recursive deletion and when
/// transferring non-persistent edit versions to a newly allocated world.
pub(super) fn collect<T: Key>(w: &World, owner: Entity, out: &mut Vec<Entity>) {
    for id in nodes::<T>(w, owner) {
        T::children(w, id, out);
        out.push(id);
    }
}

pub(super) fn spawn_key<K: Key>(w: &mut World, parent: Entity, key: K, rev: u64) -> Entity {
    let id = w.spawn();
    w.insert(id, key);
    w.insert_linked(id, ChildOf(parent));
    if rev != 0 {
        w.insert(id, Changed(rev));
    }
    id
}

pub(super) fn spawn<T: Node>(w: &mut World, parent: Entity, value: &T, rev: u64) -> Entity {
    let id = spawn_key(w, parent, value.key(), rev);
    value.put(w, id, parent, rev);
    id
}

pub(super) fn install<T: Node>(w: &mut World, parent: Entity, values: &[T], rev: u64) {
    debug_assert!(w.get::<Links<T::Id>>(parent).is_none());
    if values.is_empty() {
        return;
    }
    let order = values.iter().map(|v| spawn(w, parent, v, rev)).collect();
    set_order::<T::Id>(w, parent, order);
}

/// Resolve the entire permutation before writing. A legacy duplicate file ID
/// cannot address two sibling positions even when the visible order is unchanged.
pub(super) fn reorder_all<K: Key + Into<u64>>(
    w: &mut World,
    owner: Entity,
    ids: Vec<K>,
    name: &str,
    missing: impl Fn(K) -> RuntimeError,
) -> Result<bool, RuntimeError> {
    let current = order::<K>(w, owner);
    if ids.len() != current.len() {
        return Err(RuntimeError::InvalidValue(format!(
            "{name}排序须包含当前全部 {} 行，收到 {} 行",
            current.len(),
            ids.len()
        )));
    }
    let mut seen = vec![false; current.len()];
    let mut next = Vec::with_capacity(current.len());
    for id in ids {
        let (i, entity) = lookup(w, owner, id).ok_or_else(|| missing(id))?;
        if std::mem::replace(&mut seen[i], true) {
            return Err(RuntimeError::InvalidValue(format!(
                "{name} ID {} 重复，无法确定唯一顺序",
                id.into()
            )));
        }
        next.push(entity);
    }
    if next.as_slice() == current {
        return Ok(false);
    }
    set_order::<K>(w, owner, next);
    Ok(true)
}

pub(super) fn set_order<K: Key>(w: &mut World, parent: Entity, order: Vec<Entity>) {
    if order.is_empty() {
        w.remove::<Links<K>>(parent);
        return;
    }
    let mut by_id = HashMap::with_capacity(order.len());
    let key = w.reader::<K>();
    for (i, &e) in order.iter().enumerate() {
        by_id.entry(*key(e).expect("child key")).or_insert(i);
    }
    w.insert_linked(
        parent,
        Links {
            order: Arc::new(order),
            by_id: Arc::new(by_id),
        },
    );
}

pub(super) fn append<T: Node>(
    w: &mut World,
    parent: Entity,
    value: &T,
    rev: u64,
    at: Option<usize>,
) -> Entity {
    let e = spawn(w, parent, value, rev);
    link::<T::Id>(w, parent, e, at);
    e
}

pub(super) fn link<K: Key>(w: &mut World, parent: Entity, e: Entity, at: Option<usize>) {
    let mut next = order::<K>(w, parent).to_vec();
    next.insert(at.unwrap_or(next.len()), e);
    set_order::<K>(w, parent, next);
}

pub(super) fn move_child<K: Key>(w: &mut World, parent: Entity, at: usize, pos: usize) -> bool {
    let mut next = order::<K>(w, parent).to_vec();
    if !move_item(&mut next, at, pos) {
        return false;
    }
    set_order::<K>(w, parent, next);
    true
}

pub(super) fn destroy<T: Key>(w: &mut World, id: Entity) {
    let mut ids = Vec::new();
    T::children(w, id, &mut ids);
    for e in ids {
        assert!(w.despawn(e));
    }
    assert!(w.despawn(id));
}

pub(super) fn erase<T: Key>(w: &mut World, parent: Entity, index: usize) {
    let mut next = order::<T>(w, parent).to_vec();
    destroy::<T>(w, next.remove(index));
    set_order::<T>(w, parent, next);
}
