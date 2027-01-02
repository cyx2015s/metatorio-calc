//! Cancelable snapshot queries. A completed frontier is a bounded, single-use
//! server-side preview. Clients can choose a point, never supply its contents.
use super::{FactorioEditor, ensure_context_for_project_offlock, finish_dispatch, with_runtime};
use metatorio_factorio_engine::analysis::{AnalysisReport, AnalysisResult};
use metatorio_factorio_model::budget::Budget;
use metatorio_factorio_project::DispatchResult;
use metatorio_runtime::{
    FactorySnapshot,
    analysis::{AnalysisRequest, AnalysisRun},
};
use std::sync::{
    Arc,
    atomic::{AtomicU64, Ordering::Relaxed},
};

pub mod offline;
mod quotes;
pub use quotes::recipe_quote_window;
pub(crate) use quotes::{PriceMode, Read as QuoteRead, read_quotes};

fn evaluate(
    snapshot: FactorySnapshot,
    request: AnalysisRequest,
    inspectors: &metatorio_runtime::analysis::inspection::Inspectors,
    progress: impl FnMut(usize, usize),
) -> Result<AnalysisRun, String> {
    let mut run = snapshot
        .analyze_run(request.candidates, request.query, progress)
        .map_err(|e| e.to_string())?;
    if matches!(run.report().result, AnalysisResult::Frontier(_)) {
        inspectors.inspect_run(&mut run)?;
    }
    Ok(run)
}

/// Only a frontier can be inspected or applied later. The ticket belongs
/// to this host publication, never to the portable analysis report.
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, serde::Serialize)]
pub struct AnalysisPublication {
    pub report: AnalysisReport,
    pub frontier_ticket: Option<String>,
}

impl AnalysisPublication {
    pub(crate) fn read_only(report: AnalysisReport) -> Self {
        Self {
            report,
            frontier_ticket: None,
        }
    }
}

pub async fn analyze_factory(
    host: &Arc<FactorioEditor>,
    run_id: String,
    request: AnalysisRequest,
) -> Result<AnalysisPublication, String> {
    if PriceMode::for_request(&request).is_some() {
        return read_quotes(
            host,
            run_id,
            QuoteRead::First(request),
            0,
            Some(quotes::INITIAL_ROWS),
            None,
        )
        .await
        .map(AnalysisPublication::read_only);
    }
    analyze_snapshot(host, run_id, request, None).await
}

// A task name can be reused after release or eviction. Bind confirmation
// to one retained result even if every input is still current.
struct Preview {
    run: AnalysisRun,
    ticket: String,
}

pub fn result_ticket(kind: &str, session: &str) -> Result<String, String> {
    static NEXT: AtomicU64 = AtomicU64::new(1);
    let serial = NEXT
        .try_update(Relaxed, Relaxed, |n| n.checked_add(1))
        .map_err(|_| "分析结果编号已用尽")?;
    Ok(format!("{kind}-{session}-{serial}"))
}

/// Window and retention policy for a client paging a named price basis.
pub struct AnalysisPage {
    pub offset: usize,
    pub limit: usize,
    pub recipe: Option<String>,
    pub resume_quotes: Option<bool>,
}

pub async fn analyze_page(
    host: &Arc<FactorioEditor>,
    run_id: String,
    request: AnalysisRequest,
    point: Option<usize>,
    page: AnalysisPage,
) -> Result<AnalysisPublication, String> {
    if PriceMode::for_request(&request).is_some() {
        let read = QuoteRead::Named {
            request,
            resume: page.resume_quotes.unwrap_or(page.offset != 0),
        };
        return read_quotes(
            host,
            run_id,
            read,
            page.offset,
            Some(page.limit),
            page.recipe,
        )
        .await
        .map(AnalysisPublication::read_only);
    }
    if page.resume_quotes.is_some() {
        return Err("只有新增试算和候选重算的配方报价可以续读".into());
    }
    analyze_snapshot(host, run_id, request, point).await
}

