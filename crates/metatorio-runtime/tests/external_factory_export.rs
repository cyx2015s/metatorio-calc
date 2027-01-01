//! Opt-in fixture bridge: load a saved project inside test code, expand/solve it
//! with real prototypes, then let the browser test render that exact topology.
use metatorio_data::dump;
use metatorio_factorio_project::{AppMessage, SettingAction, settings::fields};
use metatorio_runtime::Runtime;
use metatorio_solver::LpSolver;
use serde_json::json;

#[path = "../../../tests/support/factorio.rs"]
mod factorio;

#[test]
#[ignore = "requires METATORIO_PROJECT_FIXTURE and METATORIO_NETWORK_FIXTURE_OUT"]
fn prepare_saved_factory_network_fixture() {
    assert!(
        cfg!(feature = "soplex"),
        "fixture solve requires the soplex feature"
    );
    prepare(true);
}

/// Replay the original file with its own solver and transport costs. A
/// preview alone would not exercise publishing the actual solution.
#[test]
#[ignore = "requires a solvable project, its installed dump and a browser output path"]
fn prepare_saved_factory_as_saved() {
    prepare(false);
}

fn prepare(override_for_soplex: bool) {
    let input = std::env::var("METATORIO_PROJECT_FIXTURE").expect("saved project path");
    let output =
        std::env::var("METATORIO_NETWORK_FIXTURE_OUT").expect("browser fixture output path");
    let mut runtime = Runtime::new();
    runtime.load_document_file(input).unwrap();
    let store = match std::env::var_os("METATORIO_CONTEXT_DUMP") {
        Some(path) => dump::parse(&std::fs::read(path).unwrap()).unwrap().store,
        None => factorio::VANILLA.clone(),
    };
    let contexts: Vec<_> = runtime
        .state()
        .project_rows()
        .map(|p| p.context_id().unwrap_or("fixture").to_owned())
        .collect();
    for context in &contexts {
        runtime
            .install_context(context.clone(), store.clone())
            .unwrap();
    }
    runtime.set_active_context(contexts.first().cloned());
    if override_for_soplex {
        for project in runtime.state().read_snapshot().project_rows() {
            let mut costs = *project
                .setting::<metatorio_factorio_project::settings::fields::OrbitalTransportCosts>()
                .unwrap();
            costs.orbital_drop_spoil_penalty = 216000.0;
            for action in [
                SettingAction::replace::<fields::Solver>(LpSolver::Soplex),
                SettingAction::replace::<fields::OrbitalTransportCosts>(costs),
            ] {
                runtime
                    .dispatch(AppMessage::Settings {
                        project: project.id(),
                        target: None,
                        action,
                    })
                    .unwrap();
            }
        }
    }
    let mut factories = Vec::new();
    let frame = runtime.state().read_snapshot();
    for project in frame.project_rows() {
        for (id, factory) in project.factories() {
            let snapshot = runtime.factory_snapshot(project.id(), id).unwrap();
            let preview = snapshot.preview();
            let errors: Vec<_> = preview
                .mechanics
                .iter()
                .filter_map(|m| m.expansion.error.as_ref())
                .collect();
            assert!(
                errors.is_empty(),
                "fixture expansion errors: {}",
                errors
                    .iter()
                    .take(3)
                    .map(|s| s.as_str())
                    .collect::<Vec<_>>()
                    .join("; ")
            );
            let solved = runtime.solve(project.id(), id).unwrap();
            if !override_for_soplex {
                assert!(
                    matches!(
                        solved.status,
                        metatorio_factorio_engine::SolveStatus::Solved { .. }
                    ),
                    "saved production network failed to solve: {:?}",
                    solved.status
                );
            }
            let status = if matches!(
                solved.status,
                metatorio_factorio_engine::SolveStatus::Solved { .. }
            ) {
                "solved"
            } else {
                "not-solved"
            };
            println!(
                "fixture project={} factory={} context={:?} mechanics={} expanded_flows={} status={}",
                project.id().0,
                id.0,
                project.context_id(),
                factory.len(),
                preview
                    .mechanics
                    .iter()
                    .map(|m| m.expansion.flows.as_ref().map_or(0, Vec::len))
                    .sum::<usize>(),
                status
            );
            factories.push(
                json!({"project":project.id(),"factory":id,"preview":preview,"solved":solved}),
            );
        }
    }
    assert!(
        !factories.is_empty(),
        "fixture contains no factory workspaces"
    );
    std::fs::write(
        output,
        serde_json::to_vec(&json!({"document":frame.editor_document(),"factories":factories}))
            .unwrap(),
    )
    .unwrap();
}
