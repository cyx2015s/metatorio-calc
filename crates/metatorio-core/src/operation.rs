//! A plan chooses an activity and an optional host. Individual material
//! ports can name other sites. Neither a document ID nor an LP column
//! index is part of the choice.
use crate::{LocalActivity, Location, mechanic::MechanicComponents};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PlanColumn {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub location: Option<Location>,
    pub activity: LocalActivity,
}

impl From<LocalActivity> for PlanColumn {
    fn from(activity: LocalActivity) -> Self {
        Self::placed(activity, None)
    }
}

impl PlanColumn {
    pub fn placed(activity: LocalActivity, location: Option<Location>) -> Self {
        Self { activity, location }
    }
    pub fn components(&self) -> MechanicComponents<'_> {
        self.activity.components()
    }
    pub fn location(&self) -> Option<&Location> {
        self.location.as_ref()
    }
    pub fn sites(&self) -> impl Iterator<Item = &Location> {
        self.location().into_iter().chain(self.components().peer)
    }
    /// Include absolute inventory ports even when the destination has
    /// no other equipment, purchases or orders.
    pub fn inventory_sites<'a>(
        &'a self,
        store: &'a metatorio_data::store::PrototypeStore,
    ) -> impl Iterator<Item = &'a Location> {
        let process = self
            .components()
            .process
            .and_then(|k| crate::Processes::active(store).by_key(k));
        self.sites()
            .chain(process.into_iter().flat_map(|m| m.declared_sites()))
    }
}