async fn analyze_snapshot(
    host: &Arc<FactorioEditor>,
    run_id: String,
    request: AnalysisRequest,
    point: Option<usize>,
) -> Result<AnalysisPublication, String> {
    let running = host.tasks().begin(&run_id)?;
    let inspections = host.inspections.clone();
    ensure_context_for_project_offlock(host, request.project).await?;
    let task = with_runtime(host, |r| {
        r.factory_task(request.project, request.scope)
            .map_err(|e| e.to_string())
    })?;
    let workspace = task.version().workspace_id();
    let worker = host.clone();
    let token = running.token().clone();
    let job = run_id.clone();
    let result = tokio::task::spawn_blocking(move || {
        let snapshot = task.resolve().map_err(|e| e.to_string())?;
        let result = token.scope(|| {
            evaluate(snapshot, request, &inspections, |step, budget| {
                worker
                    .events
                    .analysis
                    .publish(&crate::events::AnalysisProgress {
                        run_id: job.clone(),
                        step,
                        budget,
                    });
            })
        });
        Ok::<_, String>(result)
    })
    .await
    .map_err(|e| format!("分析线程异常：{e}"))??;
    if running.token().is_cancelled() {
        return Err("分析已取消".into());
    }
    let run = result?;
    let current = with_runtime(host, |r| Ok(run.report_check(r)))?;
    if !current() {
        return Err("工厂、项目或游戏数据已变化，已丢弃过期结果".into());
    }
    let AnalysisResult::Frontier(frontier) = &run.report().result else {
        return Ok(AnalysisPublication::read_only(run.into_report()));
    };
    // Reject before retaining. Cancelling by name after the running guard
    // drops could release a newer request with the same name.
    if point.is_some_and(|i| i >= frontier.points.len()) {
        return Err("折点索引超出范围".into());
    }
    let ticket = result_ticket("frontier", &workspace.wire_session())?;
    let report = run.report().clone();
    running.retain(
        Arc::new(Preview {
            run,
            ticket: ticket.clone(),
        }),
        4,
    )?;
    Ok(AnalysisPublication {
        report,
        frontier_ticket: Some(ticket),
    })
}

/// Also releases a completed preview when the dialog closes or inputs change.
pub fn cancel_analysis(state: &FactorioEditor, run_id: &str) -> Result<(), String> {
    state.tasks().cancel(run_id)
}

fn frontier_preview(preview: Option<Arc<Preview>>, ticket: &str) -> Result<Arc<Preview>, String> {
    preview
        .filter(|preview| preview.ticket == ticket)
        .ok_or_else(|| "预览已过期，请重新计算".into())
}

/// Paginate a completed preview without re-solving it or consuming the handle.
/// Release the jobs lock before taking the runtime lock or cloning any columns.
pub fn inspect_frontier(
    state: &FactorioEditor,
    run_id: &str,
    ticket: &str,
    index: usize,
) -> Result<metatorio_factorio_engine::analysis::PlanPoint, String> {
    let preview = frontier_preview(state.tasks().get(run_id)?, ticket)?;
    let current = with_runtime(state, |r| Ok(preview.run.report_check(r)))?;
    if !current() {
        return Err("工厂、项目或游戏数据已变化，请重新计算".into());
    }
    let AnalysisResult::Frontier(frontier) = &preview.run.report().result else {
        return Err("此结果没有前沿折点".into());
    };
    frontier
        .points
        .get(index)
        .cloned()
        .ok_or_else(|| "没有这个前沿折点".into())
}

pub async fn apply_frontier(
    host: &Arc<FactorioEditor>,
    run_id: &str,
    ticket: &str,
    index: usize,
    expected: Option<Vec<Budget>>,
) -> Result<DispatchResult, String> {
    let (reservation, saved) = host.tasks().resume(run_id)?;
    let preview = frontier_preview(saved, ticket)?;
    let AnalysisResult::Frontier(frontier) = &preview.run.report().result else {
        return Err("只有前沿方案可以应用".into());
    };
    if index >= frontier.points.len() {
        return Err("没有这个前沿折点".into());
    }
    reservation.consume()?;
    let commit = preview
        .run
        .prepare_point(index, expected)
        .map_err(|e| e.to_string())?;
    // Checking the snapshot and committing its transaction share one runtime lock.
    let outcome = with_runtime(host, |runtime| commit(runtime).map_err(|e| e.to_string()))?;
    finish_dispatch(host, outcome, None, None)
        .await
        .map_err(|error| error.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cancellation_reaches_the_running_token_and_releases_the_id_after_drop() {
        let host = FactorioEditor::default();
        assert!(host.tasks().begin("").is_err());
        let running = host.tasks().begin("preview").unwrap();
        let worker = running.token().clone();
        assert!(!worker.is_cancelled());
        cancel_analysis(&host, "preview").unwrap();
        assert!(worker.is_cancelled());
        assert!(host.tasks().begin("preview").is_err());
        drop(running);
        let restarted = host.tasks().begin("preview").unwrap();
        assert!(!restarted.token().is_cancelled());
    }
}
