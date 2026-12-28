//! Cancelable snapshot queries. A completed frontier is a bounded, single-use
//! server-side preview. Clients can choose a point, never supply its contents.
use super::{
    AppState, Host, emit, ensure_context_for_project_offlock, finish_dispatch, with_runtime,
};
use metatorio_runtime::DispatchResult;
use metatorio_runtime::analysis::{
    AnalysisReport, AnalysisRequest, AnalysisResult, AnalysisRun, AnalysisSnapshot, Budget,
};
use metatorio_solver::control::CancellationToken;
use std::{
    collections::{HashMap, VecDeque},
    sync::Arc,
};

pub mod exchange;
mod game_document;
pub mod offline;
pub use game_document::{
    Companion, GameDocumentEdit, GameDocumentTicket, close_game_document, edit_game_document,
    open_game_document, query_game_document, save_game_document,
};
mod quotes;
pub use quotes::recipe_quote_window;
pub(crate) use quotes::{PriceMode, Read as QuoteRead, read_quotes};

#[derive(Default)]
pub(super) struct AnalysisJobs {
    active: HashMap<String, CancellationToken>,
    game: Option<game_document::OpenGame>,
    opening_game: Option<String>,
    previews: VecDeque<(String, Arc<AnalysisRun>)>,
    quotes: VecDeque<(String, Arc<quotes::Book>)>,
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
            if jobs.opening_game.as_deref() == Some(self.id) {
                jobs.opening_game = None;
            }
        }
    }
}

impl<'a> Running<'a> {
    fn begin(state: &'a AppState, id: &'a str) -> Result<Self, String> {
        Self::acquire(state, id, false).map(|(running, _)| running)
    }
    fn acquire(
        state: &'a AppState,
        id: &'a str,
        read_quotes: bool,
    ) -> Result<(Self, Option<Arc<quotes::Book>>), String> {
        if id.is_empty() || id.len() > 128 {
            return Err("无效的分析任务标识".into());
        }
        let mut jobs = state.analyses.lock().map_err(|_| "分析任务锁已损坏")?;
        let book = jobs
            .quotes
            .iter()
            .find(|(key, _)| key == id)
            .map(|(_, b)| b.clone());
        if jobs.active.contains_key(id)
            || jobs.previews.iter().any(|(key, _)| key == id)
            || (!read_quotes && book.is_some())
        {
            return Err("分析任务标识重复".into());
        }
        let token = CancellationToken::default();
        jobs.active.insert(id.into(), token.clone());
        Ok((Self { state, id, token }, book))
    }
}

/// A file is an immutable input, independent of the active Factorio project.
/// The preview and both solvers use the same compiler as the headless CLI.
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(schemars::JsonSchema)]
#[serde(rename_all = "kebab-case", deny_unknown_fields)]
pub enum ActivityRequest {
    Preview,
    Full {
        solver: Option<metatorio_solver::LpSolver>,
        allow_approximate: bool,
    },
    ColumnGeneration {
        allow_approximate: bool,
    },
}

// A live command must name the approximation flag. Positional arrays and
// the legacy solver aliases accepted by saved projects are not commands.
mod activity_request_wire {
    use super::ActivityRequest;
    use serde::de::{Error, IgnoredAny, MapAccess, Visitor};

    crate::activities::json_record! {
        struct Full {
            solver: Option<String>,
            allow_approximate: bool,
        }
    }
    crate::activities::json_record! {
        struct Generated {
            allow_approximate: bool,
        }
    }

    struct Request;
    impl<'de> Visitor<'de> for Request {
        type Value = ActivityRequest;

        fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            f.write_str("preview or one named full/column-generation request")
        }

        fn visit_str<E: Error>(self, value: &str) -> Result<Self::Value, E> {
            match value {
                "preview" => Ok(ActivityRequest::Preview),
                _ => Err(E::unknown_variant(value, &["preview"])),
            }
        }

