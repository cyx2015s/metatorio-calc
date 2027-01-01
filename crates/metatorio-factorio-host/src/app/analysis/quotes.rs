//! Windowed queries share one price basis and candidate ordering.
use super::*;
use metatorio_runtime::ProjectId;
use metatorio_runtime::analysis::{AnalysisQuery, AnalysisScope, RecipeQuotes};

/// Controls the first IPC response, never which configurations are indexed.
pub(super) const INITIAL_ROWS: usize = 4096;
/// IPC has to hold both the native response and its JSON while delivering
/// it. A deliberate "read all" must not allocate an entire 70M-row table.
/// Meter expanded rows incrementally, independent of the number of slots.
struct WireBudget(usize);

impl std::io::Write for WireBudget {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        self.0 = self
            .0
            .checked_sub(bytes.len())
            .ok_or_else(|| std::io::Error::other("quote response exceeds the IPC byte budget"))?;
        Ok(bytes.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

impl WireBudget {
    fn admit(
        &mut self,
        rows: &[metatorio_runtime::analysis::RecipePrice],
    ) -> Result<(), metatorio_runtime::RuntimeError> {
        serde_json::to_writer(self, rows).map_err(|_| metatorio_runtime::RuntimeError::InvalidOperation(
            "一次读取的配方明细超过 64 MiB，请分窗读取或按配方 ID 收窄范围。已加载的报价仍可用。"
        ))
    }
}

/// A physical ID is stable only within one query. Different modes can
/// change both the optimum and the positions of non-recipe columns.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum PriceMode {
    Additional,
    Candidates,
}

impl PriceMode {
    pub(crate) fn for_request(request: &AnalysisRequest) -> Option<Self> {
        match (&request.query, request.candidates) {
            (AnalysisQuery::RecipeQuotes, false) => Some(Self::Additional),
            (AnalysisQuery::RecipeLoss, true) => Some(Self::Candidates),
            _ => None,
        }
    }

