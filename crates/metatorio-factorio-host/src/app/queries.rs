use super::*;

pub use metatorio_runtime::factorio::network::{
    FactoryClusterMember, FactoryClusterReport, FactoryClusterZone,
};

#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Clone, Serialize)]
pub struct FactoryClusterAnalysis {
    pub provider: String,
    pub edit_guard: metatorio_runtime::EditGuard,
    pub report: FactoryClusterReport,
}

pub async fn analyze_factory_clusters(
    host: &Arc<dyn FactorioHost>,
    project: ProjectId,
    factory: FactoryId,
    provider: Option<String>,
    expected: Option<metatorio_runtime::EditGuard>,
) -> Result<FactoryClusterAnalysis, String> {
    let state = host.state();
    ensure_context_for_project_offlock(state, project).await?;
    let stale = || "工程、游戏数据或分区算法已变化，请重新分析".to_string();
    let (task, guard) = with_runtime(state, |runtime| {
        let guard = runtime.edit_guard(project).map_err(|e| e.to_string())?;
        if expected.is_some_and(|expected| expected != guard) {
            return Err(stale());
        }
        let task = runtime
            .factory_task(project, factory)
            .map_err(|e| e.to_string())?;
        Ok((task, guard))
    })?;
    let (snapshot, provider, report) = tokio::task::spawn_blocking(move || {
        let snapshot = task.resolve().map_err(|e| e.to_string())?;
        let (provider, report) =
            metatorio_runtime::factorio::network::Network::analyze(&snapshot, provider.as_deref())?;
        Ok::<_, String>((snapshot, provider, report))
    })
    .await
    .map_err(|e| format!("聚类分析线程异常: {e}"))??;
    with_runtime(state, |runtime| {
        if runtime.edit_guard(project).as_ref().ok() != Some(&guard) {
            return Err(stale());
        }
        runtime.cache_accessibility_if_current(&snapshot);
        Ok(())
    })?;
    Ok(FactoryClusterAnalysis {
        provider,
        edit_guard: guard,
        report,
    })
}

/// Let the solve check cancellation before touching its cold graph.
/// Publish only a successful job's own reachability under the original guard.
pub(super) fn with_snapshot_accessibility<R, E>(
    host: &dyn FactorioHost,
    snapshot: &metatorio_runtime::ProjectSnapshot,
    compute: impl FnOnce() -> Result<R, E>,
) -> Result<R, E> {
    let result = compute()?;
    cache_snapshot_accessibility(host, snapshot);
    Ok(result)
}

pub(super) fn cache_snapshot_accessibility(
    host: &dyn FactorioHost,
    snapshot: &metatorio_runtime::ProjectSnapshot,
) {
    if let Ok(runtime) = host.state().runtime.lock() {
        runtime.cache_accessibility_if_current(snapshot);
    }
}

/// 项目级只读查询在阻塞任务汇合后同样按代次回填可达性缓存。
pub(super) async fn read_project_accessibility<R: Send + 'static>(
    host: &Arc<dyn FactorioHost>,
    project: ProjectId,
    target: Option<metatorio_runtime::analysis::AnalysisScope>,
    compute: impl FnOnce(&metatorio_runtime::ProjectSnapshot) -> R + Send + 'static,
) -> Result<R, String> {
    ensure_context_for_project_offlock(host.state(), project).await?;
    let task = with_runtime(host.state(), |runtime| {
        runtime
            .settings_task(project, target)
            .map_err(|error| error.to_string())
    })?;
    let (snapshot, result) = tokio::task::spawn_blocking(move || {
        let snapshot = task.resolve().map_err(|e| e.to_string())?;
        let result = compute(&snapshot);
        Ok::<_, String>((snapshot, result))
    })
    .await
    .map_err(|error| error.to_string())??;
    cache_snapshot_accessibility(host.as_ref(), &snapshot);
    Ok(result)
}

/// Direct reads and broadcasts carry the session of the numerical frame.
/// A new workspace can have identical project, revision and input numbers.
pub async fn solve_offlock(
    host: &Arc<dyn FactorioHost>,
    state: &FactorioEditor,
    project: ProjectId,
    target: AnalysisScope,
) -> Result<crate::events::SolutionEvent<ScopedSolution>, String> {
    let (result, origin) = solve_tracked(host, state, project, target, &mut None).await?;
    Ok(crate::events::SolutionEvent {
        session: origin.workspace.wire_session(),
        result,
    })
}

pub(crate) async fn solve_tracked(
    host: &Arc<dyn FactorioHost>,
    state: &FactorioEditor,
    project: ProjectId,
    target: AnalysisScope,
    origin: &mut Option<SolveOrigin>,
) -> Result<(ScopedSolution, SolveOrigin), String> {
    // The first reader may find the bound catalog only on disk.
    ensure_context_for_project_offlock(state, project).await?;
    let compute_host = host.clone();
    let (solution, revision) = state
        .solve_jobs
        .run_numeric(
            (project, target),
            || {
                with_runtime(state, |runtime| {
                    *origin = Some(SolveOrigin::read(runtime, project, target));
                    runtime
                        .calculation(project, target)
                        .map_err(|e| e.to_string())
                })
            },
            move |snapshot| {
                with_snapshot_accessibility(compute_host.as_ref(), snapshot, || {
                    snapshot.solve().map_err(|error| error.to_string())
                })
            },
        )
        .await?;
    let read = SolveOrigin::validated(*origin, revision, solution.report.context_generation)?;
    Ok((solution.at_revision(revision), read))
}