        fn visit_map<M: MapAccess<'de>>(self, mut map: M) -> Result<Self::Value, M::Error> {
            let request = match map.next_key::<String>()?.as_deref() {
                Some("full") => {
                    let full = map.next_value::<Full>()?;
                    ActivityRequest::Full {
                        solver: full
                            .solver
                            .as_deref()
                            .map(str::parse)
                            .transpose()
                            .map_err(M::Error::custom)?,
                        allow_approximate: full.allow_approximate,
                    }
                }
                Some("column-generation") => ActivityRequest::ColumnGeneration {
                    allow_approximate: map.next_value::<Generated>()?.allow_approximate,
                },
                _ => return Err(M::Error::custom("需要 full 或 column-generation 求解请求")),
            };
            if map.next_key::<IgnoredAny>()?.is_some() {
                return Err(M::Error::custom("只允许一个求解请求"));
            }
            Ok(request)
        }
    }

    impl<'de> serde::Deserialize<'de> for ActivityRequest {
        fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
            d.deserialize_any(Request)
        }
    }
}

/// Request-scoped, inline input for a detached operation. There is no
/// authority to select an active project or read or overwrite a host path.
#[derive(serde::Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct GameRun<T = metatorio_games::Request> {
    /// Shared cancellation key, unique among running analyses.
    pub run_id: String,
    pub request: T,
    /// Native text, never decoded as a JSON object by the caller.
    pub document: String,
    /// Optional companion file, supplied as inline UTF-8 text.
    pub data: Option<String>,
}

impl<T: Send + 'static> GameRun<T> {
    pub(crate) async fn execute<R: Send + 'static>(
        self,
        state: &AppState,
        invoke: impl FnOnce(
            &metatorio_games::Games,
            metatorio_games::Source<'_>,
            &T,
        ) -> Result<R, String>
        + Send
        + 'static,
    ) -> Result<R, String> {
        let games = state.games()?;
        run_read_task(state, &self.run_id, move || {
            invoke(
                &games,
                metatorio_games::Source {
                    document: &self.document,
                    data: self.data.as_deref().map(str::as_bytes),
                },
                &self.request,
            )
        })
        .await
    }
}

pub fn activity_loaders(
    state: &AppState,
) -> Result<Vec<crate::activities::loaders::LoaderDescriptor>, String> {
    Ok(state.activity_providers()?.descriptors())
}

pub async fn evaluate_activity_catalog(
    state: &AppState,
    run_id: String,
    json: String,
    request: ActivityRequest,
    loader: String,
) -> Result<crate::activities::Report, String> {
    evaluate_activity_catalog_at(state, run_id, json, request, loader, None).await
}

pub async fn evaluate_activity_catalog_at(
    state: &AppState,
    run_id: String,
    json: String,
    request: ActivityRequest,
    loader: String,
    expected_revision: Option<String>,
) -> Result<crate::activities::Report, String> {
    use crate::activities::{Evaluation, Mode};
    let loaders = state.activity_request(&loader)?;
    run_read_task(state, &run_id, move || {
        let (mode, allow) = match request {
            ActivityRequest::Preview => (Mode::Preview, false),
            ActivityRequest::Full {
                solver,
                allow_approximate,
            } => (Mode::Full(solver.map(|s| s.as_str())), allow_approximate),
            ActivityRequest::ColumnGeneration { allow_approximate } => {
                (Mode::ColumnGeneration, allow_approximate)
            }
        };
        loaders.run(
            &loader,
            json,
            Evaluation::new(mode)
                .allow_approximate(allow)
                .export(true)
                .expect_revision(expected_revision.as_deref()),
        )
    })
    .await
}

/// Apply an entire batch against the caller's immutable native source.
/// No editor or process-local identity is stored in the project history.
pub async fn configure_activity(
    state: &AppState,
    run_id: String,
    loader: String,
    json: String,
    changes: Vec<crate::activities::editor::Change>,
) -> Result<crate::activities::editor::Configuration, String> {
    let loaders = state.activity_request(&loader)?;
    run_read_task(state, &run_id, move || {
        loaders.configure(&loader, json, changes)
    })
    .await
}

