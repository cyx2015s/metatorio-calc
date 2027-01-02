//! Physical roles own their resolution and units. Declaration fields are
//! never hashed as substitutes for the catalog entities during execution.
use super::{
    Accessible, FuelCategories, HeatTemperature, IdWithQuality, PrivatePort, PrototypeWorld,
    ResourceId, Role, Temperature,
};
use metatorio_data::store::{PrototypeCatalog, PrototypeGroup as Group, PrototypeId as Id};

#[cfg_attr(feature = "specta", derive(specta::Type), specta(inline))]
#[derive(
    Clone, Debug, Eq, Hash, PartialEq, serde::Serialize, serde::Deserialize, schemars::JsonSchema,
)]
#[serde(transparent)]
pub struct Item(pub IdWithQuality);

#[cfg_attr(feature = "specta", derive(specta::Type), specta(inline))]
#[derive(
    Clone, Debug, Eq, Hash, PartialEq, serde::Serialize, serde::Deserialize, schemars::JsonSchema,
)]
#[serde(transparent)]
pub struct Entity(pub IdWithQuality);

#[cfg_attr(feature = "specta", derive(specta::Type), specta(inline))]
#[derive(
    Clone, Debug, Eq, Hash, PartialEq, serde::Serialize, serde::Deserialize, schemars::JsonSchema,
)]
#[serde(deny_unknown_fields)]
pub struct Fluid {
    pub name: String,
    pub temperature: [Temperature; 2],
}

fn graded(world: &mut PrototypeWorld, group: Group, id: &IdWithQuality) -> (Id, Id) {
    (
        world.subject_id(group, &id.id),
        world.subject_id(Group::Quality, &id.quality),
    )
}
impl Role for Item {
    fn device_port(&self, store: &PrototypeCatalog, _: f64) -> bool {
        store.item(&self.0.id).is_some() && crate::process::quality(store, &self.0.quality)
    }
    type State = Id;
    fn resolve(&self, w: &mut PrototypeWorld) -> (Id, Id) {
        graded(w, Group::Item, &self.0)
    }
    fn access_prototype(&self) -> Option<(Group, &str)> {
        Some((Group::Item, &self.0.id))
    }
    fn label(&self) -> String {
        self.0.to_string()
    }
}
impl Role for Entity {
    type State = Id;
    fn resolve(&self, w: &mut PrototypeWorld) -> (Id, Id) {
        graded(w, Group::Entity, &self.0)
    }
    fn access_prototype(&self) -> Option<(Group, &str)> {
        Some((Group::Entity, &self.0.id))
    }
    fn label(&self) -> String {
        format!("实体 · {}", self.0)
    }
}
impl Role for Fluid {
    fn device_port(&self, store: &PrototypeCatalog, rate: f64) -> bool {
        let [lo, hi] = self.temperature;
        lo <= hi
            && (rate < 0. || lo == hi)
            && store
                .get(Group::Fluid, &self.name)
                .and_then(|p| p.component::<metatorio_data::FluidComponent>())
                .is_some_and(|f| {
                    f64::from(lo) >= f.default_temperature && f64::from(hi) <= f.max_temperature()
                })
    }
    type State = [Temperature; 2];
    fn resolve(&self, w: &mut PrototypeWorld) -> (Id, Self::State) {
        (w.subject_id(Group::Fluid, &self.name), self.temperature)
    }
    fn access_prototype(&self) -> Option<(Group, &str)> {
        Some((Group::Fluid, &self.name))
    }
    fn label(&self) -> String {
        let [lo, hi] = self.temperature;
        if lo == hi {
            format!("{} · {lo} °C", self.name)
        } else {
            format!("{} · {lo}–{hi} °C", self.name)
        }
    }
}

/// Value of a science pack, independent of the quality of its physical stock.
#[cfg_attr(feature = "specta", derive(specta::Type), specta(inline))]
#[derive(
    Clone, Debug, Eq, Hash, PartialEq, serde::Serialize, serde::Deserialize, schemars::JsonSchema,
)]
#[serde(transparent)]
pub struct VirtualScience(pub String);
impl Role for VirtualScience {
    type State = ();
    fn resolve(&self, w: &mut PrototypeWorld) -> (Id, ()) {
        (w.subject_id(Group::Item, &self.0), ())
    }
    fn label(&self) -> String {
        format!("科研 · {}", self.0)
    }
}

impl Role for ResourceId {
    fn device_port(&self, _: &PrototypeCatalog, _: f64) -> bool {
        true
    }
    type State = ();
    fn resolve(&self, w: &mut PrototypeWorld) -> (Id, ()) {
        (w.intern(Accessible::resource(self.clone())), ())
    }
    fn access_subject(&self) -> Option<Accessible> {
        Some(Accessible::resource(self.clone()))
    }
    fn label(&self) -> String {
        self.to_string()
    }
}

