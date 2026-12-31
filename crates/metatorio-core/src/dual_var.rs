//! Authoring and transport vocabulary for physical balances.
//! Roles are independent Rust component types. The graph and the bound
//! calculation use the catalog's entity IDs, never the wire discriminant.
use crate::prototype_world::value::{Structural, Value};
use crate::{Accessible, PrototypeWorld, Temperature};
use metatorio_data::store::{PrototypeCatalog, PrototypeGroup};
use metatorio_ecs::Entity;
use std::{
    fmt::Debug,
    hash::Hash,
    sync::{Arc, LazyLock},
};

mod binding;
pub use binding::FlowId;
pub mod role;
mod wire;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::id::IdWithQuality;

mod fuel;
pub use fuel::FuelCategories;
mod resource;
pub use resource::{ResourceId, ResourceName, ResourceNamespace};

/// An exact heat network grade in °C. The prototype API uses doubles. Rounding
/// a producer up, even by a fraction of a degree, can create an invalid edge.
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Clone, Copy, Serialize, Deserialize, JsonSchema)]
#[serde(transparent)]
pub struct HeatTemperature(pub f64);

impl PartialEq for HeatTemperature {
    fn eq(&self, other: &Self) -> bool {
        self.0.to_bits() == other.0.to_bits()
    }
}
impl Eq for HeatTemperature {}
impl std::hash::Hash for HeatTemperature {
    fn hash<H: std::hash::Hasher>(&self, state: &mut H) {
        self.0.to_bits().hash(state);
    }
}

/// Transient balance owned by a physics rule. A local serial number alone
/// is insufficient when independently registered rules lower the same site.
/// The role is a Rust marker type and never crosses a file or IPC boundary.
#[derive(Debug, Clone, Copy, Hash, PartialEq, Eq)]
pub struct PrivatePort {
    role: std::any::TypeId,
    key: u64,
}

/// An independent role may be implemented outside the core. The owning
/// prototype and the role's typed state must determine the complete key.
/// A public resource contract implements this trait directly. Native
/// model-only roles do not acquire a file representation implicitly.
pub trait Role: Debug + Send + Sync + 'static {
    type State: Eq + Hash + Clone + Send + Sync + 'static
    where
        Self: Sized;
    fn resolve(&self, world: &mut PrototypeWorld) -> (Entity, Self::State)
    where
        Self: Sized;
    fn is_energy(&self) -> bool {
        false
    }

    /// Device ports require explicit physical admission. Model-only roles
    /// cannot be injected from a game script.
    fn device_port(&self, _store: &PrototypeCatalog, _rate: f64) -> bool {
        false
    }

    /// No projected dependency for costs, emissions and other services.
    fn access_prototype(&self) -> Option<(PrototypeGroup, &str)> {
        None
    }
    fn access_subject(&self) -> Option<Accessible> {
        self.access_prototype()
            .map(|(group, name)| Accessible::for_prototype(group, name.to_owned()))
    }
    fn label(&self) -> String {
        format!("{self:?}")
    }
}

// Erasure is confined to the declaration. ECS storage and state queries
// remain typed. Equality also includes the concrete type of the role.
trait Declaration: Structural + Role {
    fn private(&self) -> bool;
    fn bind(&self, world: &mut PrototypeWorld, key: &DualVar) -> Result<FlowId, String>;
}
impl<R: Role + Eq + Hash + Clone> Declaration for R {
    fn private(&self) -> bool {
        !wire::published::<R>()
    }
    fn bind(&self, world: &mut PrototypeWorld, key: &DualVar) -> Result<FlowId, String> {
        world.attach(self, key)
    }
}

#[derive(Clone, PartialEq, Eq, Hash)]
pub struct DualVar(Value<dyn Declaration>);
impl std::ops::Deref for DualVar {
    type Target = dyn Role;
    fn deref(&self) -> &Self::Target {
        self.0.get_ref()
    }
}
impl Debug for DualVar {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        self.0.get_ref().fmt(f)
    }
}
impl Default for DualVar {
    fn default() -> Self {
        Self::new(role::Unknown)
    }
}

pub static HEAT: LazyLock<DualVar> = LazyLock::new(|| DualVar::new(role::Heat));
pub static HEAT_SUPPLY: LazyLock<DualVar> = LazyLock::new(|| DualVar::new(role::HeatSupply));
pub static ELECTRICITY: LazyLock<DualVar> = LazyLock::new(|| DualVar::new(role::Electricity));

