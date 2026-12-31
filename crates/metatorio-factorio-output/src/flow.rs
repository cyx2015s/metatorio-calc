//! One resource identity for World tables, budget selectors and expanded LPs.
use metatorio_core::{
    DualVar, LocatedDualVar, Location,
    dual_var::{HEAT, role as port},
};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use std::borrow::Cow;

#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Resource {
    pub location: Option<Location>,
    pub flow: DualVar,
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
    /// Compare a published balance with the exact native port. In particular,
    /// heat supply and heat output only share a purchase price, not a row.
    pub fn is_balance(&self, key: &impl FlowView) -> bool {
        self.location.as_ref() == key.location() && &self.flow == key.flow()
    }

    pub fn supply_key(&self) -> (Option<&Location>, &DualVar) {
        (self.location.as_ref(), supply_flow(&self.flow))
    }
}

impl From<DualVar> for Resource {
    fn from(flow: DualVar) -> Self {
        Self {
            location: None,
            flow,
        }
    }
}

impl From<LocatedDualVar> for Resource {
    fn from(value: LocatedDualVar) -> Self {
        Self {
            location: Some(value.location),
            flow: value.flow,
        }
    }
}

/// Site and physical role needed by measurements. A bound balance keeps
/// this view of the declared resource but compares only resolved entities.
pub trait FlowView {
    fn flow(&self) -> &DualVar;
    fn location(&self) -> Option<&Location>;
    fn resource(&self) -> Resource {
        Resource {
            location: self.location().cloned(),
            flow: self.flow().clone(),
        }
    }
    /// The reverse mapping for purchases, budgets and price reports.
    fn supply_key(&self) -> (Option<&Location>, &DualVar) {
        (self.location(), supply_flow(self.flow()))
    }
    fn supply_resource(&self) -> Resource {
        let (location, flow) = self.supply_key();
        Resource {
            location: location.cloned(),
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
