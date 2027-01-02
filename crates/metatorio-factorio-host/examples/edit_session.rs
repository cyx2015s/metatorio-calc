//! Line-oriented desktop edits for the browser regressions. The first line
//! supplies project values. All subsequent lines carry the actual invoke args.
//! An optional rack count selects the external plating catalog for this session.
//! --prototypes reads the projects and a set of in-memory dumps together.
//! Only an explicit --files list from the test runner enables project file I/O.
#[path = "../../metatorio-workspace/tests/support/desktop.rs"]
mod desktop;
#[path = "../tests/support/edit_session.rs"]
mod fixture;

use metatorio_core::{Location, ProcessKey, Resource};
use metatorio_factorio_catalog::preset::NewMechanic;
use metatorio_factorio_catalog::{processes::ProcessFilter, prototype::EditorTarget};
use metatorio_factorio_host::app::{self, FactorioEditor};
use metatorio_factorio_model::{FactoryId, MechanicId, ProjectId};
use metatorio_factorio_project::{AppMessage, validate::MechanicPicker};
use metatorio_runtime::EditGuard;
use serde::Deserialize;
use std::io::{self, BufRead, Write};

#[derive(Deserialize)]
#[serde(
    tag = "command",
    content = "args",
    rename_all = "snake_case",
    rename_all_fields = "camelCase"
)]
enum Request {
    SyncDocument {
        base: Option<u64>,
    },
    OpenProjectFile {
        file: usize,
    },
    EffectiveQualityLimit {
        expected: EditGuard,
        target: Option<FactoryId>,
    },
    MachineReview {
        project: ProjectId,
        target: FactoryId,
    },
    SolveScope {
        project: ProjectId,
        target: FactoryId,
    },
    NaturalSources {
        request: app::PreviewRequest,
    },
    ListContexts {},
    CatalogIndex {
        context_id: String,
        project: Option<app::CatalogProject>,
    },
    PluginInventory {},
    AddPlugin {},
    ChangePlugin {
        change: metatorio_bundle::plugins::Change,
    },
    QueryProcessEditor {
        pin: app::CatalogPin,
        provider: String,
        request: serde_json::Value,
    },
    ProcessInventory {
        pin: app::CatalogPin,
    },
    ProcessPage {
        pin: app::CatalogPin,
        query: app::ProcessQuery,
    },
    ProcessCoverage {
        pin: app::CatalogPin,
        rules: Vec<ProcessFilter>,
    },
    ProcessLookup {
        pin: app::CatalogPin,
        keys: Vec<ProcessKey>,
    },
    ProcessValues {
        pin: app::CatalogPin,
        axis: usize,
        source: Option<usize>,
        search: String,
        offset: usize,
    },
    Suggest {
        pin: app::CatalogPin,
        request: app::PreviewRequest,
        resource: Resource,
        provider: Option<String>,
        search: String,
        offset: usize,
    },
    MechanicPreviewBatch {
        request: app::PreviewRequest,
        rows: Vec<(usize, MechanicId)>,
    },
    PreviewTemplate {
        request: app::PreviewRequest,
        template: NewMechanic,
        location: Option<Location>,
    },
    PreviewLocalEdit {
        message: AppMessage,
        expected: EditGuard,
    },
    MechanicOptions {
        request: app::PreviewRequest,
        mechanic: app::PickerTarget,
        field: MechanicPicker,
    },
    EditorFacts {
        context_id: String,
        kind: EditorTarget,
        name: String,
    },
    PrototypeDetail {
        context_id: String,
        kind: String,
        name: String,
        provider: Option<String>,
    },
    Dispatch {
        expected: Option<app::DispatchGuard>,
        message: AppMessage,
        run_id: Option<String>,
    },
}

fn reply(value: impl serde::Serialize) -> Result<(), Box<dyn std::error::Error>> {
    let mut out = io::stdout().lock();
    serde_json::to_writer(&mut out, &value)?;
    writeln!(out)?;
    out.flush()?;
    Ok(())
}

/// The project starts on "test". Additional stores are reachable only
/// through ordinary context edits. Unbinding leaves no implicit fallback.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Scenario {
    projects: Vec<metatorio_factorio_project::document::ProjectDocument>,
    prototypes: serde_json::Value,
    #[serde(default)]
    contexts: std::collections::BTreeMap<String, serde_json::Value>,
}

impl Scenario {
    fn open(
        self,
        extension: Option<std::path::PathBuf>,
    ) -> Result<std::sync::Arc<FactorioEditor>, Box<dyn std::error::Error>> {
        use metatorio_data::store::PrototypeStore;
        let mut runtime = fixture::workspace(self.projects)?;
        let mut games = metatorio_bundle::configured_games()?;
        if let Some(dir) = extension {
            games = metatorio_bundle::with_processes(games, [dir.join("manifest.json")])?;
        }
        runtime.install_games(games)?;
        let load = |runtime: &metatorio_runtime::Runtime, data: &serde_json::Value| {
            PrototypeStore::load_with(data, |builder| runtime.catalog_passes().attach(builder))
        };
        if !self.prototypes.is_null() {
            runtime.install_context("test".into(), load(&runtime, &self.prototypes)?)?;
        }
        for (id, dump) in self.contexts {
            if id == "test" {
                return Err("duplicate test context".into());
            }
            runtime.install_context(id, load(&runtime, &dump)?)?;
        }
        Ok(std::sync::Arc::new(FactorioEditor::from_runtime(runtime)?))
    }
}

