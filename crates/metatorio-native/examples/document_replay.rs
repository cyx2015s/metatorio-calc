//! Emit runtime publications for the Svelte benchmark and guarded edit tests.
#[path = "document_replay/planning.rs"]
mod planning;

use metatorio_native::scenario::{cycle, document};
use metatorio_runtime::{
    AppDocument, DocumentUpdate, FactoryId, ProjectId, Runtime, analysis::AnalysisScope,
};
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
        metatorio_shell::app::load_store_from_dump(&dump).unwrap(),
    )?;
    Ok(runtime)
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let rows = match std::env::args().nth(1).as_deref() {
        Some("planning-actions") => return planning::emit(),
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
            "history":start.history,"session":start.session,"offline_generations":start.offline_generations,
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
                matches!(&sync.update, DocumentUpdate::Row {project:ProjectId(1),scope:AnalysisScope::Factory(FactoryId(2)),entry,..} if entry.location.is_none()),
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
