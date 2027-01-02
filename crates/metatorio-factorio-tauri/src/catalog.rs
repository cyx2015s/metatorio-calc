use crate::HostState;
use metatorio_core::Resource;
use metatorio_factorio_host::app::{self, PrototypeDetail, PublishedCatalog};

#[tauri::command]
#[specta::specta]
pub(crate) async fn catalog_index(
    host: HostState<'_>,
    context_id: String,
    project: Option<app::CatalogProject>,
) -> Result<PublishedCatalog, String> {
    app::catalog_index(&host, context_id, project).await
}

#[tauri::command]
#[specta::specta]
pub(crate) async fn process_inventory(
    host: HostState<'_>,
    pin: app::CatalogPin,
) -> Result<app::ProcessInventory, String> {
    app::process_inventory(&host, pin).await
}

#[tauri::command]
#[specta::specta]
pub(crate) async fn suggest(
    host: HostState<'_>,
    pin: app::CatalogPin,
    request: app::PreviewRequest,
    resource: Resource,
    provider: Option<String>,
    search: String,
    offset: usize,
) -> Result<app::SuggestionPage, String> {
    app::suggest_page(
        &host,
        pin,
        Some(request),
        resource,
        provider.as_deref(),
        search,
        offset,
    )
    .await
}

#[tauri::command]
#[specta::specta]
pub(crate) async fn process_page(
    host: HostState<'_>,
    pin: app::CatalogPin,
    query: app::ProcessQuery,
) -> Result<app::ProcessPage, String> {
    app::process_page(&host, pin, query).await
}

#[tauri::command]
#[specta::specta]
pub(crate) async fn process_lookup(
    host: HostState<'_>,
    pin: app::CatalogPin,
    keys: Vec<metatorio_core::ProcessKey>,
) -> Result<Vec<metatorio_core::process::ProcessOption>, String> {
    app::process_lookup(&host, pin, keys).await
}

#[tauri::command]
#[specta::specta]
pub(crate) async fn process_values(
    host: HostState<'_>,
    pin: app::CatalogPin,
    axis: usize,
    source: Option<usize>,
    search: String,
    offset: usize,
) -> Result<app::ProcessValues, String> {
    app::process_values(&host, pin, axis, source, search, offset).await
}

#[tauri::command]
#[specta::specta]
pub(crate) async fn process_coverage(
    host: HostState<'_>,
    pin: app::CatalogPin,
    rules: Vec<metatorio_factorio_catalog::processes::ProcessFilter>,
) -> Result<Vec<Option<app::ProcessCoverage>>, String> {
    app::process_coverage(&host, pin, rules).await
}

#[tauri::command]
#[specta::specta]
pub(crate) async fn editor_facts(
    host: HostState<'_>,
    context_id: String,
    kind: metatorio_factorio_catalog::prototype::EditorTarget,
    name: String,
) -> Result<Option<metatorio_factorio_catalog::prototype::EditorFacts>, String> {
    app::editor_facts(&host, context_id, kind, name).await
}

#[tauri::command]
#[specta::specta]
pub(crate) async fn prototype_detail(
    host: HostState<'_>,
    context_id: String,
    kind: String,
    name: String,
    provider: Option<String>,
) -> Result<Option<PrototypeDetail>, String> {
    let host = host.inner().clone();
    tauri::async_runtime::spawn_blocking(move || {
        app::prototype_detail(&host, context_id, kind, name, provider.as_deref())
    })
    .await
    .map_err(|error| error.to_string())?
}

#[tauri::command]
#[specta::specta]
pub(crate) async fn query_process_editor(
    host: HostState<'_>,
    pin: app::CatalogPin,
    provider: String,
    request: serde_json::Value,
) -> Result<serde_json::Value, String> {
    app::query_process_editor(&host, pin, provider, request).await
}
