//! The same physical choice can be examined during pricing, retained on a
//! frontier, or installed on a table. Coordinates belong to the choice;
//! neither a table ID nor a document row ID belongs to an LP column.
use crate::MechanicId;
use metatorio_core::{LocalActivity, Location, mechanic::MechanicComponents};
use serde::Serialize;

pub use metatorio_core::PlanColumn;
/// A candidate can borrow any complete activity before installation.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Candidate<'a> {
    pub activity: &'a LocalActivity,
    pub location: Option<&'a Location>,
}

impl<'a> Candidate<'a> {
    pub fn at_default(self, default: Option<&'a Location>) -> Self {
        Self {
            location: self.location.or(default),
            ..self
        }
    }

    pub fn parts(self) -> (Option<&'a Location>, MechanicComponents<'a>) {
        (self.location, self.activity.components())
    }

    pub fn owned(self) -> PlanColumn {
        PlanColumn::placed(self.activity.clone(), self.location.cloned())
    }
}

#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Clone, Serialize)]
pub struct PlanUsage {
    pub id: MechanicId,
    #[cfg_attr(feature = "specta", specta(type = PlanSelection))]
    #[serde(serialize_with = "present")]
    pub column: PlanColumn,
    /// Which parts of the original selection were actually in use. Keep the
    /// unmodified choice available for adoption and later editing.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reception: Option<metatorio_core::modules::ModuleReception>,
    /// An idle configuration may preserve a conversion needed by the plan.
    pub amount: f64,
}

pub fn present_rows<S: serde::Serializer>(rows: &[PlanColumn], s: S) -> Result<S::Ok, S::Error> {
    s.collect_seq(rows.iter().map(view))
}
impl PlanUsage {
    pub fn selection(&self) -> PlanSelection {
        view(&self.column)
    }
}
fn view(column: &PlanColumn) -> PlanSelection {
    let (location, content) = column.parts();
    PlanSelection {
        location: location.cloned(),
        mechanic: content.values(),
    }
}

fn present<S: serde::Serializer>(column: &PlanColumn, s: S) -> Result<S::Ok, S::Error> {
    view(column).serialize(s)
}

// Validation, structural matching, and publication may visit a selection
// more than once. Only borrow immutable entries whose view cannot change.
mod storage {
    pub trait Stable {}
    impl Stable for super::PlanColumn {}
    impl Stable for super::Candidate<'_> {}
    impl Stable for super::PlanUsage {}
    impl Stable for super::LocalActivity {}
}

/// A published proposal can borrow a whole selected plan, a frontier point
/// or the numerical frame's native choices. No intermediate row vector.
pub trait PlanEntry: storage::Stable {
    fn candidate(&self) -> Candidate<'_>;
    fn parts(&self) -> (Option<&Location>, MechanicComponents<'_>) {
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
        Candidate {
            activity: &self.activity,
            location: self.location(),
        }
    }
}

impl PlanEntry for PlanUsage {
    fn candidate(&self) -> Candidate<'_> {
        self.column.candidate()
    }
}

impl PlanEntry for LocalActivity {
    fn candidate(&self) -> Candidate<'_> {
        Candidate {
            activity: self,
            location: None,
        }
    }
}

pub mod existing;

/// An analysis result has a selection, but is not yet a document entity.
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Serialize)]
pub struct PlanSelection {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub location: Option<Location>,
    pub mechanic: metatorio_core::mechanic::ComponentValues,
}