pub async fn prepare_activity_file(
    state: &AppState,
    run_id: String,
    loader: String,
    document: String,
    expected_revision: String,
    output: crate::activities::project::ActivityFile,
) -> Result<String, String> {
    let loaders = state.activity_request(&loader)?;
    run_read_task(state, &run_id, move || {
        crate::activities::project::prepare(
            &loaders,
            &loader,
            &document,
            Some(&expected_revision),
            output,
        )
    })
    .await
}

pub async fn inspect_activity_project(
    state: &AppState,
    run_id: String,
    json: String,
) -> Result<crate::activities::project::ActivityRecovery, String> {
    // Even a broken optional provider must not prevent read-only recovery.
    let loaders = state.activity_providers().ok().cloned();
    run_read_task(state, &run_id, move || {
        crate::activities::project::read(&json, loaders.as_ref())
    })
    .await
}

async fn run_read_task<T: Send + 'static, E: std::fmt::Display + Send + 'static>(
    state: &AppState,
    run_id: &str,
    task: impl FnOnce() -> Result<T, E> + Send + 'static,
) -> Result<T, String> {
    Running::begin(state, run_id)?.compute(task).await
}

impl Running<'_> {
    async fn compute<T: Send + 'static, E: std::fmt::Display + Send + 'static>(
        &self,
        task: impl FnOnce() -> Result<T, E> + Send + 'static,
    ) -> Result<T, String> {
        let token = self.token.clone();
        let result = tokio::task::spawn_blocking(move || token.scope(task))
            .await
            .map_err(|e| format!("模型分析线程异常：{e}"))?;
        if self.token.is_cancelled() {
            return Err("模型分析已取消".into());
        }
        result.map_err(|e| e.to_string())
    }
}

fn evaluate(
    snapshot: AnalysisSnapshot,
    request: AnalysisRequest,
    inspectors: Result<&metatorio_insights::Inspectors, &str>,
    progress: impl FnMut(usize, usize),
) -> Result<AnalysisRun, String> {
    let mut run = snapshot
        .analyze_run(request.candidates, request.query, progress)
        .map_err(|e| e.to_string())?;
    if matches!(run.report().result, AnalysisResult::Frontier(_)) {
        inspectors?.inspect_run(&mut run)?;
    }
    Ok(run)
}