#[tokio::main(flavor = "current_thread")]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut lines = io::stdin().lock().lines();
    let initial = lines.next().ok_or("missing projects")??;
    // Only the runner can choose a startup mode or authorize paths.
    let mut args = std::env::args().skip(1).peekable();
    let host = match args.peek().map(String::as_str) {
        Some("--prototypes" | "--extension") => {
            let extension = if args.next().as_deref() == Some("--extension") {
                Some(args.next().ok_or("missing extension directory")?.into())
            } else {
                None
            };
            serde_json::from_str::<Scenario>(&initial)?.open(extension)?
        }
        other => {
            let racks = match other {
                Some("--files") | None => None,
                Some(_) => args.next().map(|s| s.parse()).transpose()?,
            };
            fixture::session(serde_json::from_str(&initial)?, racks)?
        }
    };
    let files = match args.next().as_deref() {
        Some("--files") => args.collect::<Vec<_>>(),
        Some(other) => return Err(format!("unknown fixture argument {other}").into()),
        None => Vec::new(),
    };
    let state = &host;
    // Only the runner supplies a file picker result. Never touch desktop preferences.
    let sandbox = tempfile::tempdir()?;
    let mut plugins = metatorio_bundle::plugins::Manager::open(sandbox.path());
    let mut desktop = desktop::Desktop::with_paths(files.clone());
    for line in lines {
        let line = line?;
        let request = match serde_json::from_str::<Request>(&line) {
            Ok(request) => request,
            Err(_) => {
                let value: serde_json::Value = serde_json::from_str(&line)?;
                let command = value["command"].as_str().ok_or("missing command")?;
                reply(
                    desktop
                        .invoke(state.documents(), command, &value["args"])
                        .await,
                )?;
                continue;
            }
        };
        match request {
            Request::SyncDocument { base } => reply(app::sync_document(&host, base).await)?,
            Request::OpenProjectFile { file } => {
                let path = files.get(file).ok_or("unsupported browser fixture file")?;
                reply(app::open_project_file(&host, path.clone()).await)?;
            }
            Request::EffectiveQualityLimit { expected, target } => {
                reply(app::effective_quality_limit(&host, expected, target).await)?
            }
            Request::MachineReview { project, target } => {
                reply(app::machine_review(state, project, target).await)?
            }
            Request::SolveScope { project, target } => {
                reply(app::solve_offlock(&host, project, target).await)?
            }
            Request::NaturalSources { request } => {
                reply(app::natural_sources(&host, request).await)?
            }
            Request::ListContexts {} => reply(Ok::<_, String>(app::list_contexts(state)))?,
            Request::CatalogIndex {
                context_id,
                project,
            } => reply(app::catalog_index(&host, context_id, project).await)?,
            Request::PluginInventory {} => reply(Ok::<_, String>(plugins.inventory()))?,
            Request::AddPlugin {} => reply(
                std::env::var_os("METATORIO_TEST_PLUGIN_MANIFEST")
                    .map(|path| plugins.add(path.into()))
                    .transpose(),
            )?,
            Request::ChangePlugin { change } => reply(plugins.change(change))?,
            Request::QueryProcessEditor {
                pin,
                provider,
                request,
            } => reply(app::query_process_editor(state, pin, provider, request).await)?,
            Request::ProcessInventory { pin } => reply(app::process_inventory(state, pin).await)?,
            Request::ProcessPage { pin, query } => {
                reply(app::process_page(state, pin, query).await)?
            }
            Request::ProcessCoverage { pin, rules } => {
                reply(app::process_coverage(state, pin, rules).await)?
            }
            Request::ProcessLookup { pin, keys } => {
                reply(app::process_lookup(state, pin, keys).await)?
            }
            Request::ProcessValues {
                pin,
                axis,
                source,
                search,
                offset,
            } => reply(app::process_values(state, pin, axis, source, search, offset).await)?,
            Request::Suggest {
                pin,
                request,
                resource,
                provider,
                search,
                offset,
            } => reply(
                app::suggest_page(
                    state,
                    pin,
                    Some(request),
                    resource,
                    provider.as_deref(),
                    search,
                    offset,
                )
                .await,
            )?,
            Request::MechanicPreviewBatch { request, rows } => {
                reply(app::mechanic_preview_batch(&host, request, rows).await)?
            }
            Request::PreviewTemplate {
                request,
                template,
                location,
            } => reply(app::preview_template(&host, request, template, location).await)?,
            Request::PreviewLocalEdit { message, expected } => {
                reply(app::preview_local_edit(&host, message, expected).await)?
            }
            Request::MechanicOptions {
                request,
                mechanic,
                field,
            } => reply(app::mechanic_options(&host, request, mechanic, field).await)?,
            Request::EditorFacts {
                context_id,
                kind,
                name,
            } => reply(app::editor_facts(state, context_id, kind, name).await)?,
            Request::PrototypeDetail {
                context_id,
                kind,
                name,
                provider,
            } => reply(app::prototype_detail(
                state,
                context_id,
                kind,
                name,
                provider.as_deref(),
            ))?,
            Request::Dispatch {
                expected,
                message,
                run_id,
            } => {
                // Carry actual publications alongside the line reply. A solve
                // triggered by an edit is not repeated by the test harness.
                let (tx, rx) = std::sync::mpsc::channel();
                let results = tx.clone();
                let _solution = host.events.solution.listen(move |payload| {
                    let _ = results.send(serde_json::json!(["solve-result", payload]));
                });
                let _error = host.events.solve_error.listen(move |payload| {
                    let _ = tx.send(serde_json::json!(["solve-error", payload]));
                });
                let result =
                    app::dispatch_desktop(&host, expected, message, run_id.as_deref()).await;
                let mut frame = serde_json::to_value(result)?;
                frame["events"] = rx.try_iter().collect();
                reply(frame)?;
            }
        }
    }
    Ok(())
}
