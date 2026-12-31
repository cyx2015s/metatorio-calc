//! A CECS world with exclusive structural writes and ordinary Rust borrows.
//! Components are registered lazily by concrete type. Storage order is private.
#![forbid(unsafe_code)]

mod entity;
mod hash;
mod membership;
mod pages;
mod sparse;

use entity::EntityAllocator;
pub use entity::{Entity, EntityMap};
use membership::Membership;
use sparse::SparseSet;
use std::any::{Any, TypeId};
use std::collections::HashMap;
use std::panic::{AssertUnwindSafe, catch_unwind, resume_unwind};
use std::sync::{Arc, Weak};

/// Components containing local entity handles opt into rekeying by using
/// [World::insert_linked]. Return a replacement only for a changed value.
/// Ordinary components need no mapper and always travel with their entity.
pub trait EntityLinks: Clone + Send + Sync + 'static {
    fn remap(&self, map: &EntityMap) -> Option<Self>;
}

trait Column: Any + Send + Sync {
    fn fork(&self) -> Arc<dyn Column>;
    fn prepare_remove(&mut self, entity: Entity);
    fn rekey(&mut self, from: Entity, to: Entity);
    fn replay(&self, from: &dyn Column, to: &dyn Column) -> Option<Arc<dyn Column>>;
    fn has_links(&self) -> bool;
    fn relink(&mut self, map: &EntityMap);
    fn register_in(&self, target: &mut World) -> Option<usize>;
    fn copy_row(
        &self,
        from: Entity,
        target: &mut dyn Column,
        to: Entity,
        links: &EntityMap,
    ) -> bool;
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

