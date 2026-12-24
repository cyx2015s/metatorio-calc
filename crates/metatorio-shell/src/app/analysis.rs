//! Cancelable snapshot queries. A completed frontier is a bounded, single-use
//! server-side preview. Clients can choose a point, never supply its contents.
use super::{
    AppState, Host, emit, ensure_context_for_project_offlock, finish_dispatch, with_runtime,
};
use metatorio_runtime::DispatchResult;
use metatorio_runtime::analysis::{
    AnalysisReport, AnalysisRequest, AnalysisResult, AnalysisSnapshot,
};
use metatorio_solver::control::CancellationToken;
use std::{
    collections::{HashMap, VecDeque},
    sync::Arc,
};

struct Preview {
    request: AnalysisRequest,
    snapshot: AnalysisSnapshot,
    report: AnalysisReport,
}

#[derive(Default)]
pub(super) struct AnalysisJobs {
    active: HashMap<String, CancellationToken>,
    previews: VecDeque<(String, Arc<Preview>)>,
}

struct Running<'a> {
    state: &'a AppState,
    id: &'a str,
    token: CancellationToken,
}

impl Drop for Running<'_> {
    fn drop(&mut self) {
        self.token.cancel();
        if let Ok(mut jobs) = self.state.analyses.lock() {
            jobs.active.remove(self.id);
        }
    }
}

impl<'a> Running<'a> {
    fn begin(state: &'a AppState, id: &'a str) -> Result<Self, String> {
        if id.is_empty() || id.len() > 128 {
            return Err("无效的分析任务标识".into());
        }
        let mut jobs = state.analyses.lock().map_err(|_| "分析任务锁已损坏")?;
        if jobs.active.contains_key(id) || jobs.previews.iter().any(|(key, _)| key == id) {
            return Err("分析任务标识重复".into());
        }
        let token = CancellationToken::default();
        jobs.active.insert(id.into(), token.clone());
        Ok(Self { state, id, token })
    }
}

pub async fn analyze_factory(
    host: &Arc<dyn Host>,
    run_id: String,
    request: AnalysisRequest,
) -> Result<AnalysisReport, String> {
    let state = host.state();
    let running = Running::begin(state, &run_id)?;
    ensure_context_for_project_offlock(state, request.project).await?;
    let snapshot = with_runtime(state, |r| {
        r.analysis_snapshot(request.project, request.scope)
            .map_err(|e| e.to_string())
    })?;
    let worker = host.clone();
    let token = running.token.clone();
    let job = run_id.clone();
    let (snapshot, request, report) = tokio::task::spawn_blocking(move || {
        let result = token.scope(|| {
            snapshot.analyze(request.candidates, &request.query, |step, budget| {
                emit(
                    &worker,
                    "analysis-progress",
                    crate::events::AnalysisProgress {
                        run_id: job.clone(),
                        step,
                        budget,
                    },
                );
            })
        });
        (snapshot, request, result)
    })
    .await
    .map_err(|e| format!("分析线程异常：{e}"))?;
    if running.token.is_cancelled() {
        return Err("分析已取消".into());
    }
    let report = report.map_err(|e| e.to_string())?;
    if !with_runtime(state, |r| Ok(snapshot.current(r)))? {
        return Err("工厂、项目或游戏数据已变化，已丢弃过期结果".into());
    }
    if matches!(report.result, AnalysisResult::Frontier(_)) {
        let preview = Preview {
            snapshot,
            request,
            report: report.clone(),
        };
        let mut jobs = state.analyses.lock().map_err(|_| "分析任务锁已损坏")?;
        if running.token.is_cancelled() {
            return Err("分析已取消".into());
        }
        if jobs.previews.len() >= 4 {
            jobs.previews.pop_front();
        }
        jobs.previews.push_back((run_id.clone(), Arc::new(preview)));
    }
    Ok(report)
}

/// Also releases a completed preview when the dialog closes or inputs change.
pub fn cancel_analysis(state: &AppState, run_id: &str) -> Result<(), String> {
    let mut jobs = state.analyses.lock().map_err(|_| "分析任务锁已损坏")?;
    if let Some(token) = jobs.active.get(run_id) {
        token.cancel();
    }
    jobs.previews.retain(|(id, _)| id != run_id);
    Ok(())
}

/// Paginate a completed preview without re-solving it or consuming the handle.
/// Release the jobs lock before taking the runtime lock or cloning any columns.
pub(crate) fn inspect_frontier(
    state: &AppState,
    run_id: &str,
    index: usize,
) -> Result<metatorio_runtime::analysis::PlanPoint, String> {
    let preview = {
        let jobs = state.analyses.lock().map_err(|_| "分析任务锁已损坏")?;
        jobs.previews
            .iter()
            .find(|(id, _)| id == run_id)
            .map(|(_, preview)| Arc::clone(preview))
            .ok_or("预览已过期，请重新计算")?
    };
    if !with_runtime(state, |r| Ok(preview.snapshot.current(r)))? {
        return Err("工厂、项目或游戏数据已变化，请重新计算".into());
    }
    let AnalysisResult::Frontier(frontier) = &preview.report.result else {
        return Err("此结果没有前沿折点".into());
    };
    frontier
        .points
        .get(index)
        .cloned()
        .ok_or_else(|| "没有这个前沿折点".into())
}

pub async fn apply_frontier(
    host: &Arc<dyn Host>,
    run_id: &str,
    index: usize,
) -> Result<DispatchResult, String> {
    let state = host.state();
    let preview = {
        let mut jobs = state.analyses.lock().map_err(|_| "分析任务锁已损坏")?;
        let position = jobs
            .previews
            .iter()
            .position(|(id, _)| id == run_id)
            .ok_or("预览已过期，请重新计算")?;
        let AnalysisResult::Frontier(frontier) = &jobs.previews[position].1.report.result else {
            return Err("只有前沿方案可以应用".into());
        };
        if index >= frontier.points.len() {
            return Err("没有这个前沿折点".into());
        }
        jobs.previews.remove(position).unwrap().1
    };
    // Checking the snapshot and committing its transaction share one runtime lock.
    let outcome = with_runtime(state, |runtime| {
        preview
            .snapshot
            .apply(
                runtime,
                preview.request.candidates,
                &preview.request.query,
                &preview.report,
                index,
            )
            .map_err(|e| e.to_string())
    })?;
    finish_dispatch(host, outcome).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cancellation_reaches_the_running_token_and_releases_the_id_after_drop() {
        let state = AppState::default();
        assert!(Running::begin(&state, "").is_err());
        let running = Running::begin(&state, "preview").unwrap();
        let worker = running.token.clone();
        assert!(!worker.is_cancelled());
        cancel_analysis(&state, "preview").unwrap();
        assert!(worker.is_cancelled());
        assert!(Running::begin(&state, "preview").is_err());
        drop(running);
        let restarted = Running::begin(&state, "preview").unwrap();
        assert!(!restarted.token.is_cancelled());
    }
}