pub async fn analyze_factory(
    host: &Arc<dyn Host>,
    run_id: String,
    request: AnalysisRequest,
) -> Result<AnalysisReport, String> {
    if PriceMode::for_request(&request).is_some() {
        return read_quotes(
            host,
            run_id,
            QuoteRead::First(request),
            0,
            Some(quotes::INITIAL_ROWS),
            None,
        )
        .await;
    }
    let state = host.state();
    let running = Running::begin(state, &run_id)?;
    let inspections = state.inspections.clone();
    ensure_context_for_project_offlock(state, request.project).await?;
    let task = with_runtime(state, |r| {
        r.analysis_task(request.project, request.scope)
            .map_err(|e| e.to_string())
    })?;
    let worker = host.clone();
    let token = running.token.clone();
    let job = run_id.clone();
    let result = tokio::task::spawn_blocking(move || {
        let snapshot = task.resolve().map_err(|e| e.to_string())?;
        let result = token.scope(|| {
            evaluate(
                snapshot,
                request,
                inspections.as_deref().map_err(String::as_str),
                |step, budget| {
                    emit(
                        &worker,
                        "analysis-progress",
                        crate::events::AnalysisProgress {
                            run_id: job.clone(),
                            step,
                            budget,
                        },
                    );
                },
            )
        });
        Ok::<_, String>(result)
    })
    .await
    .map_err(|e| format!("分析线程异常：{e}"))??;
    if running.token.is_cancelled() {
        return Err("分析已取消".into());
    }
    let run = result?;
    let current = with_runtime(state, |r| Ok(run.report_check(r)))?;
    if !current() {
        return Err("工厂、项目或游戏数据已变化，已丢弃过期结果".into());
    }
    if !matches!(run.report().result, AnalysisResult::Frontier(_)) {
        return Ok(run.into_report());
    }
    let report = run.report().clone();
    {
        let mut jobs = state.analyses.lock().map_err(|_| "分析任务锁已损坏")?;
        if running.token.is_cancelled() {
            return Err("分析已取消".into());
        }
        if jobs.previews.len() >= 4 {
            jobs.previews.pop_front();
        }
        jobs.previews.push_back((run_id.clone(), Arc::new(run)));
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
    jobs.quotes.retain(|(id, _)| id != run_id);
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
    let current = with_runtime(state, |r| Ok(preview.report_check(r)))?;
    if !current() {
        return Err("工厂、项目或游戏数据已变化，请重新计算".into());
    }
    let AnalysisResult::Frontier(frontier) = &preview.report().result else {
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
    expected: Option<Vec<Budget>>,
) -> Result<DispatchResult, String> {
    let state = host.state();
    let preview = {
        let mut jobs = state.analyses.lock().map_err(|_| "分析任务锁已损坏")?;
        let position = jobs
            .previews
            .iter()
            .position(|(id, _)| id == run_id)
            .ok_or("预览已过期，请重新计算")?;
        let AnalysisResult::Frontier(frontier) = &jobs.previews[position].1.report().result else {
            return Err("只有前沿方案可以应用".into());
        };
        if index >= frontier.points.len() {
            return Err("没有这个前沿折点".into());
        }
        jobs.previews.remove(position).unwrap().1
    };
    let commit = preview
        .prepare_point(index, expected)
        .map_err(|e| e.to_string())?;
    // Checking the snapshot and committing its transaction share one runtime lock.
    let outcome = with_runtime(state, |runtime| commit(runtime).map_err(|e| e.to_string()))?;
    finish_dispatch(host, outcome, None)
        .await
        .map_err(|error| error.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn activity_requests_use_named_consent_and_current_solver_ids() {
        use metatorio_solver::LpSolver;
        let parse = serde_json::from_str::<ActivityRequest>;
        assert!(matches!(
            parse(r#""preview""#),
            Ok(ActivityRequest::Preview)
        ));
        for input in [
            r#"{"full":{"allow_approximate":false}}"#,
            r#"{"full":{"solver":null,"allow_approximate":false}}"#,
        ] {
            assert!(matches!(
                parse(input),
                Ok(ActivityRequest::Full {
                    solver: None,
                    allow_approximate: false
                })
            ));
        }
        assert!(matches!(
            parse(r#"{"full":{"solver":"highs","allow_approximate":true}}"#),
            Ok(ActivityRequest::Full {
                solver: Some(LpSolver::Highs),
                allow_approximate: true
            })
        ));
        assert!(matches!(
            parse(r#"{"column-generation":{"allow_approximate":false}}"#),
            Ok(ActivityRequest::ColumnGeneration {
                allow_approximate: false
            })
        ));
        for bad in [
            r#"{"preview":null}"#,
            r#"{"full":[null,true]}"#,
            r#"{"column-generation":[true]}"#,
            r#"{"full":{"solver":"rust-certified","allow_approximate":true}}"#,
            r#"{"full":{"allow_approximate":false,"allow_approximate":true}}"#,
            r#"{"full":{"allow_approximate":false},"full":{"allow_approximate":true}}"#,
            r#"{"column-generation":{"allow_approximate":true,"solver":"highs"}}"#,
        ] {
            assert!(parse(bad).is_err(), "{bad}");
        }
    }

    #[tokio::test]
    async fn external_models_replay_the_cli_report_without_a_project_or_shared_history() {
        use crate::activities::{Mode, evaluate};
        let state = AppState::default();
        let before = state.runtime.lock().unwrap().state().read_snapshot();
        let raw = include_str!("../../../../example/extensions/ore-washing/washing.json");
        let run = |action| {
            evaluate_activity_catalog(
                &state,
                "standalone".into(),
                raw.into(),
                action,
                "catalog".into(),
            )
        };
        let busy = Running::begin(&state, "standalone").unwrap();
        assert!(
            run(ActivityRequest::Preview)
                .await
                .unwrap_err()
                .contains("重复")
        );
        drop(busy);
        let preview = run(ActivityRequest::Preview).await.unwrap();
        let reference = evaluate(raw, Mode::Preview, false).unwrap();
        assert_eq!(
            serde_json::to_value(preview).unwrap(),
            serde_json::to_value(reference).unwrap()
        );
        for solver in metatorio_solver::LpSolver::ALL
            .into_iter()
            .filter(|s| s.is_available())
        {
            let report = run(ActivityRequest::Full {
                solver: Some(solver),
                allow_approximate: false,
            })
            .await
            .unwrap();
            let answer = serde_json::to_value(report).unwrap();
            assert_eq!(answer["solver"], solver.as_str());
            assert!((answer["cost"].as_f64().unwrap() - 35.).abs() < 1e-6);
        }
        let approximate = raw.replace("\"exact\"", "\"approximate\"");
        let error = evaluate_activity_catalog(
            &state,
            "standalone".into(),
            approximate,
            ActivityRequest::ColumnGeneration {
                allow_approximate: false,
            },
            "catalog".into(),
        )
        .await
        .unwrap_err();
        assert!(error.contains("approximation-not-authorized"), "{error}");
        assert!(state.analyses.lock().unwrap().active.is_empty());
        let runtime = state.runtime.lock().unwrap();
        assert_eq!(
            runtime.state().read_snapshot().export_document(),
            before.export_document()
        );
        assert_eq!(runtime.state().revision(), before.revision());
    }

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

    #[tokio::test]
    async fn standalone_parameter_changes_are_a_preview_only_and_require_fresh_consent() {
        use crate::activities::editor::Change;
        let state = AppState::default();
        let before = state.runtime.lock().unwrap().state().read_snapshot();
        let source = include_str!("../../../metatorio-foundry/fixtures/brass.json");
        let change = |amount: &str| Change {
            id: "capacity/mill".into(),
            value: amount.into(),
        };
        let edit = |changes| {
            configure_activity(
                &state,
                "demo".into(),
                "foundry".into(),
                source.into(),
                changes,
            )
        };
        let describe = edit(vec![]).await.unwrap();
        assert!(describe.document.is_none() && describe.preview.is_none());
        let busy = Running::begin(&state, "demo").unwrap();
        assert!(edit(vec![change("750")]).await.is_err());
        drop(busy);
        assert!(edit(vec![change("750"), change("1500")]).await.is_err());
        let result = edit(vec![change("750")]).await.unwrap();
        let json = result.document.unwrap();
        let run = |request| {
            evaluate_activity_catalog(
                &state,
                "demo".into(),
                json.clone(),
                request,
                "foundry".into(),
            )
        };
        assert_eq!(
            serde_json::to_value(result.preview.unwrap()).unwrap(),
            serde_json::to_value(run(ActivityRequest::Preview).await.unwrap()).unwrap()
        );
        let full = |allow_approximate| ActivityRequest::Full {
            solver: None,
            allow_approximate,
        };
        let err = run(full(false)).await.unwrap_err();
        assert!(err.contains("approximation-not-authorized"), "{err}");
        let solved = serde_json::to_value(run(full(true)).await.unwrap()).unwrap();
        assert!((solved["cost"].as_f64().unwrap() - 750.).abs() < 1e-5);
        let exported: serde_json::Value =
            serde_json::from_str(solved["export"]["json"].as_str().unwrap()).unwrap();
        assert_eq!(exported["cost"], solved["cost"]);
        assert_eq!(exported["stress"][0]["network"]["capacity"], 750.);
        let runtime = state.runtime.lock().unwrap();
        assert_eq!(
            before.export_document(),
            runtime.state().read_snapshot().export_document()
        );
        assert!(!runtime.state().history_status().can_undo);
    }
}
