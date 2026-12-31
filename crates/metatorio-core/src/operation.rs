//! An authored device or parcel. Neither the row owner nor the LP
//! activity key is part of the choice. Output providers borrow it directly.
use crate::{
    LocalActivity, LocatedMechanic, Location, OrbitalCargoMechanic, mechanic::MechanicComponents,
};

/// A local operation may use the table's ambient site. A transfer always
/// names the planet that loads or unloads the cargo.
#[derive(Debug, Clone, PartialEq)]
pub enum PlanColumn {
    Local {
        activity: LocalActivity,
        location: Option<Location>,
    },
    Cargo(OrbitalCargoMechanic),
}

impl From<LocalActivity> for PlanColumn {
    fn from(activity: LocalActivity) -> Self {
        Self::Local {
            activity,
            location: None,
        }
    }
}

impl From<LocatedMechanic> for PlanColumn {
    fn from(row: LocatedMechanic) -> Self {
        match row {
            LocatedMechanic::Local(row) => Self::Local {
                activity: row.mechanic,
                location: Some(row.location),
            },
            LocatedMechanic::Cargo(row) => Self::Cargo(row),
        }
    }
}
impl PlanColumn {
    pub fn sites(&self) -> impl Iterator<Item = &Location> {
        let end = match self {
            Self::Cargo(c) => Some(&c.platform),
            _ => None,
        };
        self.location().into_iter().chain(end)
    }

    /// Inventory touched by one authored choice. An absolute port may
    /// establish a destination without any local demand or equipment.
    pub fn inventory_sites<'a>(
        &'a self,
        store: &'a metatorio_data::store::PrototypeStore,
    ) -> impl Iterator<Item = &'a Location> {
        let process = self
            .local()
            .and_then(|m| m.process)
            .and_then(|key| crate::Processes::active(store).by_key(key));
        self.sites()
            .chain(process.into_iter().flat_map(|mode| mode.declared_sites()))
    }

    pub fn placed(activity: LocalActivity, location: Option<Location>) -> Self {
        Self::Local { activity, location }
    }

    pub fn activity(&self) -> Option<&LocalActivity> {
        if let Self::Local { activity, .. } = self {
            Some(activity)
        } else {
            None
        }
    }

    pub fn local(&self) -> Option<MechanicComponents<'_>> {
        Some(self.activity()?.components())
    }
    pub fn activity_mut(&mut self) -> Option<&mut LocalActivity> {
        if let Self::Local { activity, .. } = self {
            Some(activity)
        } else {
            None
        }
    }

    pub fn location(&self) -> Option<&Location> {
        match self {
            Self::Local { location, .. } => location.as_ref(),
            Self::Cargo(row) => Some(&row.location),
        }
    }
}
