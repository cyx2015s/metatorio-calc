//! One resource identity for World tables, budget selectors and expanded LPs.
use crate::{
    DualVar, LocatedDualVar, Location,
    dimensions::Dimensions,
    dual_var::{HEAT, role as port},
};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use std::borrow::Cow;

#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Default, Clone, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Resource {
    pub location: Option<Location>,
    pub flow: DualVar,
    #[serde(default, skip_serializing_if = "Dimensions::is_empty")]
    pub dimensions: Dimensions,
}

/// At a purchase boundary both spellings denote the same unrestricted
/// inlet. Do not normalize heat in balances, outputs or temperature grades.
fn supply_flow(flow: &DualVar) -> &DualVar {
    if flow.is::<port::HeatSupply>() {
        &HEAT
    } else {
        flow
    }
}

impl Resource {
    pub fn new(location: Location, flow: DualVar) -> Self {
        Self {
            location: Some(location),
            flow,
            dimensions: Default::default(),
        }
    }

    /// Authoring preserves omission. Binding a relative port substitutes
    /// only the missing placement, and never rewrites its other dimensions.
    pub fn at_default(&self, default: Option<&Location>) -> Self {
        let mut key = self.clone();
        if key.location.is_none() {
            key.location = default.cloned();
        }
        key
    }
    pub fn local_only(&self) -> bool {
        self.location.is_none() && self.dimensions.is_empty()
    }

    /// Compare a published balance with the exact native port. In particular,
    /// heat supply and heat output only share a purchase price, not a row.
    pub fn is_balance(&self, key: &impl FlowView) -> bool {
        self.location.as_ref() == key.location()
            && &self.flow == key.flow()
            && &self.dimensions == key.dimensions()
    }

    pub fn balance_key_at<'a>(
        &'a self,
        default: Option<&'a Location>,
    ) -> (Option<&'a Location>, &'a DualVar, &'a Dimensions) {
        (
            self.location.as_ref().or(default),
            &self.flow,
            &self.dimensions,
        )
    }
    pub fn supply_key_at<'a>(
        &'a self,
        default: Option<&'a Location>,
    ) -> (Option<&'a Location>, &'a DualVar, &'a Dimensions) {
        (
            self.location.as_ref().or(default),
            supply_flow(&self.flow),
            &self.dimensions,
        )
    }
    pub fn supply_key(&self) -> (Option<&Location>, &DualVar, &Dimensions) {
        (
            self.location.as_ref(),
            supply_flow(&self.flow),
            &self.dimensions,
        )
    }
}

impl From<DualVar> for Resource {
    fn from(flow: DualVar) -> Self {
        Self {
            location: None,
            dimensions: Default::default(),
            flow,
        }
    }
}

impl From<LocatedDualVar> for Resource {
    fn from(value: LocatedDualVar) -> Self {
        Self {
            location: Some(value.location),
            dimensions: Default::default(),
            flow: value.flow,
        }
    }
}

/// Site and physical role needed by measurements. A bound balance keeps
/// this view of the declared resource but compares only resolved entities.
pub trait FlowView {
    fn flow(&self) -> &DualVar;
    fn location(&self) -> Option<&Location>;
    fn dimensions(&self) -> &Dimensions {
        Dimensions::empty()
    }
    fn domain(&self) -> (Option<&Location>, &Dimensions) {
        (self.location(), self.dimensions())
    }
    fn resource(&self) -> Resource {
        Resource {
            location: self.location().cloned(),
            dimensions: self.dimensions().clone(),
            flow: self.flow().clone(),
        }
    }
    /// The reverse mapping for purchases, budgets and price reports.
    fn supply_key(&self) -> (Option<&Location>, &DualVar, &Dimensions) {
        (self.location(), supply_flow(self.flow()), self.dimensions())
    }
    fn supply_resource(&self) -> Resource {
        let (location, flow, dimensions) = self.supply_key();
        Resource {
            location: location.cloned(),
            dimensions: dimensions.clone(),
            flow: flow.clone(),
        }
    }
    fn matches_supply(&self, r: &Resource) -> bool {
        self.supply_key() == r.supply_key()
    }
}

/// Authoring names can create another resource at a given site. A frozen
/// program cannot invent a new key without resolving it in its own catalog.
pub trait FlowKey:
    FlowView + Into<Resource> + std::fmt::Debug + Clone + Eq + std::hash::Hash + Send + Sync + 'static
{
    /// At the pricing boundary an ungraded heat quote may feed any grade.
    /// Keep that inlet separate from a low-temperature heat output.
    fn purchase_port(&self) -> Cow<'_, Self> {
        if self.flow().is::<port::Heat>() {
            Cow::Owned(self.at_site(DualVar::heat_supply()))
        } else {
            Cow::Borrowed(self)
        }
    }
    /// Read a report port in the correct scope. A missing planet is
    /// never an implicit default for a universe result.
    fn from_site(location: Option<&Location>, flow: &DualVar) -> Option<Self>;
    fn at_site(&self, flow: DualVar) -> Self;
    fn from_port(port: &impl FlowView) -> Option<Self> {
        if !port.dimensions().is_empty() {
            return None;
        }
        Self::from_site(port.location(), port.flow())
    }
}
impl FlowKey for DualVar {
    fn from_site(location: Option<&Location>, flow: &DualVar) -> Option<Self> {
        location.is_none().then(|| flow.clone())
    }
    fn at_site(&self, flow: DualVar) -> Self {
        flow
    }
}
impl FlowView for DualVar {
    fn flow(&self) -> &DualVar {
        self
    }
    fn location(&self) -> Option<&Location> {
        None
    }
}
impl FlowKey for LocatedDualVar {
    fn from_site(location: Option<&Location>, flow: &DualVar) -> Option<Self> {
        Some(Self::new(location?.clone(), flow.clone()))
    }
    fn at_site(&self, flow: DualVar) -> Self {
        LocatedDualVar::new(self.location.clone(), flow)
    }
}
impl FlowView for LocatedDualVar {
    fn flow(&self) -> &DualVar {
        &self.flow
    }
    fn location(&self) -> Option<&Location> {
        Some(&self.location)
    }
}

impl FlowView for Resource {
    fn location(&self) -> Option<&Location> {
        self.location.as_ref()
    }
    fn flow(&self) -> &DualVar {
        &self.flow
    }
    fn dimensions(&self) -> &Dimensions {
        &self.dimensions
    }
}
impl FlowKey for Resource {
    fn from_site(location: Option<&Location>, flow: &DualVar) -> Option<Self> {
        Some(Self {
            location: location.cloned(),
            flow: flow.clone(),
            dimensions: Default::default(),
        })
    }
    fn from_port(port: &impl FlowView) -> Option<Self> {
        Some(port.resource())
    }
    fn at_site(&self, flow: DualVar) -> Self {
        Self {
            flow,
            location: self.location.clone(),
            dimensions: self.dimensions.clone(),
        }
    }
}

impl crate::process::FrozenProcess {
    /// Logistics sites have no implied terrain or vanilla industry. A
    /// provider declares which installations may work there.
    pub fn check_site(&self, actual: Option<&Location>) -> Result<(), String> {
        match self.required_site() {
            Some(site) if Some(site) != actual => Err(format!("该工作点只能安装在 {site}")),
            None if actual.is_some_and(|s| s.custom_id().is_some()) => {
                Err("该设备没有声明可在此物流地点运行".into())
            }
            _ => Ok(()),
        }
    }
}
