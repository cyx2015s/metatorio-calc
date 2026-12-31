//! The same physical choice can be examined during pricing, retained on a
//! frontier, or installed on a table. Coordinates belong to the choice;
//! neither a table ID nor a document row ID belongs to an LP column.
use crate::state::read::ReadContent;
use metatorio_core::{
    LocalActivity, LocatedMechanic, Location, OrbitalCargoMechanic, mechanic::MechanicComponents,
};
use serde::Serialize;

/// A local operation may use the table's ambient site. A transfer always
/// names the planet that loads or unloads the cargo.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Choice<A, S, T> {
    Local { activity: A, location: Option<S> },
    Cargo(T),
}

pub type PlanColumn = Choice<LocalActivity, Location, OrbitalCargoMechanic>;
pub type Candidate<'a> = Choice<&'a LocalActivity, &'a Location, &'a OrbitalCargoMechanic>;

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

impl<'a> Candidate<'a> {
    pub fn activity(self) -> Option<(&'a LocalActivity, Option<&'a Location>)> {
        match self {
            Self::Local { activity, location } => Some((activity, location)),
            Self::Cargo(_) => None,
        }
    }

    pub fn local(self) -> Option<MechanicComponents<'a>> {
        self.parts().1.local()
    }

    pub fn parts(self) -> (Option<&'a Location>, ReadContent<'a>) {
        match self {
            Self::Local { activity, location } => {
                (location, ReadContent::Local(activity.components()))
            }
            Self::Cargo(row) => (
                Some(&row.location),
                ReadContent::Cargo(row.transport, &row.item, &row.platform),
            ),
        }
    }

    pub fn owned(self) -> PlanColumn {
        match self {
            Self::Local { activity, location } => PlanColumn::Local {
                activity: activity.clone(),
                location: location.cloned(),
            },
            Self::Cargo(row) => PlanColumn::Cargo(row.clone()),
        }
    }
}

impl PlanColumn {
    pub fn parts(&self) -> (Option<&Location>, ReadContent<'_>) {
        self.candidate().parts()
    }

    pub fn local(&self) -> Option<MechanicComponents<'_>> {
        self.parts().1.local()
    }

    pub fn location(&self) -> Option<&Location> {
        match self {
            Self::Local { location, .. } => location.as_ref(),
            Self::Cargo(row) => Some(&row.location),
        }
    }
}

impl Serialize for PlanColumn {
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        let (location, content) = self.parts();
        crate::editor::PlanSelection {
            location: location.cloned(),
            mechanic: content.editor_components(),
        }
        .serialize(s)
    }
}

// Validation, structural matching, and publication may visit a selection
// more than once. Only borrow immutable entries whose view cannot change.
mod storage {
    pub trait Stable {}
    impl Stable for super::PlanColumn {}
    impl Stable for super::super::PlanUsage {}
    impl Stable for super::LocalActivity {}
    impl Stable for super::LocatedMechanic {}
}

/// A published proposal can borrow a whole selected plan, a frontier point
/// or the numerical frame's native choices. No intermediate row vector.
pub trait PlanEntry: storage::Stable {
    fn candidate(&self) -> Candidate<'_>;
}

impl PlanEntry for PlanColumn {
    fn candidate(&self) -> Candidate<'_> {
        match self {
            Self::Local { activity, location } => Candidate::Local {
                activity,
                location: location.as_ref(),
            },
            Self::Cargo(cargo) => Candidate::Cargo(cargo),
        }
    }
}

impl PlanEntry for super::PlanUsage {
    fn candidate(&self) -> Candidate<'_> {
        self.column.candidate()
    }
}

impl PlanEntry for LocalActivity {
    fn candidate(&self) -> Candidate<'_> {
        Candidate::Local {
            activity: self,
            location: None,
        }
    }
}

impl PlanEntry for LocatedMechanic {
    fn candidate(&self) -> Candidate<'_> {
        match self {
            LocatedMechanic::Local(row) => Candidate::Local {
                activity: &row.mechanic,
                location: Some(&row.location),
            },
            LocatedMechanic::Cargo(row) => Candidate::Cargo(row),
        }
    }
}
