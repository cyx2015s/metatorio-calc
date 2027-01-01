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

/// Append the activity commands to a chosen collector. The standalone
/// binding contract and a composite desktop invoke the same list.
#[macro_export]
macro_rules! activity_commands {
    ($ns:ident::$collector:ident; $($extra:tt)*) => {{
        use $crate::activities as activity_api;
        $ns::$collector![
            activity_api::activity_loaders,
            activity_api::configure_activity,
            activity_api::evaluate_activity_catalog,
            activity_api::prepare_activity_file,
            activity_api::inspect_activity_project,
            $($extra)*
        ]
    }};
}

pub fn activity_ipc() -> tauri_specta::Builder<tauri::Wry> {
    tauri_specta::Builder::new()
        .commands(activity_commands!(tauri_specta::collect_commands;))
        .error_handling(tauri_specta::ErrorHandlingMode::Throw)
        .dangerously_cast_bigints_to_number()
}