    fn rekey(&mut self, from: Entity, to: Entity) {
        SparseSet::rekey(self, from, to);
    }
    fn replay(&self, from: &dyn Column, to: &dyn Column) -> Option<Arc<dyn Column>> {
        let from = (from as &dyn Any).downcast_ref::<Self>()?;
        let to = (to as &dyn Any).downcast_ref::<Self>()?;
        Some(Arc::new(self.replay_values(from, to)?))
    }
    fn has_links(&self) -> bool {
        self.remap.is_some()
    }
    fn relink(&mut self, map: &EntityMap) {
        SparseSet::relink(self, map);
    }
    fn register_in(&self, target: &mut World) -> Option<usize> {
        let id = target.register::<T>(self.remap);
        // Switching a column from plain to linked (or vice versa) would
        // reinterpret values that were already present in the receiver.
        (target.columns[id].has_links() == self.has_links()).then_some(id)
    }
    fn copy_row(
        &self,
        from: Entity,
        target: &mut dyn Column,
        to: Entity,
        links: &EntityMap,
    ) -> bool {
        let set = target.set_mut::<T>();
        let value = self.get(from).expect("member column");
        let mapped = set.remap.and_then(|f| f(value, links));
        // A detached column can still share this particular value page.
        if from == to && mapped.is_none() && set.get(to).is_some_and(|v| std::ptr::eq(v, value)) {
            return false;
        }
        set.insert(to, mapped.unwrap_or_else(|| value.clone()), || {})
            .is_none()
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

/// Process-local identity of the entity slots and component storage of a [World].
/// Cloned snapshots share an ID. Equal values alone do not imply equal IDs.
/// Even a write that leaves the value unchanged can detach storage.
///
/// The weak references prevent address reuse without keeping any entity or
/// component alive. Restoring a retained snapshot can restore its storage
/// identity as well. Track session and revision separately.
#[derive(Clone, Debug)]
pub struct SnapshotId {
    columns: Weak<Vec<Arc<dyn Column>>>,
    slots: pages::TableId<entity::EntitySlot>,
}

impl PartialEq for SnapshotId {
    fn eq(&self, other: &Self) -> bool {
        self.columns.ptr_eq(&other.columns) && self.slots.ptr_eq(&other.slots)
    }
}

impl Eq for SnapshotId {}

impl SnapshotId {
    fn matches(&self, w: &World) -> bool {
        self.columns.as_ptr() == Arc::as_ptr(&w.columns) && self.slots.ptr_eq(&w.ids.slot_id())
    }
}

/// Optional acceleration for restoring a sequence of checkpoints. Holds
/// weak identities, never a second copy of a component or a surviving key.
#[derive(Clone, Debug)]
pub struct Replay {
    local: Box<[TypeId]>,
    last: Option<(SnapshotId, SnapshotId)>,
}

impl Replay {
    /// Local components (e.g. edit stamps) stay on surviving entities
    /// during value-only moves. The caller carries them on a full restore.
    pub fn new(local: impl Into<Box<[TypeId]>>) -> Self {
        Self {
            local: local.into(),
            last: None,
        }
    }

    /// Restore a checkpoint and invoke the caller's session adjustments.
    /// Some(map) denotes a full [World::restored_after], even when empty.
    /// None means all live handles and local columns are already in place.
    /// Editing any other column or the entity layout disables reuse.
    pub fn restore(
        &mut self,
        live: &World,
        from: &World,
        to: &World,
        adjust: impl FnOnce(&mut World, Option<&EntityMap>),
    ) -> World {
        let (mut next, map) = match self.values(live, from, to) {
            Some(w) => (w, None),
            None => {
                let (w, map) = to.restored_after(live);
                (w, Some(map))
            }
        };
        // Keep the layout and non-local column identities alive during
        // adjustment. Pinning the entire World would copy the freshly
        // rekeyed stamp pages a second time when reviving a large subtree.
        let slots = next.ids.slot_id();
        let indices = next.indices.clone();
        // The immutable checkpoint already pins shared columns. Keep an
        // extra strong reference only for replayed or rekeyed columns.
        let mut protected = Vec::with_capacity(indices.len());
        for (ty, &i) in indices.iter() {
            if !self.local.contains(ty) {
                let column = &next.columns[i];
                let pin = (!Arc::ptr_eq(column, &to.columns[i])).then(|| column.clone());
                protected.push((i, pin));
            }
        }
        adjust(&mut next, map.as_ref());
        let clean = slots.ptr_eq(&next.ids.slot_id())
            && Arc::ptr_eq(&indices, &next.indices)
            && protected.iter().all(|(i, pin)| {
                let column = pin.as_ref().unwrap_or(&to.columns[*i]);
                Arc::ptr_eq(column, &next.columns[*i])
            });
        self.last = clean.then(|| (to.snapshot_id(), next.snapshot_id()));
        next
    }

    fn values(&self, live: &World, from: &World, to: &World) -> Option<World> {
        let (checkpoint, current) = self.last.as_ref()?;
        if !current.matches(live)
            || !checkpoint.matches(from)
            || !from.ids.shares_slots(&to.ids)
            || !Arc::ptr_eq(&from.indices, &to.indices)
        {
            return None;
        }
        let mut next = live.clone();
        for (&ty, &i) in from.indices.iter() {
            let (a, b) = (&from.columns[i], &to.columns[i]);
            if !Arc::ptr_eq(a, b) && !self.local.contains(&ty) {
                let column = live.columns.get(i)?.replay(a.as_ref(), b.as_ref())?;
                Arc::make_mut(&mut next.columns)[i] = column;
            }
        }
        Some(next)
    }
}

impl World {
    /// Capture a weak [SnapshotId] in constant time. Mutations through this
    /// API detach at least one of the two tables even with only weak observers.
    /// Interior mutation of shared component payloads is outside this contract.
    pub fn snapshot_id(&self) -> SnapshotId {
        SnapshotId {
            columns: Arc::downgrade(&self.columns),
            slots: self.ids.slot_id(),
        }
    }

    /// Compare the [SnapshotId] of two worlds without taking weak references.
    #[inline]
    pub fn same_snapshot(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.columns, &other.columns) && self.ids.shares_slots(&other.ids)
    }

    /// Store dense columns contiguously. Snapshots still share all data, but
    /// the first write to each shared column copies its entire dense buffer.
    /// Useful for catalogs built once and subsequently read many times.
    pub fn packed() -> Self {
        Self {
            packed: true,
            ..Self::default()
        }
    }

    /// Share every existing column and live handle. Columns first added on
    /// the branch use paged storage, even when the imported catalog is
    /// packed. Nested snapshots can then edit their own sparse state cheaply.
    pub fn fork_paged(&self) -> Self {
        Self {
            packed: false,
            ..self.clone()
        }
    }

    /// The current incarnation of a live entity from a related snapshot.
    /// Returns None if either side is dead or the slot has another birth.
    pub fn counterpart(&self, previous: &Self, entity: Entity) -> Option<Entity> {
        self.ids.counterpart(&previous.ids, entity)
    }

    /// Restore this snapshot after `current` without reviving handles that
    /// have since been deleted. Survivors retain their current handles. All
    /// components, including opaque ones, come from the requested snapshot.
    ///
    /// Pass an empty world as `current` to fork an independent handle space.
    /// Both source worlds remain valid even if a component's Clone or
    /// [EntityLinks::remap] panics.
    pub fn restored_after(&self, current: &Self) -> (Self, EntityMap) {
        let mut next = self.clone();
        let map = next.ids.continue_from(&current.ids);
        if !map.0.is_empty() {
            let columns = Arc::make_mut(&mut next.columns);
            for &(from, to) in &map.0 {
                for id in next.members.columns(from) {
                    writable(&mut columns[id]).rekey(from, to);
                }
            }
            for column in columns {
                if column.has_links() {
                    writable(column).relink(&map);
                }
            }
        }
        (next, map)
    }

    /// Duplicate a set of entities and all their components as one operation.
    /// Registered links within the set are redirected to the new group.
    /// Links to entities outside the set and references in the originals
    /// stay unchanged. Domain keys are ordinary values, copied verbatim.
    ///
    /// Returns None on a repeated, stale or foreign handle. A component
    /// clone or mapper which unwinds leaves the original world unchanged.
    pub fn duplicate_group(&mut self, entities: &[Entity]) -> Option<EntityMap> {
        self.copy_group_from(&self.clone(), entities, &[])
    }

    /// Copy entities between snapshots or independent worlds, allocating fresh
    /// handles in the receiver. This is atomic, including on mapper failure.
    /// All components participate, including types unknown to the receiver.
    ///
    /// Linked references within the group follow the new entities.
    /// Each `bindings` pair maps an existing source parent (or other endpoint)
    /// to an existing destination entity. Neither endpoint is copied or
    /// written. The returned map includes these pairs. Unlisted references
    /// keep their exact handle, which may be foreign in the destination.
    /// A component type must use the same link convention in both worlds.
    /// An existing receiver mapper takes precedence for that type.
    ///
    /// Returns None for a stale, foreign or repeated source entity, or if a
    /// component is plain in one world but registered with links in the other.
    pub fn copy_group_from(
        &mut self,
        source: &Self,
        entities: &[Entity],
        bindings: &[(Entity, Entity)],
    ) -> Option<EntityMap> {
        self.restore_group_from(source, entities, &[], bindings, &[])
    }

    /// Restore a subset of a checkpoint without replacing the receiving world.
    /// Fresh rows get new handles. Survivors (source, current) keep their
    /// handles and local components. All their other columns, including
    /// membership and registered links, come from the checkpoint.
    /// Bindings redirect links without copying their endpoints.
    /// As with [Self::copy_group_from], failure leaves the receiver untouched.
    pub fn restore_group_from(
        &mut self,
        source: &Self,
        fresh: &[Entity],
        survivors: &[(Entity, Entity)],
        bindings: &[(Entity, Entity)],
        local: &[TypeId],
    ) -> Option<EntityMap> {
        let mut pairs = Vec::with_capacity(fresh.len() + survivors.len() + bindings.len());
        for &(from, to) in survivors.iter().chain(bindings) {
            if !source.contains(from) || !self.contains(to) {
                return None;
            }
            pairs.push((from, to));
        }
        // Unmoved destinations are already covered by the source check below.
        if !survivors.is_empty() && pairs.iter().any(|(from, to)| from != to) {
            let mut seen = std::collections::HashSet::with_capacity(pairs.len());
            if pairs.iter().any(|&(_, to)| !seen.insert(to)) {
                return None;
            }
        }
        let mut draft = self.clone();
        for &from in fresh {
            if !source.contains(from) {
                return None;
            }
            pairs.push((from, draft.spawn()));
        }
        pairs.sort_unstable_by_key(|(e, _)| e.index());
        if pairs.windows(2).any(|p| p[0].0 == p[1].0) {
            return None;
        }
        let links = EntityMap(pairs);
        // Avoid detaching every linked child list on a scalar edit.
        let remapped = (!survivors.is_empty())
            .then(|| EntityMap(links.iter().filter(|(from, to)| from != to).collect()));
        let changes = remapped.as_ref().unwrap_or(&links);
        let mut retained = vec![
            None;
            if survivors.is_empty() {
                0
            } else {
                self.columns.len()
            }
        ];
        let local_ids = |world: &World| {
            local
                .iter()
                .filter_map(|ty| world.indices.get(ty).copied())
                .collect::<Vec<_>>()
        };
        let source_local = local_ids(source);
        let live_local = local_ids(self);
        // The common in-world case already shares the column numbering.
        // Otherwise resolve only encountered types, once per group.
        let same = Arc::ptr_eq(&source.columns, &self.columns);
        let mut ids = if same {
            Vec::new()
        } else {
            vec![None; source.columns.len()]
        };
        let all_fresh = survivors.is_empty() && bindings.is_empty();
        let revived = links
            .iter()
            .filter(|&(_, to)| all_fresh || !self.contains(to))
            .take(fresh.len());
        for (index, (from, to)) in survivors.iter().copied().chain(revived).enumerate() {
            let existing = index < survivors.len();
            for id in source.members.columns(from) {
                if existing && source_local.contains(&id) {
                    continue;
                }
                let column = &source.columns[id];
                let dest = if same {
                    id
                } else if let Some(known) = ids[id] {
                    known
                } else {
                    let known = column.register_in(&mut draft)?;
                    ids[id] = Some(known);
                    known
                };
                if existing && dest < retained.len() {
                    retained[dest] = Some(to);
                    if from == to
                        && Arc::ptr_eq(column, &self.columns[dest])
                        && (!column.has_links() || changes.0.is_empty())
                    {
                        continue;
                    }
                }
                let target = writable(&mut Arc::make_mut(&mut draft.columns)[dest]);
                if column.copy_row(from, target, to, changes) {
                    draft.members.insert(to, dest);
                }
            }
            if existing {
                for id in self.members.columns(to) {
                    if retained[id] != Some(to) && !live_local.contains(&id) {
                        writable(&mut Arc::make_mut(&mut draft.columns)[id]).erase(to);
                        draft.members.remove(to, id);
                    }
                }
            }
        }
        if !fresh.is_empty() || !survivors.is_empty() {
            *self = draft;
        }
        Some(links)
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
        self.despawn_with(entity, |_| {})
    }

    /// Like [Self::despawn], but keep the relative iteration order of the
    /// surviving `T` rows. Returns false if the entity has no `T` component.
    /// Only this column shifts its suffix. Other columns use swap removal.
    pub fn despawn_ordered<T: Clone + Send + Sync + 'static>(&mut self, entity: Entity) -> bool {
        let Some(dense) = self.column::<T>().and_then(|set| set.dense_index(entity)) else {
            return false;
        };
        let id = self.indices[&TypeId::of::<T>()];
        self.despawn_with(entity, |columns| {
            writable(&mut columns[id])
                .set_mut::<T>()
                .move_to_back(dense);
        })
    }

