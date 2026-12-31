//! A calculation starts on a CoW branch of the imported prototype world.
//! Real prototypes keep their entities. A declared contract, physical service
//! or unresolved reference receives an entity in this branch only.
pub mod dimensions;
pub(crate) mod value;
use crate::Accessible;
use metatorio_data::store::{
    AIndexMap, PrototypeGroup, PrototypeIdentity, PrototypeNames, PrototypeStore, Retired,
};
use metatorio_ecs::{Entity, World};
use std::sync::Arc;

#[derive(Clone)]
pub struct PrototypeWorld {
    world: World,
    services: Entity,
    names: PrototypeNames,
    extra: Arc<AIndexMap<Accessible, Entity>>,
}

impl std::fmt::Debug for PrototypeWorld {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PrototypeWorld")
            .field("extra", &self.extra.len())
            .finish_non_exhaustive()
    }
}

// Independent queries of one published catalog start with the same
// service and contract entities. The fork shares columns, never projections.
struct Base(PrototypeWorld);
impl metatorio_data::store::Projection for Base {
    fn build(store: &PrototypeStore) -> Self {
        let (mut world, names) = store.fork();
        let services = world.spawn();
        let mut root = PrototypeWorld {
            world,
            names,
            services,
            extra: Default::default(),
        };
        root.intern(Accessible::electricity());
        root.intern(Accessible::heat());
        if let Some(processes) = store.resource::<crate::Processes>() {
            for id in processes.resources() {
                root.intern(Accessible::resource(id.clone()));
            }
        }
        Self(root)
    }
}

impl PrototypeWorld {
    pub fn new(store: &PrototypeStore) -> Self {
        store.projection::<Base>().0.clone()
    }

    /// Owner for abstract services with no real game prototype. Each role
    /// supplies its own typed state, including any private serial number.
    pub fn services(&self) -> Entity {
        self.services
    }

    pub(crate) fn extra_entities(&self) -> impl Iterator<Item = Entity> + '_ {
        self.extra.values().copied()
    }

    /// A missing reference in a partial dump must not resolve to a similarly
    /// named prototype in another group or a different imported catalog.
    pub fn subject_id(&mut self, group: PrototypeGroup, name: &str) -> Entity {
        self.prototype(group, name)
            .unwrap_or_else(|| self.intern(Accessible::for_prototype(group, name.to_owned())))
    }

    pub fn world(&self) -> &World {
        &self.world
    }
    pub(crate) fn world_mut(&mut self) -> &mut World {
        &mut self.world
    }

    /// Exact lookup. An asteroid chunk and an entity may have the same name.
    pub fn prototype(&self, group: PrototypeGroup, name: &str) -> Option<Entity> {
        let id = self.names.find(group, name)?;
        self.world.get::<Retired>(id).is_none().then_some(id)
    }

    pub fn resolve(&self, key: &Accessible) -> Option<Entity> {
        key.prototype()
            .and_then(|(group, name)| self.prototype(group, name))
            .or_else(|| self.extra.get(key).copied())
    }

    /// Borrow the original name, or a reference-only name from a partial dump.
    pub fn prototype_ref(&self, id: Entity) -> Option<(PrototypeGroup, &str)> {
        if let Some(record) = self.world.get::<PrototypeIdentity>(id) {
            return self
                .world
                .get::<Retired>(id)
                .is_none()
                .then_some((record.group, record.name.as_str()));
        }
        self.world.get::<Accessible>(id)?.prototype()
    }

    /// Only a caller crossing the portable boundary needs an owned address.
    pub fn address(&self, id: Entity) -> Option<Accessible> {
        if let Some(key) = self.world.get::<Accessible>(id) {
            return Some(key.clone());
        }
        let (group, name) = self.prototype_ref(id)?;
        Some(Accessible::for_prototype(group, name.to_owned()))
    }

    pub fn intern(&mut self, key: Accessible) -> Entity {
        if let Some(id) = self.resolve(&key) {
            return id;
        }
        let id = self.world.spawn();
        Arc::make_mut(&mut self.extra).insert(key.clone(), id);
        self.world.insert(id, key);
        id
    }
}
