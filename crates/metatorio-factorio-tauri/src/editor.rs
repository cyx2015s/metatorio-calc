use crate::HostState;
use metatorio_factorio_host::app;
use metatorio_factorio_model::id::{MechanicId, ProjectId};
use metatorio_factorio_project::{message::AppMessage, state::DispatchResult};

#[tauri::command]
#[specta::specta]
pub(crate) async fn natural_sources(
    host: HostState<'_>,
    request: app::PreviewRequest,
) -> Result<Vec<metatorio_core::resource::Resource>, String> {
    app::natural_sources(&host, request).await
}

#[tauri::command]
#[specta::specta]
pub(crate) async fn mechanic_preview_batch(
    host: HostState<'_>,
    request: app::PreviewRequest,
    rows: Vec<(usize, MechanicId)>,
) -> Result<Vec<Option<app::MechanicPreview>>, String> {
    app::mechanic_preview_batch(&host, request, rows).await
}

#[tauri::command]
#[specta::specta]
pub(crate) async fn preview_template(
    host: HostState<'_>,
    request: app::PreviewRequest,
    template: metatorio_factorio_catalog::preset::NewMechanic,
    location: Option<metatorio_core::Location>,
) -> Result<app::ProductionPreview, String> {
    app::preview_template(&host, request, template, location).await
}

#[tauri::command]
#[specta::specta]
pub(crate) async fn process_preview(
    host: HostState<'_>,
    request: app::PreviewRequest,
    process: metatorio_core::process::ProcessPick,
    location: Option<metatorio_core::Location>,
) -> Result<app::ProcessPreview, String> {
    app::process_preview(&host, request, process, location).await
}

#[tauri::command]
#[specta::specta]
pub(crate) async fn preview_local_edit(
    host: HostState<'_>,
    message: metatorio_factorio_project::AppMessage,
    expected: metatorio_runtime::EditGuard,
) -> Result<
    metatorio_factorio_project::state::read::LocalEditPreview,
    metatorio_factorio_model::Diagnostic,
> {
    app::preview_local_edit(&host, message, expected).await
}

#[tauri::command]
#[specta::specta]
pub(crate) async fn mechanic_options(
    host: HostState<'_>,
    request: app::PreviewRequest,
    mechanic: app::PickerTarget,
    field: metatorio_factorio_project::validate::MechanicPicker,
) -> Result<Option<metatorio_factorio_project::validate::MechanicOptions>, String> {
    app::mechanic_options(&host, request, mechanic, field).await
}

#[tauri::command]
#[specta::specta]
pub(crate) async fn dispatch(
    host: HostState<'_>,
    message: AppMessage,
    expected: Option<app::DispatchGuard>,
    run_id: Option<String>,
) -> Result<DispatchResult, metatorio_factorio_model::Diagnostic> {
    app::dispatch_desktop(&host, expected, message, run_id.as_deref()).await
}

#[tauri::command]
#[specta::specta]
pub(crate) async fn sync_document(
    host: HostState<'_>,
    base: Option<u64>,
) -> Result<app::FactorioSync, String> {
    app::sync_document(&host, base).await
}

#[tauri::command]
#[specta::specta]
pub(crate) async fn effective_quality_limit(
    host: HostState<'_>,
    expected: metatorio_runtime::EditGuard,
    target: Option<metatorio_factorio_model::FactoryId>,
) -> Result<Option<String>, String> {
    app::effective_quality_limit(&host, expected, target).await
}

#[tauri::command]
#[specta::specta]
pub(crate) async fn machine_review(
    host: HostState<'_>,
    project: ProjectId,
    target: metatorio_factorio_model::FactoryId,
) -> Result<metatorio_runtime::MachineReview, String> {
    app::machine_review(&host, project, target).await
}

#[tauri::command]
#[specta::specta]
pub(crate) async fn accessibility(
    host: HostState<'_>,
    project: ProjectId,
    target: Option<metatorio_factorio_model::FactoryId>,
) -> Result<std::collections::BTreeMap<String, Vec<String>>, String> {
    app::accessibility(&host, project, target).await
}

#[tauri::command]
#[specta::specta]
pub(crate) async fn milestones_ordered(
    host: HostState<'_>,
    project: ProjectId,
    target: Option<metatorio_factorio_model::FactoryId>,
) -> Result<Vec<metatorio_factorio_project::Milestone>, String> {
    app::milestones_ordered(&host, project, target).await
}

#[tauri::command]
#[specta::specta]
pub(crate) async fn productivity(
    host: HostState<'_>,
    project: ProjectId,
    target: Option<metatorio_factorio_model::FactoryId>,
) -> Result<metatorio_runtime::ProductivityView, String> {
    app::productivity(&host, project, target).await
}
