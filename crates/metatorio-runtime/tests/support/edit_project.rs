//! In-memory editor fixtures share relative and orbital rows.
use metatorio_core::PlanColumn;
use metatorio_core::{LocalActivity, Location};
use metatorio_factorio_model::{FactoryId, MechanicId, ProductionEntry, ProjectId};
use metatorio_factorio_project::{FactoryDocument, ProjectDocument};

pub const P: ProjectId = ProjectId(1);
pub const F: FactoryId = FactoryId(2);

/// Mirror each starting row in space, keeping the caller's [relative, orbital] IDs.
pub fn project(
    context: &str,
    orbit: FactoryId,
    rows: impl IntoIterator<Item = ([MechanicId; 2], LocalActivity)>,
) -> ProjectDocument {
    let mut factory = FactoryDocument {
        id: F,
        ..Default::default()
    };
    let mut orbit = FactoryDocument {
        discover_sites: true,
        id: orbit,
        ..Default::default()
    };
    for ([local, space], activity) in rows {
        factory.mechanics.push(ProductionEntry {
            id: local,
            enabled: true,
            mechanic: activity.clone().into(),
        });
        orbit.mechanics.push(ProductionEntry {
            id: space,
            enabled: true,
            mechanic: PlanColumn::placed(activity, Some(Location::space())),
        });
    }
    ProjectDocument {
        scopes: vec![factory, orbit],
        id: P,
        context_id: Some(context.into()),
        ..Default::default()
    }
}
