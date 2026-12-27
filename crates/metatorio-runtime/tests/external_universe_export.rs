//! Opt-in fixture bridge: load a saved project inside test code, expand/solve it
//! with real prototypes, then let the browser test render that exact topology.
use metatorio_data::store::PrototypeStore;
use metatorio_runtime::{AppMessage, LpSolver, ProjectAction, Runtime};
use serde_json::json;

#[test]
#[ignore = "requires METATORIO_PROJECT_FIXTURE and METATORIO_NETWORK_FIXTURE_OUT"]
fn prepare_saved_universe_network_fixture() {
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
fn prepare_saved_universe_as_saved() {
    prepare(false);
}

fn prepare(override_for_soplex: bool) {
    let input = std::env::var("METATORIO_PROJECT_FIXTURE").expect("saved project path");
    let output =
        std::env::var("METATORIO_NETWORK_FIXTURE_OUT").expect("browser fixture output path");
    let dump = std::env::var("METATORIO_CONTEXT_DUMP").unwrap_or_else(|_| {
        format!(
            "{}/../../assets/data-raw-dump.json",
            env!("CARGO_MANIFEST_DIR")
        )
    });
    let mut runtime = Runtime::new();
    runtime.load_document_file(input).unwrap();
    let store =
        PrototypeStore::load(&serde_json::from_slice(&std::fs::read(dump).unwrap()).unwrap())
            .unwrap();
    let contexts: Vec<_> = runtime
        .state
        .project_rows()
        .map(|p| p.context_id().unwrap_or("fixture").to_owned())
        .collect();
    for context in &contexts {
        runtime.install_context(context.clone(), store.clone());
    }
    runtime.set_active_context(contexts.first().cloned());
    if override_for_soplex {
        for project in runtime.state.read_snapshot().project_rows() {
            let mut costs = *project
                .setting::<metatorio_runtime::settings::fields::OrbitalTransportCosts>()
                .unwrap();
            costs.orbital_drop_spoil_penalty = 216000.0;
            for action in [
                ProjectAction::SetSolver {
                    solver: LpSolver::Soplex,
                },
                ProjectAction::SetOrbitalTransportCosts { costs },
            ] {
                runtime
                    .dispatch(AppMessage::Project {
                        project: project.id(),
                        action,
                    })
                    .unwrap();
            }
        }
    }
    let mut universes = Vec::new();
    let frame = runtime.state.read_snapshot();
    for project in frame.project_rows() {
        for (id, universe) in project.universes() {
            let snapshot = runtime.universe_snapshot_inputs(project.id(), id).unwrap();
            let accessibility = snapshot.resolve_accessibility();
            let preview = metatorio_runtime::universe::preview_universe(
                &snapshot.store,
                &snapshot.project_doc,
                &snapshot.universe_doc,
                &accessibility,
            );
            let errors: Vec<_> = preview
                .mechanics
                .iter()
                .filter_map(|m| m.error.as_ref())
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
            let solved = runtime.solve_universe(project.id(), id).unwrap();
            if !override_for_soplex {
                assert!(
                    matches!(
                        solved.status,
                        metatorio_runtime::UniverseSolveStatus::Solved { .. }
                    ),
                    "saved production network failed to solve: {:?}",
                    solved.status
                );
            }
            let status = if matches!(
                solved.status,
                metatorio_runtime::UniverseSolveStatus::Solved { .. }
            ) {
                "solved"
            } else {
                "not-solved"
            };
            println!(
                "fixture project={} universe={} context={:?} mechanics={} expanded_flows={} status={}",
                project.id().0,
                id.0,
                project.context_id(),
                universe.len(),
                preview
                    .mechanics
                    .iter()
                    .map(|m| m.flows.len())
                    .sum::<usize>(),
                status
            );
            universes.push(
                json!({"project":project.id(),"universe":id,"preview":preview,"solved":solved}),
            );
        }
    }
    assert!(
        !universes.is_empty(),
        "fixture contains no universe workspaces"
    );
    std::fs::write(
        output,
        serde_json::to_vec(&json!({"document":frame.export_document(),"universes":universes}))
            .unwrap(),
    )
    .unwrap();
}
