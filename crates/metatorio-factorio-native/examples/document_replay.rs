//! Emit runtime publications for the Svelte synchronization benchmark.

use metatorio_factorio_model::{FactoryId, ProjectId};
use metatorio_factorio_native::scenario::{cycle, document};
use metatorio_factorio_project::{AppDocument, DocumentUpdate};
use metatorio_runtime::Runtime;
use serde_json::json;

fn prepare(mut document: AppDocument) -> Result<Runtime, Box<dyn std::error::Error>> {
    for project in &mut document.projects {
        project.context_id = Some("test".into());
    }
    let mut runtime = Runtime::from_document(document)?;
    let dump =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../assets/data-raw-dump.json");
    runtime.install_context(
        "test".into(),
        metatorio_factorio_host::app::load_store_from_dump(&dump).unwrap(),
    )?;
    Ok(runtime)
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let rows = match std::env::args().nth(1).as_deref() {
        Some(rows) => rows.parse::<usize>().expect("row count"),
        None => 10_000,
    };
    let mut runtime = prepare(document(rows))?;
    // Initial editor document and host versions must come from one real IPC response.
    let mut data = {
        let start = runtime.sync_document(None);
        let DocumentUpdate::Full { document } = start.update else {
            panic!("the first request must return a full document");
        };
        json!({"document":document,"revision":start.revision,
            "timeline":start.timeline,"session":start.session,"offline_generations":start.offline_generations,
            "solve_generations":start.solve_generations,
            "context_generations":start.context_generations})
    };
    let mut tasks = Vec::new();
    let mut edits = Vec::new();
    for round in 0..24 {
        for (task, command) in cycle(rows, round) {
            let base = runtime.state().revision();
            assert!(runtime.dispatch(command).unwrap().changed, "{task}");
            let sync = runtime.sync_document(Some(base));
            assert!(
                matches!(&sync.update, DocumentUpdate::Row {project:ProjectId(1),scope:FactoryId(2),entry,..} if entry.location.is_none()),
                "{task}"
            );
            tasks.push(task);
            edits.push(sync);
        }
    }
    data["tasks"] = json!(tasks);
    data["edits"] = json!(edits);
    serde_json::to_writer(std::io::stdout().lock(), &data).unwrap();
    Ok(())
}
