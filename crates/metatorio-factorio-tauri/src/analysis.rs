use crate::HostState;
use metatorio_factorio_host::app;
use metatorio_factorio_model::id::{FactoryId, ProjectId};
use metatorio_factorio_project::state::DispatchResult;

#[tauri::command]
#[specta::specta]
pub(crate) fn parse_linear_indicator(
    json: String,
) -> Result<metatorio_factorio_model::budget::LinearIndicator, String> {
    metatorio_factorio_model::budget::LinearIndicator::parse(&json).map_err(|e| e.to_string())
}

#[tauri::command]
#[specta::specta]
pub(crate) fn parse_exchange_ports(
    text: String,
) -> Result<Vec<metatorio_factorio_engine::analysis::exchange::Port>, String> {
    app::exchange::parse_ports(&text)
}

#[tauri::command]
#[specta::specta]
pub(crate) async fn analyze_exchange(
    host: HostState<'_>,
    run_id: String,
    project: metatorio_factorio_model::ProjectId,
    factory: metatorio_factorio_model::FactoryId,
    input: app::exchange::Input,
    expected: metatorio_runtime::EditGuard,
) -> Result<app::exchange::Output, String> {
    app::exchange::analyze(&host, run_id, project, factory, input, Some(expected)).await
}

#[tauri::command]
#[specta::specta]
pub(crate) async fn analyze_factory(
    host: HostState<'_>,
    run_id: String,
    request: metatorio_runtime::analysis::AnalysisRequest,
) -> Result<app::AnalysisPublication, String> {
    app::analyze_factory(&host, run_id, request).await
}

#[tauri::command]
#[specta::specta]
pub(crate) async fn recipe_quote_window(
    host: HostState<'_>,
    run_id: String,
    offset: usize,
    limit: Option<usize>,
    recipe: Option<String>,
) -> Result<metatorio_factorio_engine::analysis::AnalysisReport, String> {
    app::recipe_quote_window(&host, run_id, offset, limit, recipe).await
}

#[tauri::command]
#[specta::specta]
pub(crate) async fn apply_frontier(
    host: HostState<'_>,
    run_id: String,
    frontier_ticket: String,
    index: usize,
    expected: Option<Vec<metatorio_factorio_model::budget::Budget>>,
) -> Result<DispatchResult, String> {
    app::apply_frontier(&host, &run_id, &frontier_ticket, index, expected).await
}

#[tauri::command]
#[specta::specta]
pub(crate) async fn solve_scope(
    host: HostState<'_>,
    project: ProjectId,
    target: metatorio_factorio_model::FactoryId,
) -> Result<metatorio_factorio_host::events::SolutionEvent, String> {
    app::solve_offlock(&host, project, target).await
}

#[tauri::command]
#[specta::specta]
pub(crate) async fn analyze_factory_clusters(
    host: HostState<'_>,
    project: ProjectId,
    factory: FactoryId,
    provider: Option<String>,
    expected: Option<metatorio_runtime::EditGuard>,
) -> Result<app::FactoryClusterAnalysis, String> {
    app::analyze_factory_clusters(&host, project, factory, provider, expected).await
}
