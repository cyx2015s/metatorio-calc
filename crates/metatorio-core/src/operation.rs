//! A plan chooses an activity and an optional host. Individual material
//! ports can name other sites. Neither a document ID nor an LP column
//! index is part of the choice.
use crate::{
    LocalActivity, LocatedMechanic, Location, OrbitalCargoMechanic, ProcessMechanic, Transport,
    mechanic::MechanicComponents,
};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Serialize)]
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

// A single decode preserves errors in the typed activity and avoids
// buffering every module configuration just to recognize older wrappers.
impl<'de> Deserialize<'de> for PlanColumn {
    fn deserialize<D: serde::Deserializer<'de>>(decoder: D) -> Result<Self, D::Error> {
        Self::read_archived(decoder).map(|(choice, _)| choice)
    }
}
impl PlanColumn {
    /// File capability checks must distinguish a historical shipment
    /// from an authored process. The flag never enters the activity.
    pub fn read_archived<'de, D: serde::Deserializer<'de>>(
        decoder: D,
    ) -> Result<(Self, bool), D::Error> {
        #[derive(Deserialize)]
        #[serde(rename_all = "lowercase")]
        enum Legacy {
            Local,
            Cargo,
        }
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        struct Row {
            #[serde(rename = "type")]
            old: Option<Legacy>,
            location: Option<Location>,
            activity: Option<LocalActivity>,
            shipment: Option<OrbitalCargoMechanic>,
        }
        let row = Row::deserialize(decoder)?;
        match (row.old, row.activity, row.shipment) {
            (None | Some(Legacy::Local), Some(activity), None) => {
                Ok((Self::placed(activity, row.location), false))
            }
            (Some(Legacy::Cargo), None, Some(c)) if row.location.is_none() => Ok((c.into(), true)),
            _ => Err(serde::de::Error::custom(
                "生产行缺少活动或混用了不兼容的旧字段",
            )),
        }
    }
}

impl From<LocatedMechanic> for PlanColumn {
    fn from(row: LocatedMechanic) -> Self {
        match row {
            LocatedMechanic::Local(r) => Self::placed(r.mechanic, Some(r.location)),
            LocatedMechanic::Cargo(c) => c.into(),
        }
    }
}
impl From<OrbitalCargoMechanic> for PlanColumn {
    fn from(c: OrbitalCargoMechanic) -> Self {
        let process = match c.transport {
            Transport::RocketExport => crate::process::orbital_export(),
            Transport::OrbitalDrop => crate::process::orbital_drop(),
        };
        Self::placed(
            LocalActivity::process(ProcessMechanic {
                process,
                machine: None,
                item: Some(c.item),
                peer: Some(c.platform),
            }),
            Some(c.location),
        )
    }
}
