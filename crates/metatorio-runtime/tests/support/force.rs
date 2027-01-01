//! The same force and target with a relative port and a port in orbit.
#[path = "edit_project.rs"]
mod edit_project;
pub use edit_project::{F, P};
use metatorio_core::PlanColumn;
use metatorio_core::{DualVar, LocalActivity, Location, Resource};
use metatorio_factorio_model::{FactoryId, FlowTarget, MechanicId, TargetId};
use metatorio_factorio_project::AppDocument;

pub const U: FactoryId = FactoryId(3);
pub const ROW: MechanicId = MechanicId(4);
pub const LOCAL: MechanicId = MechanicId(5);

pub fn pair(target: DualVar, here: LocalActivity, orbit: LocalActivity) -> AppDocument {
    let mut project = edit_project::project("force", U, [([ROW, LOCAL], here)]);
    project.settings.all_accessible = true;
    project.scopes[0].targets.push(FlowTarget {
        id: TargetId(6),
        flow: target.clone().into(),
        amount: 1.,
    });
    project.scopes[1].targets.push(FlowTarget {
        id: TargetId(7),
        flow: Resource::new(Location::space(), target),
        amount: 1.,
    });
    project.scopes[1].mechanics[0].mechanic = PlanColumn::placed(orbit, Some(Location::space()));
    AppDocument::from_projects(vec![project])
}