    pub(super) fn open(
        self,
        snapshot: AnalysisSnapshot,
        progress: impl FnMut(usize, usize),
    ) -> Result<RecipeQuotes, String> {
        match self {
            Self::Additional => snapshot.recipe_quotes(progress),
            Self::Candidates => snapshot.candidate_recipe_prices(progress),
        }
        .map_err(|e| e.to_string())
    }
}

type Owner = (ProjectId, AnalysisScope, PriceMode);

pub(super) struct Book {
    window: usize,
    owner: Owner,
    quotes: RecipeQuotes,
}

pub(crate) enum Read {
    /// Preserve the original wire shape and release the index for small reports.
    First(AnalysisRequest),
    /// An existing handle is required. No implicit fresh optimum on eviction.
    Next,
    /// The same MCP run id can be paged or filtered again.
    #[cfg(feature = "mcp")]
    Tool {
        request: AnalysisRequest,
        resume: bool,
    },
}

pub(crate) async fn read_quotes(
    host: &Arc<dyn FactorioHost>,
    run_id: String,
    read: Read,
    offset: usize,
    limit: Option<usize>,
    recipe: Option<String>,
) -> Result<AnalysisReport, String> {
    if limit == Some(0) || (limit.is_none() && offset != 0) {
        return Err("报价窗口长度必须为正，完整读取必须从第 0 项开始".into());
    }
    let state = host.state();
    let initial = matches!(read, Read::First(_));
    let desktop = match &read {
        #[cfg(feature = "mcp")]
        Read::Tool { .. } => false,
        _ => true,
    };
    let resume = match &read {
        Read::Next => true,
        #[cfg(feature = "mcp")]
        Read::Tool { resume, .. } => *resume,
        Read::First(_) => false,
    };
    let (running, cached) = if initial {
        (state.tasks().begin(&run_id)?, None)
    } else {
        state.tasks().resume::<Book>(&run_id)?
    };
    let owner = match read {
        Read::Next => None,
        Read::First(request) => {
            let mode = PriceMode::for_request(&request).ok_or("本次分析不产生候选报价窗口")?;
            Some((request.project, request.scope, mode))
        }
        #[cfg(feature = "mcp")]
        Read::Tool { request, .. } => {
            let mode = PriceMode::for_request(&request).ok_or("本次分析不产生候选报价窗口")?;
            Some((request.project, request.scope, mode))
        }
    };
    let source = if let Some(book) = cached {
        if owner.is_some_and(|expected| expected != book.owner) {
            return Err("报价任务属于另一个工厂或采用了不同的定价方式，请使用新的任务标识".into());
        }
        let current = with_runtime(state, |r| Ok(book.quotes.page_check(r)))?;
        if !current() {
            return Err("报价所用的工厂或游戏数据已变化，请重新分析".into());
        }
        Source::Cached(book)
    } else {
        let Some((project, scope, mode)) = owner.filter(|_| !resume) else {
            return Err("报价已释放，请重新分析".into());
        };
        ensure_context_for_project_offlock(state, project).await?;
        let snapshot = with_runtime(state, |r| {
            r.analysis_task(project, scope).map_err(|e| e.to_string())
        })?;
        Source::Start((project, scope, mode), Box::new(snapshot))
    };
    let worker = host.clone();
    let token = running.token().clone();
    let id = run_id.clone();
    let (book, mut report, created) = tokio::task::spawn_blocking(move || {
        token.scope(|| {
            let created = matches!(source, Source::Start(..));
            let book = match source {
                Source::Cached(existing) => existing,
                Source::Start(owner, task) => {
                    let snapshot = task.resolve().map_err(|e| e.to_string())?;
                    let quotes = owner.2.open(snapshot, |step, budget| {
                        emit(
                            &worker,
                            "analysis-progress",
                            crate::events::AnalysisProgress {
                                run_id: id.clone(),
                                step,
                                budget,
                            },
                        )
                    })?;
                    let window = INITIAL_ROWS.min(quotes.suggested_rows(32 * 1024 * 1024));
                    Arc::new(Book {
                        owner,
                        quotes,
                        window,
                    })
                }
            };
            let count = if initial {
                book.window
            } else {
                limit.unwrap_or(usize::MAX)
            };
            let mut bytes = WireBudget(64 * 1024 * 1024);
            let report = book
                .quotes
                .try_page(offset, count, recipe.as_deref(), |rows| {
                    // Normal-sized windows use the memory hint. Explicit bulk
                    // reads pay for an exact byte count before publication.
                    if count > book.window {
                        bytes.admit(rows)
                    } else {
                        Ok(())
                    }
                })
                .map_err(|e| e.to_string())?;
            Ok::<_, String>((book, report, created))
        })
    })
    .await
    .map_err(|e| format!("报价线程异常：{e}"))??;
    let AnalysisResult::RecipeLoss(prices) = &mut report.result else {
        unreachable!()
    };
    let window = prices.quote_window.as_mut().expect("windowed prices");
    if desktop {
        // JS clients represent document IDs and offsets as numbers.
        let exact = 9_007_199_254_740_991u64;
        if window.total as u64 > exact || prices.recipes.iter().any(|r| r.id.0 > exact) {
            return Err("报价编号超出界面能精确表示的范围，请改用原生接口查询".into());
        }
    }
    if limit.is_none() {
        window.limit = book.window;
    }
    let complete = initial && window.total == prices.recipes.len();
    if complete {
        prices.quote_window = None;
    }
    let current = with_runtime(state, |r| Ok(book.quotes.page_check(r)))?;
    if !current() {
        return Err("报价所用的工厂或游戏数据已变化，请重新分析".into());
    }
    running.check()?;
    if !complete && created {
        running.retain(book, 4)?;
    }
    Ok(report)
}

enum Source {
    Cached(Arc<Book>),
    Start(
        Owner,
        Box<metatorio_runtime::solve::SnapshotTask<AnalysisSnapshot>>,
    ),
}

pub async fn recipe_quote_window(
    host: &Arc<dyn FactorioHost>,
    run_id: String,
    offset: usize,
    limit: Option<usize>,
    recipe: Option<String>,
) -> Result<AnalysisReport, String> {
    read_quotes(host, run_id, Read::Next, offset, limit, recipe).await
}

#[test]
fn charge_the_json_bytes_of_each_batch_before_joining_the_response() {
    // The wire format of each empty batch is [].
    let mut limit = WireBudget(4);
    limit.admit(&[]).unwrap();
    limit.admit(&[]).unwrap();
    assert_eq!(limit.0, 0);
    assert!(limit.admit(&[]).is_err());
}
