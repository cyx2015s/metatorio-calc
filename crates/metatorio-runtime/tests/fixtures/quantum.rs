use metatorio_core::{DualVar, IdWithQuality, Location, Resource};
use metatorio_data::store::PrototypeStore;
use metatorio_factorio_engine::{SolveResult, SolveStatus};
use metatorio_factorio_model::{FactoryId, ProjectId};
use metatorio_factorio_project::{FactoryDocument, ProjectDocument, ProjectSettings};
pub(crate) fn mount(
    store: &PrototypeStore,
    project: &ProjectDocument,
    universe: &FactoryDocument,
) -> metatorio_runtime::Runtime {
    let mut runtime =
        metatorio_runtime::Runtime::from_document(metatorio_factorio_project::AppDocument {
            projects: vec![ProjectDocument {
                scopes: vec![universe.clone().into()],
                context_id: Some("test".into()),
                ..project.clone()
            }],
            ..Default::default()
        })
        .unwrap();
    runtime
        .install_context("test".into(), store.clone())
        .unwrap();
    runtime
}
fn item(name: &str) -> IdWithQuality {
    IdWithQuality::new(name, "normal")
}

fn plan_vanilla_universe(universe: FactoryDocument) -> SolveResult {
    let project = ProjectDocument {
        id: ProjectId(1),
        settings: ProjectSettings {
            all_accessible: true,
            solver: metatorio_solver::LpSolver::Highs,
            ..ProjectSettings::default()
        },
        ..ProjectDocument::default()
    };
    mount(&super::factorio::VANILLA, &project, &universe)
        .auto_plan(project.id, universe.id)
        .expect("universe auto plan")
        .into_result()
}

#[test]
#[ignore = "full vanilla universe auto-plan (33k candidates); run with --release --ignored"]
fn vanilla_auto_plan_finds_quantum_processor_without_target_location() {
    use metatorio_factorio_model::{TargetExpression, TargetTerm};

    let quantum = item("quantum-processor");
    let result = plan_vanilla_universe(FactoryDocument {
        discover_sites: true,
        id: FactoryId(2),
        name: "vanilla quantum".to_string(),
        target_expressions: vec![TargetExpression {
            id: metatorio_factorio_model::id::TargetExpressionId(3),
            constant: 1.0,
            terms: vec![
                TargetTerm {
                    id: metatorio_factorio_model::id::TargetTermId(4),
                    flow: Resource::new(Location::planet("aquilo"), DualVar::item(quantum.clone())),
                    coefficient: 1.0,
                },
                TargetTerm {
                    id: metatorio_factorio_model::id::TargetTermId(5),
                    flow: Resource::new(Location::planet("nauvis"), DualVar::item(quantum.clone())),
                    coefficient: 1.0,
                },
            ],
        }],
        ..FactoryDocument::default()
    });
    let SolveStatus::Solved { flows, .. } = result.status else {
        panic!("quantum processor should be planned: {result:?}");
    };
    assert!(
        flows.iter().any(|flow| {
            flow.resource.location == Some(Location::planet("aquilo"))
                && flow.resource.flow == DualVar::item(quantum.clone())
                && flow.amount > 0.9
        }),
        "{flows:?}"
    );
}