#[cfg_attr(feature = "specta", derive(specta::Type), specta(inline))]
#[derive(
    Clone, Debug, Eq, Hash, PartialEq, serde::Serialize, serde::Deserialize, schemars::JsonSchema,
)]
#[serde(deny_unknown_fields)]
pub struct Pollution {
    pub name: String,
}
impl Role for Pollution {
    fn device_port(&self, store: &PrototypeCatalog, _: f64) -> bool {
        store.knows_pollutant(&self.name)
    }
    type State = ();
    fn resolve(&self, w: &mut PrototypeWorld) -> (Id, ()) {
        (w.subject_id(Group::AirbornePollutant, &self.name), ())
    }
    fn label(&self) -> String {
        format!("排放 · {}", self.name)
    }
}

/// Ungraded demand and external supply occupy distinct ports. A low-grade
/// heat output must never provide a route back to a hotter network.
#[derive(Clone, Debug, Eq, Hash, PartialEq)]
pub struct Heat;
#[derive(Clone, Debug, Eq, Hash, PartialEq)]
pub struct HeatSupply;
#[cfg_attr(feature = "specta", derive(specta::Type), specta(inline))]
#[derive(
    Clone, Debug, Eq, Hash, PartialEq, serde::Serialize, serde::Deserialize, schemars::JsonSchema,
)]
#[serde(deny_unknown_fields)]
pub struct HeatAt {
    pub temperature: HeatTemperature,
}
#[derive(Clone, Debug, Eq, Hash, PartialEq)]
pub struct Electricity;

impl Role for Electricity {
    fn device_port(&self, _: &PrototypeCatalog, _: f64) -> bool {
        true
    }
    type State = ();
    fn is_energy(&self) -> bool {
        true
    }
    fn resolve(&self, w: &mut PrototypeWorld) -> (Id, ()) {
        (w.intern(Accessible::electricity()), ())
    }
    fn access_subject(&self) -> Option<Accessible> {
        Some(Accessible::electricity())
    }
    fn label(&self) -> String {
        "电力".into()
    }
}
impl Role for Heat {
    type State = ();
    fn is_energy(&self) -> bool {
        true
    }
    fn resolve(&self, w: &mut PrototypeWorld) -> (Id, ()) {
        (w.intern(Accessible::heat()), ())
    }
    fn access_subject(&self) -> Option<Accessible> {
        Some(Accessible::heat())
    }
    fn label(&self) -> String {
        "热量".into()
    }
}
impl Role for HeatSupply {
    type State = ();
    fn is_energy(&self) -> bool {
        true
    }
    fn resolve(&self, w: &mut PrototypeWorld) -> (Id, ()) {
        Heat.resolve(w)
    }
    fn access_subject(&self) -> Option<Accessible> {
        Heat.access_subject()
    }
    fn label(&self) -> String {
        "外供热量 · 不限温级".into()
    }
}
impl Role for HeatAt {
    fn device_port(&self, _: &PrototypeCatalog, _: f64) -> bool {
        self.temperature.0.is_finite() && self.temperature.0 > 0.
    }
    type State = HeatTemperature;
    fn is_energy(&self) -> bool {
        true
    }
    fn resolve(&self, w: &mut PrototypeWorld) -> (Id, Self::State) {
        (Heat.resolve(w).0, self.temperature)
    }
    fn access_subject(&self) -> Option<Accessible> {
        Heat.access_subject()
    }
    fn label(&self) -> String {
        format!("热量 · {} °C", self.temperature.0)
    }
}

#[cfg_attr(feature = "specta", derive(specta::Type), specta(inline))]
#[derive(
    Clone, Debug, Eq, Hash, PartialEq, serde::Serialize, serde::Deserialize, schemars::JsonSchema,
)]
#[serde(deny_unknown_fields)]
pub struct FluidHeat {
    pub filter: String,
}
#[cfg_attr(feature = "specta", derive(specta::Type), specta(inline))]
#[derive(
    Clone, Debug, Eq, Hash, PartialEq, serde::Serialize, serde::Deserialize, schemars::JsonSchema,
)]
#[serde(deny_unknown_fields)]
pub struct FluidFuel {
    pub filter: String,
}
fn filtered(w: &mut PrototypeWorld, name: &str) -> Id {
    if name.is_empty() {
        w.services()
    } else {
        w.subject_id(Group::Fluid, name)
    }
}
fn filter_label(s: &str) -> &str {
    if s.is_empty() { "不限" } else { s }
}
impl Role for FluidHeat {
    type State = ();
    fn is_energy(&self) -> bool {
        true
    }
    fn resolve(&self, w: &mut PrototypeWorld) -> (Id, ()) {
        (filtered(w, &self.filter), ())
    }
    fn label(&self) -> String {
        format!("流体热量 · {}", filter_label(&self.filter))
    }
}
impl Role for FluidFuel {
    type State = ();
    fn is_energy(&self) -> bool {
        true
    }
    fn resolve(&self, w: &mut PrototypeWorld) -> (Id, ()) {
        (filtered(w, &self.filter), ())
    }
    fn label(&self) -> String {
        format!("流体燃料 · {}", filter_label(&self.filter))
    }
}