    fn despawn_with(
        &mut self,
        entity: Entity,
        prepare: impl FnOnce(&mut [Arc<dyn Column>]),
    ) -> bool {
        if !self.contains(entity) {
            return false;
        }
        // Clone may unwind. Keep the entire entity live until all columns
        // are writable, including the tail rows moved by swap_remove.
        let columns = Arc::make_mut(&mut self.columns);
        for id in self.members.columns(entity) {
            writable(&mut columns[id]).prepare_remove(entity);
        }
        prepare(columns);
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
        self.put(entity, value, None)
    }

    /// Insert a component and register its local entity references for
    /// [World::restored_after]. Registration is per type, within this world.
    #[track_caller]
    pub fn insert_linked<T: EntityLinks>(&mut self, entity: Entity, value: T) -> Option<T> {
        self.insert_mapped(entity, value, T::remap)
    }

    /// Like [World::insert_linked] for hosts with their own trait describing
    /// entity references. Use a single, consistent mapper for each type.
    #[track_caller]
    pub fn insert_mapped<T: Clone + Send + Sync + 'static>(
        &mut self,
        entity: Entity,
        value: T,
        remap: fn(&T, &EntityMap) -> Option<T>,
    ) -> Option<T> {
        self.put(entity, value, Some(remap))
            .unwrap_or_else(|_| panic!("cannot insert into stale or foreign entity {entity:?}"))
    }

    fn put<T: Clone + Send + Sync + 'static>(
        &mut self,
        entity: Entity,
        value: T,
        remap: Option<sparse::Remap<T>>,
    ) -> Result<Option<T>, T> {
        if !self.contains(entity) {
            return Err(value);
        }

        let id = self.register::<T>(remap);
        let set = writable(&mut Arc::make_mut(&mut self.columns)[id]).set_mut::<T>();
        if remap.is_some() {
            set.remap = remap;
        }
        Ok(set.insert(entity, value, || self.members.insert(entity, id)))
    }

    fn register<T: Clone + Send + Sync + 'static>(
        &mut self,
        remap: Option<sparse::Remap<T>>,
    ) -> usize {
        let key = TypeId::of::<T>();
        if let Some(&id) = self.indices.get(&key) {
            return id;
        }
        let mut set = SparseSet::<T>::new(self.packed);
        set.remap = remap;
        let id = self.columns.len();
        Arc::make_mut(&mut self.columns).push(Arc::new(set));
        Arc::make_mut(&mut self.indices).insert(key, id);
        id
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

    /// Compare the Entity -> T maps in two snapshots. Dense storage order,
    /// registration of an empty column and unrelated components are ignored.
    /// Shared pages count as identical. On detached pages values are compared
    /// by PartialEq. A removed and recreated entity has a different key.
    pub fn same_components<T: PartialEq + Send + Sync + 'static>(&self, other: &Self) -> bool {
        let a = self.column::<T>();
        let b = other.column::<T>();
        // Equal cardinality plus inclusion is equality. In particular we
        // cannot miss a deletion just because the last page disappeared.
        if a.map_or(0, SparseSet::len) != b.map_or(0, SparseSet::len) {
            return false;
        }
        let (Some(a), Some(b)) = (a, b) else {
            return true;
        };
        std::ptr::eq(a, b)
            || a.changed_pages(Some(b))
                .all(|(key, value)| b.get(key) == Some(value))
    }

    /// Visit rows whose key or value page is not shared with `earlier`.
    /// A candidate may still compare equal. Removed rows can be inspected
    /// by calling this in the other direction.
    pub fn changed_pages<'a, T: Send + Sync + 'static>(
        &'a self,
        earlier: &'a Self,
    ) -> impl Iterator<Item = (Entity, &'a T)> + 'a {
        let prior = earlier.column::<T>();
        self.column::<T>()
            .filter(|set| !prior.is_some_and(|p| std::ptr::eq(*set, p)))
            .into_iter()
            .flat_map(move |set| set.changed_pages(prior))
    }

    /// Iterate the dense column. Ordinary removal may move its last row to
    /// fill a hole. Use [Self::despawn_ordered] to preserve a column's order.
    pub fn iter<T: Send + Sync + 'static>(&self) -> impl Iterator<Item = (Entity, &T)> {
        self.column::<T>().into_iter().flat_map(SparseSet::iter)
    }
}

#[cfg(test)]
mod tests;
