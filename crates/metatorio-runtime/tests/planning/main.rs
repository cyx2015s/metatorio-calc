//! Orders exercising planner installation, writeback, budget receipts and quotations.
#![cfg(feature = "highs")]

#[path = "../../../../tests/support/factorio.rs"]
mod factorio;
#[path = "../../../../tests/support/planet_factory.rs"]
mod planet_factory;
#[path = "../support/planner.rs"]
mod planner;
#[path = "../support/route.rs"]
mod route;
use planner::PlanMode;

mod beacons;
mod enumerated;
mod implicit_budget;
mod moss;
mod partial_slots;
mod preserved;
mod transport;
use metatorio_core::mechanic::BeaconConfig;
use metatorio_core::{DualVar, IdWithQuality, ModuleConfig};
use metatorio_data::store::PrototypeStore;
use metatorio_factorio_engine::SolveStatus;
use metatorio_factorio_model::id::{ExternalInputId, FactoryId, ProjectId, TargetId};
use metatorio_factorio_model::{AutoBeaconPlan, PlanningPreferences};
use metatorio_factorio_project::document::{AppDocument, ProjectDocument, ProjectSettings};
use metatorio_runtime::solve::Runtime;
use metatorio_solver::LpSolver;

use metatorio_factorio_project::state::read::ReadScope;

fn read_order(rt: &Runtime) -> ReadScope<'_> {
    rt.state().read_scope(ProjectId(1), FactoryId(2)).unwrap()
}

/// A failed search must leave the document and its undo/redo history intact.
fn assert_infeasible_plan(rt: &mut Runtime, project: ProjectId, target: FactoryId) {
    let before = rt.state().checkpoint();
    let error =
        metatorio_factorio_model::Diagnostic::from(rt.auto_plan(project, target).unwrap_err());
    assert_eq!(
        error.reason,
        Some(metatorio_solver::FailureReason::Infeasible),
        "{target:?}: {error:?}"
    );
    assert_eq!(rt.state().checkpoint(), before);
}

fn nauvis_order(
    item_id: &str,
    target_quality: &str,
    quality_limit: &str,
    amount: f64,
    beacons: Vec<AutoBeaconPlan>,
) -> AppDocument {
    let target = DualVar::item(IdWithQuality::new(item_id, target_quality));
    let factory =
        planet_factory::nauvis(&format!("{item_id}-{target_quality}"), [(target, amount)]);
    AppDocument::from_projects(vec![ProjectDocument {
        scopes: vec![factory],
        id: ProjectId(1),
        name: "test".into(),
        context_id: Some("test".into()),
        settings: ProjectSettings {
            all_accessible: true,
            quality_limit: Some(quality_limit.into()),
            major_quality: quality_limit.into(),
            solver: LpSolver::Highs,
            ..Default::default()
        },
        planning: PlanningPreferences {
            alternative_count: Some(2),
            enumerate_modules: vec![
                IdWithQuality::new("productivity-module-3", quality_limit),
                IdWithQuality::new("quality-module-3", quality_limit),
                IdWithQuality::new("speed-module-3", quality_limit),
                IdWithQuality::new("efficiency-module-3", quality_limit),
            ],
            enumerate_beacons: beacons,
            ..Default::default()
        },
        ..Default::default()
    }])
}

fn installed(store: &PrototypeStore, doc: &AppDocument) -> Runtime {
    let mut rt = Runtime::from_document(doc.clone()).unwrap();
    rt.install_context("test".into(), store.clone()).unwrap();
    rt
}

mod ports;