/// Category overlap is not transitive. A supply cannot be a relay between
/// two independent types of burner, even if their accepted sets intersect.
#[cfg_attr(feature = "specta", derive(specta::Type), specta(inline))]
#[derive(
    Clone, Debug, Eq, Hash, PartialEq, serde::Serialize, serde::Deserialize, schemars::JsonSchema,
)]
#[serde(deny_unknown_fields)]
pub struct ItemFuel {
    pub category: FuelCategories,
    #[serde(default)]
    pub has_burnt_result: bool,
}
#[cfg_attr(feature = "specta", derive(specta::Type), specta(inline))]
#[derive(
    Clone, Debug, Eq, Hash, PartialEq, serde::Serialize, serde::Deserialize, schemars::JsonSchema,
)]
#[serde(deny_unknown_fields)]
pub struct ItemFuelSupply {
    pub category: FuelCategories,
    #[serde(default)]
    pub has_burnt_result: bool,
}
#[derive(Clone, Debug, Eq, Hash, PartialEq)]
pub struct Burner {
    pub categories: Box<[Id]>,
    pub has_burnt_result: bool,
}
impl Burner {
    pub fn supplies(&self, demand: &Self) -> bool {
        FuelCategories::check_burner(
            &self.categories,
            self.has_burnt_result,
            &demand.categories,
            demand.has_burnt_result,
        )
        .is_ok()
    }
}
fn fuel_state(w: &mut PrototypeWorld, c: &FuelCategories, spent: bool) -> (Id, Burner) {
    let categories = c
        .iter()
        .map(|name| w.subject_id(Group::FuelCategory, name))
        .collect();
    (
        w.services(),
        Burner {
            categories,
            has_burnt_result: spent,
        },
    )
}
fn fuel_label(role: &str, category: &FuelCategories, spent: bool) -> String {
    let residue = if spent { " · 有燃尽产物" } else { "" };
    format!("{role} · {}{residue}", category.join(" / "))
}
impl Role for ItemFuel {
    type State = Burner;
    fn is_energy(&self) -> bool {
        true
    }
    fn resolve(&self, w: &mut PrototypeWorld) -> (Id, Burner) {
        fuel_state(w, &self.category, self.has_burnt_result)
    }
    fn label(&self) -> String {
        fuel_label("燃料需求", &self.category, self.has_burnt_result)
    }
}
impl Role for ItemFuelSupply {
    type State = Burner;
    fn is_energy(&self) -> bool {
        true
    }
    fn resolve(&self, w: &mut PrototypeWorld) -> (Id, Burner) {
        fuel_state(w, &self.category, self.has_burnt_result)
    }
    fn label(&self) -> String {
        fuel_label("燃料供给", &self.category, self.has_burnt_result)
    }
}

#[derive(Clone, Debug, Eq, Hash, PartialEq)]
pub struct RocketSlotCapacity;
impl Role for RocketSlotCapacity {
    type State = ();
    fn resolve(&self, w: &mut PrototypeWorld) -> (Id, ()) {
        (w.services(), ())
    }
    fn label(&self) -> String {
        "火箭槽位".into()
    }
}
#[derive(Clone, Debug, Eq, Hash, PartialEq)]
pub struct RocketWeightCapacity;
impl Role for RocketWeightCapacity {
    type State = ();
    fn resolve(&self, w: &mut PrototypeWorld) -> (Id, ()) {
        (w.services(), ())
    }
    fn label(&self) -> String {
        "火箭载重".into()
    }
}

#[cfg_attr(feature = "specta", derive(specta::Type), specta(inline))]
#[derive(
    Clone, Debug, Eq, Hash, PartialEq, serde::Serialize, serde::Deserialize, schemars::JsonSchema,
)]
#[serde(deny_unknown_fields)]
pub struct Custom {
    pub name: String,
}
impl Role for Custom {
    type State = String;
    fn resolve(&self, w: &mut PrototypeWorld) -> (Id, String) {
        (w.services(), self.name.clone())
    }
    fn label(&self) -> String {
        format!("自定义 · {}", self.name)
    }
}
impl Role for PrivatePort {
    type State = Self;
    fn resolve(&self, w: &mut PrototypeWorld) -> (Id, Self) {
        (w.services(), *self)
    }
}

// A draft field waiting for a choice, rejected by the model validator.
#[derive(Clone, Debug, Eq, Hash, PartialEq)]
pub struct Unknown;
impl Role for Unknown {
    type State = ();
    fn resolve(&self, w: &mut PrototypeWorld) -> (Id, ()) {
        (w.services(), ())
    }
}
