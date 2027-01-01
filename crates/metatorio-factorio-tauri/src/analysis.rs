use crate::HostState;
use metatorio_factorio_host::app;
use metatorio_runtime::{
    id::{FactoryId, ProjectId},
    state::DispatchResult,
};

#[tauri::command]
#[specta::specta]
pub(crate) fn parse_linear_indicator(
    json: String,
) -> Result<metatorio_runtime::analysis::LinearIndicator, String> {
    metatorio_runtime::analysis::LinearIndicator::parse(&json).map_err(|e| e.to_string())
}

#[tauri::command]
#[specta::specta]
pub(crate) fn parse_exchange_ports(
    text: String,
) -> Result<Vec<metatorio_runtime::analysis::exchange::Port>, String> {
    app::exchange::parse_ports(&text)
}

#[tauri::command]
#[specta::specta]
pub(crate) async fn analyze_exchange(
    host: HostState<'_>,
    run_id: String,
    project: metatorio_runtime::ProjectId,
    factory: metatorio_runtime::FactoryId,
    input: app::exchange::Input,
    expected: metatorio_runtime::EditGuard,
) -> Result<app::exchange::Output, String> {
    app::exchange::analyze(
        host.state(),
        run_id,
        project,
        factory,
        input,
        Some(expected),
    )
    .await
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
) -> Result<metatorio_runtime::analysis::AnalysisReport, String> {
    app::recipe_quote_window(&host, run_id, offset, limit, recipe).await
}

#[tauri::command]
#[specta::specta]
pub(crate) async fn apply_frontier(
    host: HostState<'_>,
    run_id: String,
    frontier_ticket: String,
    index: usize,
    expected: Option<Vec<metatorio_runtime::analysis::Budget>>,
) -> Result<DispatchResult, String> {
    app::apply_frontier(&host, &run_id, &frontier_ticket, index, expected).await
}

#[tauri::command]
#[specta::specta]
pub(crate) async fn solve_scope(
    host: HostState<'_>,
    project: ProjectId,
    target: metatorio_runtime::analysis::AnalysisScope,
) -> Result<metatorio_factorio_host::events::SolutionEvent<metatorio_runtime::ScopedSolution>, String>
{
    app::solve_offlock(&host, host.state(), project, target).await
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
