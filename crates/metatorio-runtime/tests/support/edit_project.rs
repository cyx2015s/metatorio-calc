//! In-memory editor fixtures share one factory and one universe.
use metatorio_core::{LocalActivity, LocalLocatedMechanic, LocatedMechanic, Location};
use metatorio_runtime::{
    FactoryDocument, FactoryId, MechanicEntry, MechanicId, ProjectDocument, ProjectId,
    UniverseDocument, UniverseId, UniverseMechanicEntry,
};

pub const P: ProjectId = ProjectId(1);
pub const F: FactoryId = FactoryId(2);

/// Mirror each starting row in space, keeping the caller's [factory, universe] IDs.
pub fn project(
    context: &str,
    universe: UniverseId,
    rows: impl IntoIterator<Item = ([MechanicId; 2], LocalActivity)>,
) -> ProjectDocument {
    let mut factory = FactoryDocument {
        id: F,
        ..Default::default()
    };
    let mut universe = UniverseDocument {
        id: universe,
        ..Default::default()
    };
    for ([local, space], activity) in rows {
        factory.mechanics.push(MechanicEntry {
            id: local,
            enabled: true,
            mechanic: activity.clone(),
        });
        universe.mechanics.push(UniverseMechanicEntry {
            id: space,
            enabled: true,
            mechanic: LocatedMechanic::Local(LocalLocatedMechanic {
                location: Location::Space,
                mechanic: activity,
            }),
        });
    }
    ProjectDocument {
        id: P,
        context_id: Some(context.into()),
        factories: vec![factory],
        universes: vec![universe],
        ..Default::default()
    }
}
