//! Line-oriented desktop edits for the browser regressions. The first line
//! supplies project values. All subsequent lines carry the actual invoke args.
//! No Tauri, persistent workspace, application commands or file operations.
#[path = "../tests/support/mod.rs"]
pub mod support;

use metatorio_runtime::{
    AppDocument, AppMessage, EditGuard, FactoryId, ProjectId, Runtime, ScopeAction,
    analysis::AnalysisScope, document::ProjectDocument,
};
use metatorio_shell::{
    Host,
    app::{self, AppState},
};
use serde::Deserialize;
use std::{
    io::{self, BufRead, Write},
    path::Path,
};

#[derive(Deserialize)]
#[serde(tag = "command", content = "args", rename_all = "snake_case")]
enum Request {
    SyncDocument {
        base: Option<u64>,
    },
    EffectiveQualityLimit {
        expected: EditGuard,
        target: Option<AnalysisScope>,
    },
    MachineReview {
        project: ProjectId,
        target: AnalysisScope,
    },
    UniverseSources {
        request: app::PreviewRequest,
    },
    ImplicitSources {
        project: ProjectId,
        factory: FactoryId,
    },
    Dispatch {
        expected: Option<app::DispatchGuard>,
        message: AppMessage,
    },
}

#[tokio::main(flavor = "current_thread")]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut lines = io::stdin().lock().lines();
    let mut projects: Vec<ProjectDocument> =
        serde_json::from_str(&lines.next().ok_or("missing projects")??)?;
    for project in &mut projects {
        project.context_id = Some("test".into());
    }
    let mut runtime = Runtime::from_document(AppDocument::from_projects(projects))?;
    let dump = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../assets/data-raw-dump.json");
    runtime.install_context("test".into(), app::load_store_from_dump(&dump)?)?;
    runtime.set_active_context(Some("test".into()));
    let host = support::memory(AppState::from_runtime(runtime)?);
    let mut out = io::stdout().lock();
    for line in lines {
        match serde_json::from_str::<Request>(&line?)? {
            Request::SyncDocument { base } => {
                serde_json::to_writer(&mut out, &app::sync_document(&host, base).await)?
            }
            Request::EffectiveQualityLimit { expected, target } => serde_json::to_writer(
                &mut out,
                &app::effective_quality_limit(&host, expected, target).await,
            )?,
            Request::MachineReview { project, target } => serde_json::to_writer(
                &mut out,
                &app::machine_review(host.state(), project, target).await,
            )?,
            Request::UniverseSources { request } => {
                serde_json::to_writer(&mut out, &app::universe_sources(&host, request).await)?
            }
            Request::ImplicitSources { project, factory } => serde_json::to_writer(
                &mut out,
                &app::implicit_sources(&host, project, factory).await,
            )?,
            Request::Dispatch { expected, message } => {
                if !matches!(
                    message,
                    AppMessage::Factory { .. }
                        | AppMessage::Universe { .. }
                        | AppMessage::Settings { .. }
                        | AppMessage::DisableIncompatible { .. }
                        | AppMessage::Edit {
                            action: ScopeAction::SetName { .. }
                                | ScopeAction::LocalizeSettings { .. }
                                | ScopeAction::InheritSettings { .. },
                            ..
                        }
                        | AppMessage::History(_)
                ) {
                    return Err("unsupported browser fixture edit".into());
                }
                serde_json::to_writer(
                    &mut out,
                    &app::dispatch_desktop(&host, expected, message).await,
                )?;
            }
        }
        writeln!(out)?;
        out.flush()?;
    }
    Ok(())
}
