//! Optional activity-file tools. The caller must install an ActivityHost
//! sharing its cancellation registry and explicitly register these commands.
use metatorio_activity_io::{
    Report,
    editor::{Change, Configuration},
    host::{self, ActivityHost, ActivityRequest},
    loaders::LoaderDescriptor,
    project::{ActivityFile, ActivityRecovery},
};
use std::sync::Arc;

type Activities<'a> = tauri::State<'a, Arc<ActivityHost>>;

#[tauri::command]
#[specta::specta]
pub fn activity_loaders(activities: Activities<'_>) -> Result<Vec<LoaderDescriptor>, String> {
    host::activity_loaders(&activities)
}

#[tauri::command]
#[specta::specta]
pub async fn evaluate_activity_catalog(
    activities: Activities<'_>,
    run_id: String,
    json: String,
    request: ActivityRequest,
    loader: String,
    expected_revision: Option<String>,
) -> Result<Report, String> {
    host::evaluate_activity_catalog_at(
        &activities,
        run_id,
        json,
        request,
        loader,
        expected_revision,
    )
    .await
}

#[tauri::command]
#[specta::specta]
pub async fn prepare_activity_file(
    activities: Activities<'_>,
    run_id: String,
    loader: String,
    document: String,
    expected_revision: String,
    output: ActivityFile,
) -> Result<String, String> {
    host::prepare_activity_file(
        &activities,
        run_id,
        loader,
        document,
        expected_revision,
        output,
    )
    .await
}

#[tauri::command]
#[specta::specta]
pub async fn inspect_activity_project(
    activities: Activities<'_>,
    run_id: String,
    json: String,
) -> Result<ActivityRecovery, String> {
    host::inspect_activity_project(&activities, run_id, json).await
}

#[tauri::command]
#[specta::specta]
pub async fn configure_activity(
    activities: Activities<'_>,
    run_id: String,
    loader: String,
    json: String,
    changes: Vec<Change>,
) -> Result<Configuration, String> {
    host::configure_activity(&activities, run_id, loader, json, changes).await
}

pub fn activity_ipc() -> crate::Interface {
    crate::Interface::new(
        "activity-bindings.ts",
        tauri_specta::Builder::new(),
        tauri_specta::collect_commands![
            activity_loaders,
            configure_activity,
            evaluate_activity_catalog,
            prepare_activity_file,
            inspect_activity_project,
        ],
    )
}