impl DualVar {
    pub fn new<R: Role + Eq + Hash + Clone>(role: R) -> Self {
        Self(Value(Arc::new(role)))
    }
    pub fn get<R: Role>(&self) -> Option<&R> {
        self.0.get()
    }
    pub fn is<R: Role>(&self) -> bool {
        self.get::<R>().is_some()
    }
    pub fn item(id: IdWithQuality) -> Self {
        Self::new(role::Item(id))
    }
    pub fn entity(id: IdWithQuality) -> Self {
        Self::new(role::Entity(id))
    }
    pub fn resource(id: ResourceId) -> Self {
        Self::new(id)
    }
    pub fn fluid(name: String, temperature: [Temperature; 2]) -> Self {
        Self::new(role::Fluid { name, temperature })
    }
    pub fn pollution(name: String) -> Self {
        Self::new(role::Pollution { name })
    }
    pub fn custom(name: String) -> Self {
        Self::new(role::Custom { name })
    }
    pub fn fluid_fuel(filter: String) -> Self {
        Self::new(role::FluidFuel { filter })
    }
    pub fn fluid_heat(filter: String) -> Self {
        Self::new(role::FluidHeat { filter })
    }
    pub fn item_fuel(category: FuelCategories, has_burnt_result: bool) -> Self {
        Self::new(role::ItemFuel {
            category,
            has_burnt_result,
        })
    }
    pub fn item_fuel_supply(category: FuelCategories, has_burnt_result: bool) -> Self {
        Self::new(role::ItemFuelSupply {
            category,
            has_burnt_result,
        })
    }
    pub fn virtual_science(name: String) -> Self {
        Self::new(role::VirtualScience(name))
    }
    pub fn rocket_slots() -> Self {
        Self::new(role::RocketSlotCapacity)
    }
    pub fn rocket_weight() -> Self {
        Self::new(role::RocketWeightCapacity)
    }
    pub fn heat_grade(temperature: HeatTemperature) -> Self {
        Self::new(role::HeatAt { temperature })
    }
    pub fn electricity() -> Self {
        ELECTRICITY.clone()
    }
    pub fn heat() -> Self {
        HEAT.clone()
    }
    pub fn heat_supply() -> Self {
        HEAT_SUPPLY.clone()
    }

    pub fn item_id(&self) -> Option<&IdWithQuality> {
        Some(&self.get::<role::Item>()?.0)
    }
    pub fn entity_id(&self) -> Option<&IdWithQuality> {
        Some(&self.get::<role::Entity>()?.0)
    }
    pub fn resource_id(&self) -> Option<&ResourceId> {
        self.get()
    }
    pub fn is_heat(&self) -> bool {
        self.is::<role::Heat>() || self.is::<role::HeatSupply>() || self.is::<role::HeatAt>()
    }
    pub fn graded(&self) -> Option<&IdWithQuality> {
        self.item_id().or_else(|| self.entity_id())
    }
    pub fn fuel_categories(&self) -> Option<&FuelCategories> {
        self.get::<role::ItemFuel>()
            .map(|f| &f.category)
            .or_else(|| self.get::<role::ItemFuelSupply>().map(|f| &f.category))
    }
    pub fn fluid_filter(&self) -> Option<&str> {
        self.get::<role::FluidFuel>()
            .map(|f| f.filter.as_str())
            .or_else(|| self.get::<role::FluidHeat>().map(|f| f.filter.as_str()))
            .filter(|s| !s.is_empty())
    }
    pub fn is_material(&self) -> bool {
        self.is::<role::Item>() || self.is::<role::Fluid>()
    }

    /// Distinct rules may allocate the same key without coordinating IDs.
    pub fn private<R: 'static>(key: u64) -> Self {
        Self::new(PrivatePort {
            role: std::any::TypeId::of::<R>(),
            key,
        })
    }

    pub fn private_key<R: 'static>(&self) -> Option<u64> {
        let port = self.get::<PrivatePort>()?;
        (port.role == std::any::TypeId::of::<R>()).then_some(port.key)
    }

    pub fn internal(&self) -> bool {
        self.0.get_ref().private()
    }

    /// Compatibility is directed and non-transitive. Keep physical fuel and
    /// ordinary category conversions on exactly the same acceptance rule.
    pub fn supplies_burner(&self, demand: &Self) -> bool {
        let (Some(feed), Some(need)) = (
            self.get::<role::ItemFuelSupply>(),
            demand.get::<role::ItemFuel>(),
        ) else {
            return false;
        };
        FuelCategories::check_burner(
            &feed.category,
            feed.has_burnt_result,
            &need.category,
            need.has_burnt_result,
        )
        .is_ok()
    }

    /// A free surplus would manufacture spent items with no consumer.
    pub fn requires_energy_use(&self) -> bool {
        self.get::<role::ItemFuelSupply>()
            .is_some_and(|p| p.has_burnt_result)
            || self
                .get::<role::ItemFuel>()
                .is_some_and(|p| p.has_burnt_result)
    }

    pub fn heat_at(temperature: f64) -> Self {
        if temperature.is_finite() && temperature > 15.0 {
            Self::new(role::HeatAt {
                temperature: HeatTemperature(temperature),
            })
        } else {
            Self::heat()
        }
    }
}

#[cfg(test)]
mod tests_private {
    use super::*;
    #[test]
    fn private_roles_share_no_ids_and_never_go_on_the_wire() {
        struct Heat;
        struct Lift;
        let a = DualVar::private::<Heat>(7);
        let b = DualVar::private::<Lift>(7);
        assert_ne!(a, b);
        assert_eq!(a.private_key::<Heat>(), Some(7));
        assert_eq!(a.private_key::<Lift>(), None);
        assert!(a.internal());
        assert!(serde_json::to_string(&b).is_err());
        assert!(serde_json::from_str::<DualVar>(r#"{"Internal":7}"#).is_err());
    }
}
