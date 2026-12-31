//! The same physical choice can be examined during pricing, retained on a
//! frontier, or installed on a table. Coordinates belong to the choice;
//! neither a table ID nor a document row ID belongs to an LP column.
use crate::state::read::ReadContent;
use metatorio_core::{LocalActivity, Location, OrbitalCargoMechanic, mechanic::MechanicComponents};
use serde::Serialize;

pub use metatorio_core::PlanColumn;
/// A candidate can borrow a local operation before a row is installed.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Candidate<'a> {
    Local {
        activity: &'a LocalActivity,
        location: Option<&'a Location>,
    },
    Cargo(&'a OrbitalCargoMechanic),
}

impl<'a> Candidate<'a> {
    pub fn at_default(self, default: Option<&'a Location>) -> Self {
        match self {
            Self::Local { activity, location } => Self::Local {
                activity,
                location: location.or(default),
            },
            Self::Cargo(_) => self,
        }
    }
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

pub(crate) fn present_rows<S: serde::Serializer>(
    rows: &[PlanColumn],
    s: S,
) -> Result<S::Ok, S::Error> {
    s.collect_seq(rows.iter().map(view))
}
impl super::PlanUsage {
    pub fn selection(&self) -> crate::editor::PlanSelection {
        view(&self.column)
    }
}
fn view(column: &PlanColumn) -> crate::editor::PlanSelection {
    let (location, content) = column.parts();
    crate::editor::PlanSelection {
        location: location.cloned(),
        mechanic: content.editor_components(),
    }
}

pub(super) fn present<S: serde::Serializer>(column: &PlanColumn, s: S) -> Result<S::Ok, S::Error> {
    view(column).serialize(s)
}

// Validation, structural matching, and publication may visit a selection
// more than once. Only borrow immutable entries whose view cannot change.
mod storage {
    pub trait Stable {}
    impl Stable for super::PlanColumn {}
    impl Stable for super::Candidate<'_> {}
    impl Stable for super::super::PlanUsage {}
    impl Stable for super::LocalActivity {}
}

/// A published proposal can borrow a whole selected plan, a frontier point
/// or the numerical frame's native choices. No intermediate row vector.
pub trait PlanEntry: storage::Stable {
    fn candidate(&self) -> Candidate<'_>;
    fn parts(&self) -> (Option<&Location>, ReadContent<'_>) {
        self.candidate().parts()
    }
}

impl PlanEntry for Candidate<'_> {
    fn candidate(&self) -> Candidate<'_> {
        *self
    }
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

/// Files keep the native activity representation. IPC publishes an editor
/// projection; a detached editor cannot inject expanded ports into a file.
pub(crate) mod saved {
    use super::*;
    use serde::{Deserialize, Deserializer, Serializer};
    #[derive(Serialize, Deserialize)]
    #[serde(tag = "type", rename_all = "kebab-case", deny_unknown_fields)]
    enum Saved<A, C> {
        Local {
            #[serde(skip_serializing_if = "Option::is_none")]
            location: Option<Location>,
            activity: A,
        },
        Cargo {
            shipment: C,
        },
    }
    pub(crate) fn serialize<S: Serializer>(column: &PlanColumn, s: S) -> Result<S::Ok, S::Error> {
        let row: Saved<&LocalActivity, &OrbitalCargoMechanic> = match column {
            PlanColumn::Local { location, activity } => Saved::Local {
                location: location.clone(),
                activity,
            },
            PlanColumn::Cargo(shipment) => Saved::Cargo { shipment },
        };
        row.serialize(s)
    }
    pub(crate) fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<PlanColumn, D::Error> {
        Ok(match Saved::deserialize(d)? {
            Saved::Local { activity, location } => PlanColumn::Local { activity, location },
            Saved::Cargo { shipment } => PlanColumn::Cargo(shipment),
        })
    }
}
