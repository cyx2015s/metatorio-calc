//! One resource identity for World tables, budget selectors and expanded LPs.
use metatorio_core::{DualVar, LocatedDualVar, Location};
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
    match flow {
        DualVar::HeatSupply => &DualVar::Heat,
        other => other,
    }
}

impl Resource {
    /// Compare a published balance with the exact native port. In particular,
    /// heat supply and heat output only share a purchase price, not a row.
    pub fn is_balance(&self, key: &impl FlowKey) -> bool {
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

/// A Factorio balance identity. Its location and quality remain part of
/// equality, even when rules for a single physical flow are inspected.
/// Conversion reachability never makes two prices interchangeable.
pub trait FlowKey:
    Into<Resource> + std::fmt::Debug + Clone + Eq + std::hash::Hash + Send + Sync + 'static
{
    /// At the pricing boundary an ungraded heat quote may feed any grade.
    /// Keep that inlet separate from a low-temperature heat output.
    fn purchase_port(&self) -> Cow<'_, Self> {
        if *self.flow() == DualVar::Heat {
            Cow::Owned(self.at_site(DualVar::HeatSupply))
        } else {
            Cow::Borrowed(self)
        }
    }
    /// Read a report port in the correct scope. A missing planet is
    /// never an implicit default for a universe result.
    fn from_site(location: Option<&Location>, flow: &DualVar) -> Option<Self>;
    fn flow(&self) -> &DualVar;
    fn at_site(&self, flow: DualVar) -> Self;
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
impl FlowKey for DualVar {
    fn from_site(location: Option<&Location>, flow: &DualVar) -> Option<Self> {
        location.is_none().then(|| flow.clone())
    }
    fn at_site(&self, flow: DualVar) -> Self {
        flow
    }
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
    fn flow(&self) -> &DualVar {
        &self.flow
    }
    fn location(&self) -> Option<&Location> {
        Some(&self.location)
    }
}
