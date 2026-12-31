//! The same order and purchases in a factory and at one site in a universe.
use metatorio_core::{
    DualVar, LocalActivity, LocalLocatedMechanic, LocatedDualVar, LocatedMechanic, Location,
};
use metatorio_data::store::PrototypeStore;
use metatorio_runtime::{
    AppDocument, ExternalInput, ExternalInputId, FactoryDocument, FactoryId, FlowTarget,
    LocatedExternalInput, LocatedTarget, MechanicEntry, MechanicId, ProjectDocument, ProjectId,
    ProjectSettings, Runtime, TargetId, UniverseDocument, UniverseId, UniverseMechanicEntry,
    analysis::AnalysisScope, solve::SolveDiagnostics,
};

pub const P: ProjectId = ProjectId(1);
pub const F: FactoryId = FactoryId(2);
pub const U: UniverseId = UniverseId(3);
const HOME: &str = "nauvis";

/// Keep each caller's row IDs in [factory, universe] order for subsequent edits.
#[allow(dead_code)]
pub fn project(
    context: &str,
    targets: impl IntoIterator<Item = ([TargetId; 2], DualVar, f64)>,
    supplies: impl IntoIterator<Item = ([ExternalInputId; 2], DualVar, f64)>,
) -> ProjectDocument {
    project_at(Location::planet(HOME), context, targets, supplies)
}

pub fn project_at(
    location: Location,
    context: &str,
    targets: impl IntoIterator<Item = ([TargetId; 2], DualVar, f64)>,
    supplies: impl IntoIterator<Item = ([ExternalInputId; 2], DualVar, f64)>,
) -> ProjectDocument {
    let mut factory = FactoryDocument {
        id: F,
        strict_source: true,
        ..Default::default()
    };
    factory.settings.planet = location.planet_name().map(str::to_owned);
    let mut universe = UniverseDocument {
        id: U,
        strict_source: true,
        ..Default::default()
    };
    let located = |flow| LocatedDualVar::new(location.clone(), flow);
    for ([local, site], flow, amount) in targets {
        factory.targets.push(FlowTarget {
            id: local,
            flow: flow.clone(),
            amount,
        });
        universe.targets.push(LocatedTarget {
            id: site,
            flow: located(flow),
            amount,
        });
    }
    for ([local, site], flow, penalty) in supplies {
        factory.external_inputs.push(ExternalInput {
            id: local,
            flow: flow.clone(),
            penalty,
        });
        universe.external_inputs.push(LocatedExternalInput {
            id: site,
            flow: located(flow),
            penalty,
        });
    }
    ProjectDocument {
        scopes: vec![factory.into(), universe.into()],
        id: P,
        context_id: Some(context.into()),
        settings: ProjectSettings {
            all_accessible: true,
            ..Default::default()
        },
        ..Default::default()
    }
}

/// Seed the two orders with the same manual row, including disabled selections.
#[allow(dead_code)]
pub fn add_local(
    project: &mut ProjectDocument,
    [local, site]: [MechanicId; 2],
    mechanic: LocalActivity,
    enabled: bool,
) {
    let [
        metatorio_runtime::StoredScope::Factory(f),
        metatorio_runtime::StoredScope::Universe(u),
    ] = project.scopes.as_mut_slice()
    else {
        panic!("expected a paired order")
    };
    f.mechanics.push(MechanicEntry {
        id: local,
        enabled,
        mechanic: mechanic.clone(),
    });
    u.mechanics.push(UniverseMechanicEntry {
        id: site,
        enabled,
        mechanic: LocatedMechanic::Local(LocalLocatedMechanic {
            location: f
                .settings
                .planet
                .as_ref()
                .map_or(Location::Space, |planet| Location::planet(planet.as_str())),
            mechanic,
        }),
    });
}

/// The same local purchase has no location in a factory and a named site in a universe.
#[allow(dead_code)]
pub fn purchased(scope: AnalysisScope, report: &SolveDiagnostics, flow: &DualVar) -> f64 {
    let location = matches!(scope, AnalysisScope::Universe(_)).then(|| Location::planet(HOME));
    let paid = report
        .supplies
        .iter()
        .find(|p| p.resource.location == location && &p.resource.flow == flow)
        .unwrap_or_else(|| panic!("missing {flow:?} at {scope:?}: {:?}", report.supplies));
    paid.amount
}

#[allow(dead_code)]
pub fn install(data: &serde_json::Value, project: ProjectDocument) -> Runtime {
    install_store(PrototypeStore::load(data).unwrap(), project)
}

#[allow(dead_code)]
pub fn install_store(store: PrototypeStore, project: ProjectDocument) -> Runtime {
    let context = project.context_id.clone().unwrap();
    let mut rt = Runtime::from_document(AppDocument::from_projects(vec![project])).unwrap();
    rt.install_context(context, store).unwrap();
    rt
}
