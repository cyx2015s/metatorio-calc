//! The browser bridge and direct desktop tests share one in-memory installation.
#[path = "../../../../example/extensions/plating/provider.rs"]
pub mod plating;

use metatorio_factorio_host::{
    FactorioHost,
    app::{self, FactorioEditor},
};
use metatorio_runtime::{AppDocument, Runtime, document::ProjectDocument};
use std::{path::Path, sync::Arc};

pub fn workspace(
    mut projects: Vec<ProjectDocument>,
) -> Result<Runtime, Box<dyn std::error::Error>> {
    for project in &mut projects {
        project.context_id = Some("test".into());
    }
    Ok(Runtime::from_document(AppDocument::from_projects(
        projects,
    ))?)
}

pub fn session(
    projects: Vec<ProjectDocument>,
    plating_racks: Option<u16>,
) -> Result<Arc<dyn FactorioHost>, Box<dyn std::error::Error>> {
    let mut runtime = workspace(projects)?;
    let mut app = ecs_app::App::new()
        .add(metatorio_runtime::factorio::install)
        .add(metatorio_foundry::install)
        .add(metatorio_factorio_recommend::install)
        .add(metatorio_factorio_browser::install);
    if let Some(racks) = plating_racks {
        app.provide::<metatorio_games::Provider>(plating::provider(1..=7, 0..racks));
    }
    runtime.install_games(metatorio_games::finish(
        app,
        metatorio_games::Games::assemble,
    )?)?;
    let dump = Path::new(env!("CARGO_MANIFEST_DIR")).join(if plating_racks.is_some() {
        "../../example/extensions/plating/dump.json"
    } else {
        "../../assets/data-raw-dump.json"
    });
    let (_, store) = app::load_context_dump_with(&dump, None, runtime.catalog_passes())?;
    runtime.install_context("test".into(), store)?;
    runtime.set_active_context(Some("test".into()));
    Ok(super::support::memory(FactorioEditor::from_runtime(
        runtime,
    )?))
}