pub async fn catalog_index(
    host: &Arc<dyn FactorioHost>,
    context_id: String,
) -> Result<PublishedCatalog, String> {
    catalog::desktop(host.state(), &context_id).await
}

pub use metatorio_runtime::prototype::EditorFacts;
#[cfg(feature = "mcp")]
pub(crate) use metatorio_runtime::prototype::fluid_temperature_range;

/// Editing is independent of the display plugin. This path needs neither
/// locale data nor a full prototype inspection or a solved factory.
pub async fn editor_facts(
    state: &FactorioEditor,
    context_id: String,
    kind: metatorio_runtime::prototype::EditorTarget,
    name: String,
) -> Result<Option<EditorFacts>, String> {
    if context_id.is_empty() {
        return Ok(None);
    }
    let store = context_store_arc(state, &context_id).await?;
    Ok(kind.facts(&store, &name))
}

pub fn prototype_detail(
    state: &FactorioEditor,
    context_id: String,
    kind: String,
    name: String,
    provider: Option<&str>,
) -> Result<Option<PrototypeDetail>, String> {
    let plugins = state.games()?;
    let browser = plugins.select::<Browser>(provider)?;
    if context_id.is_empty() {
        return Ok(None);
    }
    let pinned = with_loaded_context(state, &context_id, |runtime| {
        runtime
            .context_arc_by_id(&context_id)
            .ok_or_else(|| "上下文未载入".into())
    })?;
    let catalog = catalog::Slot::for_store(state, &context_id, &pinned)?;
    let locale = catalog.locale(state)?;
    (browser.provider)(Prototype {
        store: &pinned,
        locale,
        kind: &kind,
        name: &name,
    })
}

/// Inspect enabled machine configurations without solving or editing.
pub async fn machine_review(
    state: &FactorioEditor,
    project: ProjectId,
    target: metatorio_runtime::analysis::AnalysisScope,
) -> Result<metatorio_runtime::MachineReview, String> {
    ensure_context_for_project_offlock(state, project).await?;
    let snapshot = with_runtime(state, |r| {
        r.machine_review_snapshot(project, target)
            .map_err(|e| e.to_string())
    })?;
    tokio::task::spawn_blocking(move || snapshot.inspect())
        .await
        .map_err(|e| e.to_string())?
        .map_err(|e| e.to_string())
}

/// A read for the settings panel. Never mix a fresh derived limit with
/// stale form fields, even when the project kept the same numeric IDs.
pub async fn effective_quality_limit(
    host: &Arc<dyn FactorioHost>,
    expected: metatorio_runtime::EditGuard,
    target: Option<metatorio_runtime::analysis::AnalysisScope>,
) -> Result<Option<String>, String> {
    let project = expected.project;
    let check = |r: &Runtime| -> Result<(), String> {
        if expected.session.is_empty()
            || r.edit_guard(project).map_err(|e| e.to_string())? != expected
        {
            return Err("项目或游戏数据已更改，请刷新设置".into());
        }
        Ok(())
    };
    let task = with_runtime(host.state(), |r| {
        check(r)?;
        Ok(r.quality_limit_task(project, target))
    })?;
    let result = tokio::task::spawn_blocking(task)
        .await
        .map_err(|e| e.to_string())?;
    // A waiting worker must not publish an earlier catalog under a new guard.
    with_runtime(host.state(), |r| {
        check(r)?;
        result.map_err(|e| e.to_string())
    })
}

pub async fn accessibility(
    host: &Arc<dyn FactorioHost>,
    project: ProjectId,
    target: Option<metatorio_runtime::analysis::AnalysisScope>,
) -> Result<std::collections::BTreeMap<String, Vec<String>>, String> {
    read_project_accessibility(host, project, target, |snapshot| {
        let access = snapshot.resolve_accessibility();
        // A missing group has no graph rule. An empty group has rules but
        // no reachable member. Neither contracts nor power are prototypes.
        let mut groups = std::collections::BTreeMap::<&str, Vec<String>>::new();
        for (id, group, name) in access.declared_prototypes() {
            let visible = groups.entry(group.key()).or_default();
            if access.contains_entity(id) {
                visible.push(name.to_owned());
            }
        }
        groups
            .into_iter()
            .map(|(group, names)| (group.to_owned(), names))
            .collect()
    })
    .await
}

pub async fn milestones_ordered(
    host: &Arc<dyn FactorioHost>,
    project: ProjectId,
    target: Option<metatorio_runtime::analysis::AnalysisScope>,
) -> Result<Vec<metatorio_runtime::Milestone>, String> {
    let state = host.state();
    ensure_context_for_project_offlock(state, project).await?;
    let task = with_runtime(state, |runtime| {
        runtime
            .settings_task(project, target)
            .map_err(|e| e.to_string())
    })?;
    tokio::task::spawn_blocking(move || {
        let snapshot = task.resolve().map_err(|e| e.to_string())?;
        Ok(metatorio_runtime::ordered_milestones(&snapshot))
    })
    .await
    .map_err(|error| error.to_string())?
}

pub async fn productivity(
    host: &Arc<dyn FactorioHost>,
    project: ProjectId,
    target: Option<metatorio_runtime::analysis::AnalysisScope>,
) -> Result<metatorio_runtime::ProductivityView, String> {
    read_project_accessibility(host, project, target, metatorio_runtime::productivity_view).await
}
