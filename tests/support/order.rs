//! One order expressed relative to the factory and at an explicit site.
use metatorio_core::PlanColumn;
use metatorio_core::Resource;
#[path = "pair.rs"]
mod pair;
pub use pair::paired as tables;

use metatorio_core::{DualVar, LocalActivity, Location};
use metatorio_data::store::PrototypeStore;
use metatorio_factorio_engine::SolveDiagnostics;
use metatorio_factorio_model::{
    ExternalInput, ExternalInputId, FactoryId, FlowTarget, MechanicId, ProductionEntry, ProjectId,
    TargetId,
};
use metatorio_factorio_project::{AppDocument, FactoryDocument, ProjectDocument, ProjectSettings};
use metatorio_runtime::Runtime;

pub const P: ProjectId = ProjectId(1);
pub const F: FactoryId = FactoryId(2);
pub const U: FactoryId = FactoryId(3);
const HOME: &str = "nauvis";

/// Keep each caller's row IDs in [ambient, explicit] order for subsequent edits.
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
    let mut scopes = vec![
        FactoryDocument {
            id: F,
            strict_source: true,
            ..Default::default()
        },
        FactoryDocument {
            id: U,
            strict_source: true,
            discover_sites: true,
            ..Default::default()
        },
    ];
    scopes[0].settings.planet = location.planet_name().map(str::to_owned);
    let forms = |flow: DualVar| [flow.clone().into(), Resource::new(location.clone(), flow)];
    for (ids, flow, amount) in targets {
        for ((table, id), flow) in scopes.iter_mut().zip(ids).zip(forms(flow)) {
            table.targets.push(FlowTarget {
                id,
                flow: flow.into(),
                amount,
            });
        }
    }
    for (ids, flow, penalty) in supplies {
        for ((table, id), flow) in scopes.iter_mut().zip(ids).zip(forms(flow)) {
            table.external_inputs.push(ExternalInput {
                id,
                flow: flow.into(),
                penalty,
            });
        }
    }
    ProjectDocument {
        scopes,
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
    let (f, u) = tables(project);
    let location = f
        .settings
        .environment()
        .default_location()
        .unwrap_or_else(Location::space);
    f.mechanics.push(ProductionEntry {
        id: local,
        enabled,
        mechanic: mechanic.clone().into(),
    });
    u.mechanics.push(ProductionEntry {
        id: site,
        enabled,
        mechanic: PlanColumn::placed(mechanic, Some(location)),
    });
}

/// On Nauvis the authored keys differ but both ledgers settle the same resource.
#[allow(dead_code)]
pub fn purchased(scope: FactoryId, report: &SolveDiagnostics, flow: &DualVar) -> f64 {
    let key = Resource::new(Location::planet(HOME), flow.clone());
    let paid = report
        .supplies
        .iter()
        .find(|p| p.resource == key)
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
