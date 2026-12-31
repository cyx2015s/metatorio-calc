//! Line-oriented desktop edits for the browser regressions. The first line
//! supplies project values. All subsequent lines carry the actual invoke args.
//! An optional rack count selects the external plating catalog for this session.
//! --prototypes reads the projects and a set of in-memory dumps together.
//! Only an explicit --files list from the test runner enables project file I/O.
#[path = "../tests/support/edit_session.rs"]
mod fixture;
#[path = "../tests/support/mod.rs"]
pub mod support;

use metatorio_core::{Location, ProcessKey, Resource};
use metatorio_runtime::{
    AppMessage, ApplicationAction, EditGuard, MechanicId, NewMechanic, ProcessFilter, ProjectId,
    ScopeAction, analysis::AnalysisScope, prototype::EditorTarget, validate::MechanicPicker,
};
use metatorio_shell::{
    Host,
    app::{self, AppState},
};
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
    PrepareWorkspaceExit {
        expected: app::DocumentCursor,
        dirty: Vec<ProjectId>,
    },
    #[serde(rename = "plugin:resources|close")]
    CloseResource {
        rid: u32,
    },
    OpenProjectFile {
        path: String,
    },
    EffectiveQualityLimit {
        expected: EditGuard,
        target: Option<AnalysisScope>,
    },
    MachineReview {
        project: ProjectId,
        target: AnalysisScope,
    },
    SolveScope {
        project: ProjectId,
        target: AnalysisScope,
    },
    NaturalSources {
        request: app::PreviewRequest,
    },
    GameCapabilities {},
    ListContexts {},
    CatalogIndex {
        context_id: String,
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
        search: String,
        offset: usize,
    },
    ProcessPreview {
        request: app::PreviewRequest,
        process: ProcessKey,
        location: Option<Location>,
    },
    Suggest {
        pin: app::CatalogPin,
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
    projects: Vec<metatorio_runtime::document::ProjectDocument>,
    prototypes: serde_json::Value,
    #[serde(default)]
    contexts: std::collections::BTreeMap<String, serde_json::Value>,
}

impl Scenario {
    fn open(
        self,
        extension: Option<std::path::PathBuf>,
    ) -> Result<std::sync::Arc<dyn Host>, Box<dyn std::error::Error>> {
        use metatorio_data::store::PrototypeStore;
        let mut runtime = fixture::workspace(self.projects)?;
        if let Some(dir) = extension {
            let games = metatorio_games::finish(
                ecs_app::App::new().add(metatorio_bundle::bundled_games),
                metatorio_games::Games::assemble,
            )?;
            runtime.install_games(metatorio_bundle::with_processes(
                games,
                [dir.join("manifest.json")],
            )?)?;
        }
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
        Ok(support::memory(AppState::from_runtime(runtime)?))
    }
}

#[tokio::main(flavor = "current_thread")]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut lines = io::stdin().lock().lines();
    let initial = lines.next().ok_or("missing projects")??;
    // Only the runner can choose a startup mode or authorize paths.
    let mut args = std::env::args().skip(1);
    let mut files = Vec::new();
    let host = match args.next().as_deref() {
        Some("--prototypes") => serde_json::from_str::<Scenario>(&initial)?.open(None)?,
        Some("--extension") => serde_json::from_str::<Scenario>(&initial)?.open(Some(
            args.next().ok_or("missing extension directory")?.into(),
        ))?,
        source => {
            let racks = match source {
                Some("--files") => {
                    files.extend(args);
                    None
                }
                count => count.map(str::parse).transpose()?,
            };
            fixture::session(serde_json::from_str(&initial)?, racks)?
        }
    };
    let state = host.state();
    // Model the window's resource lifetime, including recovery from a
    // rejected system close. Access to the live workspace is real.
    let mut resources = std::collections::HashMap::new();
    let mut serial = 0_u32;
    for line in lines {
        match serde_json::from_str::<Request>(&line?)? {
            Request::SyncDocument { base } => reply(app::sync_document(&host, base).await)?,
            Request::PrepareWorkspaceExit { expected, dirty } => {
                reply(state.prepare_workspace_exit(&expected, &dirty).map(|hold| {
                    serial += 1;
                    resources.insert(serial, hold);
                    serial
                }))?;
            }
            Request::CloseResource { rid } => {
                reply(
                    resources
                        .remove(&rid)
                        .map(drop)
                        .ok_or("unknown test resource"),
                )?;
            }
            Request::OpenProjectFile { path } => {
                if !files.contains(&path) {
                    return Err("unsupported browser fixture path".into());
                }
                reply(app::open_project_file(&host, path).await)?;
            }
            Request::EffectiveQualityLimit { expected, target } => {
                reply(app::effective_quality_limit(&host, expected, target).await)?
            }
            Request::MachineReview { project, target } => {
                reply(app::machine_review(state, project, target).await)?
            }
            Request::SolveScope { project, target } => {
                reply(app::solve_offlock(&host, state, project, target).await)?
            }
            Request::NaturalSources { request } => {
                reply(app::natural_sources(&host, request).await)?
            }
            Request::GameCapabilities {} => reply(state.games().map(|games| games.descriptors()))?,
            Request::ListContexts {} => reply(Ok::<_, String>(app::list_contexts(state)))?,
            Request::CatalogIndex { context_id } => {
                reply(app::catalog_index(&host, context_id).await)?
            }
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
                search,
                offset,
            } => reply(app::process_values(state, pin, axis, search, offset).await)?,
            Request::ProcessPreview {
                request,
                process,
                location,
            } => reply(app::process_preview(&host, request, process, location).await)?,
            Request::Suggest {
                pin,
                resource,
                provider,
                search,
                offset,
            } => reply(
                app::suggest_page(state, pin, resource, provider.as_deref(), search, offset).await,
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
                let save = matches!(&message,
                    AppMessage::Application(ApplicationAction::SaveProjectAs { path, .. })
                        if files.contains(path)
                );
                if !save
                    && !matches!(
                        message,
                        AppMessage::Project {
                            action: metatorio_runtime::ProjectAction::SetContext { .. }
                                | metatorio_runtime::ProjectAction::ReorderScope { .. },
                            ..
                        } | AppMessage::Settings { .. }
                            | AppMessage::DisableIncompatible { .. }
                            | AppMessage::Edit {
                                action: ScopeAction::SetName { .. }
                                    | ScopeAction::Context(_)
                                    | ScopeAction::SetDiscoverSites(_)
                                    | ScopeAction::SetMechanicLocation { .. }
                                    | ScopeAction::Target(_)
                                    | ScopeAction::TargetExpression(_)
                                    | ScopeAction::ExternalInput(_)
                                    | ScopeAction::LocalizeSettings { .. }
                                    | ScopeAction::InheritSettings { .. }
                                    | ScopeAction::AddMechanic { .. }
                                    | ScopeAction::MechanicList(_)
                                    | ScopeAction::ReplaceMechanic(_)
                                    | ScopeAction::Mechanic { .. },
                                ..
                            }
                            | AppMessage::History { .. }
                    )
                {
                    return Err("unsupported browser fixture edit".into());
                }
                reply(app::dispatch_desktop(&host, expected, message, run_id.as_deref()).await)?;
            }
        }
    }
    Ok(())
}
