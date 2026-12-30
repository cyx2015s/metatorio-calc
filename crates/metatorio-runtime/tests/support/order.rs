//! The same order and purchases in a factory and on Nauvis in a universe.
use metatorio_core::{DualVar, LocatedDualVar, Location};
use metatorio_data::store::PrototypeStore;
use metatorio_runtime::{
    AppDocument, ExternalInput, ExternalInputId, FactoryDocument, FactoryId, FlowTarget,
    LocatedExternalInput, LocatedTarget, ProjectDocument, ProjectId, ProjectSettings, Runtime,
    TargetId, UniverseDocument, UniverseId,
};

pub const P: ProjectId = ProjectId(1);
pub const F: FactoryId = FactoryId(2);
pub const U: UniverseId = UniverseId(3);

/// Keep each caller's row IDs in [factory, universe] order for subsequent edits.
pub fn project(
    context: &str,
    targets: impl IntoIterator<Item = ([TargetId; 2], DualVar, f64)>,
    supplies: impl IntoIterator<Item = ([ExternalInputId; 2], DualVar, f64)>,
) -> ProjectDocument {
    let mut factory = FactoryDocument {
        id: F,
        strict_source: true,
        ..Default::default()
    };
    factory.settings.planet = Some("nauvis".into());
    let mut universe = UniverseDocument {
        id: U,
        strict_source: true,
        ..Default::default()
    };
    let located = |flow| LocatedDualVar::new(Location::planet("nauvis"), flow);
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
        id: P,
        context_id: Some(context.into()),
        settings: ProjectSettings {
            all_accessible: true,
            ..Default::default()
        },
        factories: vec![factory],
        universes: vec![universe],
        ..Default::default()
    }
}

pub fn install(data: &serde_json::Value, project: ProjectDocument) -> Runtime {
    install_store(PrototypeStore::load(data).unwrap(), project)
}

pub fn install_store(store: PrototypeStore, project: ProjectDocument) -> Runtime {
    let context = project.context_id.clone().unwrap();
    let mut rt = Runtime::from_document(AppDocument::from_projects(vec![project])).unwrap();
    rt.install_context(context, store).unwrap();
    rt
}
