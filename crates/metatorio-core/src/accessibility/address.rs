//! Portable names used by project settings, declarations and reports.
//! Resolved graph nodes are ECS entities in the calculation's PrototypeWorld.
use crate::prototype_world::value::{Structural, Value};
use crate::{DualVar, ResourceId};
use metatorio_data::store::PrototypeGroup;
use std::sync::Arc;

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Accessible(pub(super) Value);

#[derive(Debug, PartialEq, Eq, Hash)]
struct Named {
    group: PrototypeGroup,
    name: String,
}
#[derive(Debug, PartialEq, Eq, Hash)]
struct Electricity;
#[derive(Debug, PartialEq, Eq, Hash)]
struct Heat;

impl Accessible {
    pub(crate) fn new(value: impl Structural) -> Self {
        Self(Value(Arc::new(value)))
    }
    pub fn for_prototype(group: PrototypeGroup, name: String) -> Self {
        Self::new(Named { group, name })
    }
    pub fn prototype(&self) -> Option<(PrototypeGroup, &str)> {
        let key = self.0.get::<Named>()?;
        Some((key.group, &key.name))
    }
    pub fn name_in(&self, group: PrototypeGroup) -> Option<&str> {
        self.prototype().filter(|p| p.0 == group).map(|p| p.1)
    }
    pub fn resource(id: ResourceId) -> Self {
        Self::new(id)
    }
    pub fn resource_id(&self) -> Option<&ResourceId> {
        self.0.get()
    }
    pub fn electricity() -> Self {
        Self::new(Electricity)
    }
    pub fn heat() -> Self {
        Self::new(Heat)
    }
    pub fn is_electricity(&self) -> bool {
        self.0.get::<Electricity>().is_some()
    }
    pub fn is_heat(&self) -> bool {
        self.0.get::<Heat>().is_some()
    }
    pub fn technology(name: String) -> Self {
        Self::for_prototype(PrototypeGroup::Technology, name)
    }
    pub fn recipe(name: String) -> Self {
        Self::for_prototype(PrototypeGroup::Recipe, name)
    }
    pub fn quality(name: String) -> Self {
        Self::for_prototype(PrototypeGroup::Quality, name)
    }
    pub fn item(name: String) -> Self {
        Self::for_prototype(PrototypeGroup::Item, name)
    }
    pub fn fluid(name: String) -> Self {
        Self::for_prototype(PrototypeGroup::Fluid, name)
    }
    pub fn entity(name: String) -> Self {
        Self::for_prototype(PrototypeGroup::Entity, name)
    }
    pub fn asteroid_chunk(name: String) -> Self {
        Self::for_prototype(PrototypeGroup::AsteroidChunk, name)
    }
    pub fn space(name: String) -> Self {
        Self::for_prototype(PrototypeGroup::SpaceLocation, name)
    }
    pub fn planet(name: String) -> Self {
        Self::for_prototype(PrototypeGroup::Planet, name)
    }

    pub fn from_flow(flow: &DualVar) -> Option<Self> {
        flow.access_subject()
    }
}

impl std::fmt::Display for Accessible {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        if let Some((group, name)) = self.prototype() {
            return write!(f, "{} · {name}", group.key());
        }
        if let Some(key) = self.resource_id() {
            return write!(f, "资源 · {key}");
        }
        if self.is_electricity() {
            return f.write_str("electricity");
        }
        if self.is_heat() {
            return f.write_str("heat");
        }
        write!(f, "{:?}", self.0)
    }
}
