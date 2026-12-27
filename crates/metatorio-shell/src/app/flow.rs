//! Independent per-mechanism coefficients. A batch shares its environment,
//! never its expansion: two rows may require different interpolation ends.
use super::{AppState, ensure_context_for_project_offlock, with_runtime};
use crate::host::Host;
use metatorio_core::{Accessibility, Context, DualVar, Location};
use metatorio_runtime::{
    FactoryId, MechanicEntry, MechanicId, ProjectId, ProjectSnapshot, SolveSnapshot, UniverseId,
    UniverseMechanicEntry, document::FactorySettings, solve::SnapshotTask, state::read::ReadScope,
    universe,
};
use metatorio_runtime::{InputVersion, analysis::AnalysisScope, validate};
use std::sync::Arc;

#[cfg(test)]
mod tests;

/// Maximum number of rows a single preview request can materialize.
pub const MECHANIC_FLOW_BATCH_LIMIT: usize = 512;

/// Positional results. A missing, moved or incompatible row is unavailable
/// (None). Other rows remain usable. Some(empty) is a valid expansion.
pub type MechanicFlowBatch = Vec<Option<Vec<(DualVar, f64)>>>;
/// Same positional contract. A valid located row may itself report a
/// diagnostic and/or solar balance, just as in the full universe preview.
pub type UniversePreviewBatch = Vec<Option<universe::UniversePreviewEntry>>;
type RowPreview = Result<Vec<(DualVar, f64)>, String>;

/// The caller supplies positions from one document and checks that the
/// document is still current before displaying the asynchronous result.
pub async fn mechanic_flow_batch(
    host: &Arc<dyn Host>,
    project: ProjectId,
    factory: FactoryId,
    revision: u64,
    rows: Vec<(usize, MechanicId)>,
) -> Result<MechanicFlowBatch, String> {
    let task = page_task(host.state(), project, factory.into(), revision, &rows).await?;
    let results = preview(
        host.state(),
        task,
        move |scope| {
            let settings = scope.factory_settings().ok_or("工厂不存在")?.clone();
            let entries = select_page(scope, rows, |i| scope.factory_entry(i));
            Ok((settings, entries))
        },
        |(settings, entries), inputs, accessibility| {
            expand_rows(
                inputs,
                &settings,
                accessibility,
                entries.iter().map(Option::as_ref),
            )
        },
    )
    .await?;
    Ok(results.into_iter().map(Result::ok).collect())
}

pub async fn universe_preview_batch(
    host: &Arc<dyn Host>,
    project: ProjectId,
    universe: UniverseId,
    revision: u64,
    rows: Vec<(usize, MechanicId)>,
) -> Result<UniversePreviewBatch, String> {
    let task = page_task(host.state(), project, universe.into(), revision, &rows).await?;
    preview(
        host.state(),
        task,
        move |scope| Ok(select_page(scope, rows, |i| scope.universe_entry(i))),
        |entries, inputs, accessibility| {
            let base = inputs.base_game_state(accessibility);
            let mut page = universe::PreviewRows::new(
                &inputs.store,
                &base,
                &inputs.selected.settings.orbital_transport_costs,
            );
            entries
                .iter()
                .map(|e| e.as_ref().map(|entry| page.row(entry)))
                .collect()
        },
    )
    .await
}

/// A source picker needs the referenced sites, not a simulation of every
/// machine. Release the World before resolving which sites are accessible.
pub async fn universe_sources(
    host: &Arc<dyn Host>,
    project: ProjectId,
    universe: UniverseId,
    revision: u64,
) -> Result<Vec<metatorio_core::LocatedDualVar>, String> {
    let task = flow_task(host.state(), project, universe, Some(revision)).await?;
    preview(
        host.state(),
        task,
        |scope| {
            scope
                .universe_sites()
                .ok_or_else(|| "宇宙工厂不存在".into())
        },
        |sites, inputs, accessibility| sites.sources(&inputs.store, accessibility),
    )
    .await
}

fn select_page<R>(
    scope: ReadScope<'_>,
    rows: Vec<(usize, MechanicId)>,
    read: impl Fn(usize) -> Option<R>,
) -> Vec<Option<R>> {
    rows.into_iter()
        .map(|(index, id)| {
            if scope.row_id(index) == Some(id) {
                read(index)
            } else {
                None
            }
        })
        .collect()
}

async fn page_task(
    state: &AppState,
    project: ProjectId,
    scope: AnalysisScope,
    revision: u64,
    rows: &[(usize, MechanicId)],
) -> Result<SnapshotTask<ProjectSnapshot>, String> {
    if rows.len() > MECHANIC_FLOW_BATCH_LIMIT {
        return Err(format!("单次机制流预览最多 {MECHANIC_FLOW_BATCH_LIMIT} 行"));
    }
    flow_task(state, project, scope, Some(revision)).await
}

pub(super) async fn flow_task(
    state: &AppState,
    project: ProjectId,
    scope: impl Into<AnalysisScope>,
    revision: Option<u64>,
) -> Result<SnapshotTask<ProjectSnapshot>, String> {
    ensure_context_for_project_offlock(state, project).await?;
    with_runtime(state, |runtime| {
        if revision.is_some_and(|base| runtime.state().revision != base) {
            return Err("机制流预览的工程版本已过期".into());
        }
        runtime
            .settings_task(project, Some(scope.into()))
            .map_err(|e| e.to_string())
    })
}

/// Pin the table and prototypes together, including for a cold project.
/// These queries need only the environment. Resolving the task would
/// initialize a production graph and project settings for no benefit.
pub(super) async fn read_factory_environment<T: Send + 'static>(
    state: &AppState,
    project: ProjectId,
    factory: FactoryId,
    read: impl FnOnce(
        &metatorio_data::store::PrototypeStore,
        &FactorySettings,
        ReadScope<'_>,
    ) -> Result<T, String>
    + Send
    + 'static,
) -> Result<T, String> {
    let task = flow_task(state, project, factory, None).await?;
    tokio::task::spawn_blocking(move || {
        let scope = task.scope().ok_or("工厂不存在")?;
        let settings = scope.factory_settings().ok_or("工厂不存在")?;
        read(task.store(), settings, scope)
    })
    .await
    .map_err(|error| error.to_string())?
}

pub(super) async fn mechanic_flow_for(
    state: &AppState,
    project: ProjectId,
    factory: FactoryId,
    mechanic: MechanicId,
) -> Result<Vec<(DualVar, f64)>, String> {
    let task = flow_task(state, project, factory, None).await?;
    let index = task
        .scope()
        .and_then(|scope| scope.index(mechanic))
        .ok_or("机制不存在")?;
    Ok(factory_row_preview(state, task, index).await?.1)
}

/// Return configuration and expansion together. Both come from the task's
/// original World and catalog even if a new document has since been opened.
pub(crate) async fn factory_row_preview(
    state: &AppState,
    task: SnapshotTask<ProjectSnapshot>,
    index: usize,
) -> Result<(MechanicEntry, Vec<(DualVar, f64)>), String> {
    preview(
        state,
        task,
        move |scope| {
            Ok((
                scope.factory_settings().ok_or("工厂不存在")?.clone(),
                scope.factory_entry(index).ok_or("机制不存在")?,
            ))
        },
        |(settings, entry), inputs, accessibility| {
            let game = inputs.factory_game_state(&settings, accessibility);
            let flows = expand_entry(&Context::new(&inputs.store, &game), &entry)?;
            Ok((entry, flows))
        },
    )
    .await?
}

/// A located row also reports solar balance and per-row expansion errors.
pub(crate) async fn universe_row_preview(
    state: &AppState,
    task: SnapshotTask<ProjectSnapshot>,
    index: usize,
) -> Result<(UniverseMechanicEntry, universe::UniversePreviewEntry), String> {
    preview(
        state,
        task,
        move |scope| {
            scope
                .universe_entry(index)
                .ok_or_else(|| "机制不存在".into())
        },
        |entry, inputs, accessibility| {
            let game = inputs.base_game_state(accessibility);
            let preview = universe::preview_universe_entry(
                &inputs.store,
                &game,
                &entry,
                &inputs.selected.settings.orbital_transport_costs,
            );
            (entry, preview)
        },
    )
    .await
}

/// One column of the physical expansion, before solver-only auxiliary
/// variables. A location is present for every flow of a universe column.
pub type MechanicColumn = Vec<(Option<Location>, DualVar, f64)>;

/// Preserve each column separately. Displaying the sum of two fluid
/// endpoints as one machine's throughput would double-count its capacity.
/// Capture only the selected configuration from the already loaded game.
pub async fn mechanic_columns(
    host: &Arc<dyn Host>,
    project: ProjectId,
    scope: AnalysisScope,
    version: InputVersion,
    index: usize,
    id: MechanicId,
) -> Result<Vec<MechanicColumn>, String> {
    enum Selected {
        Local(FactorySettings, MechanicEntry),
        Located(UniverseMechanicEntry),
    }
    let state = host.state();
    let stale = "机制或游戏数据已更改，请重新选择";
    let task = with_runtime(state, |r| {
        if r.input_version() != version {
            return Err(stale.into());
        }
        r.settings_task(project, Some(scope))
            .map_err(|e| e.to_string())
    })?;
    preview(
        state,
        task,
        move |rows| {
            if rows.row_id(index) != Some(id) {
                return Err(stale.into());
            }
            Ok(match scope {
                AnalysisScope::Factory(_) => Selected::Local(
                    rows.factory_settings().ok_or(stale)?.clone(),
                    rows.factory_entry(index).ok_or(stale)?,
                ),
                AnalysisScope::Universe(_) => {
                    Selected::Located(rows.universe_entry(index).ok_or(stale)?)
                }
            })
        },
        move |selected, inputs, accessibility| match selected {
            Selected::Local(settings, entry) => {
                let game = inputs.factory_game_state(&settings, accessibility);
                let ctx = Context::new(&inputs.store, &game);
                Ok(variables(&ctx, &entry)?
                    .map(|flow| flow.into_iter().map(|(k, v)| (None, k, v)).collect())
                    .collect())
            }
            Selected::Located(entry) => {
                let game = inputs.base_game_state(accessibility);
                let variants = universe::expand_universe_entry(
                    &inputs.store,
                    &game,
                    &entry,
                    &inputs.selected.settings.orbital_transport_costs,
                )?;
                Ok(variants
                    .into_iter()
                    .map(|(flow, _)| {
                        flow.into_iter()
                            .map(|(k, v)| (Some(k.location), k.flow, v))
                            .collect()
                    })
                    .collect())
            }
        },
    )
    .await?
}

pub(super) async fn preview<S, T: Send + 'static>(
    state: &AppState,
    task: SnapshotTask<ProjectSnapshot>,
    select: impl FnOnce(ReadScope<'_>) -> Result<S, String> + Send + 'static,
    expand: impl FnOnce(S, &ProjectSnapshot, &Accessibility) -> T + Send + 'static,
) -> Result<T, String> {
    let (inputs, accessibility, flows) = tokio::task::spawn_blocking(move || {
        let selected = select(task.scope().ok_or("工厂不存在")?)?;
        let inputs = task.resolve().map_err(|e| e.to_string())?;
        let accessibility = inputs.resolve_accessibility();
        let flows = expand(selected, &inputs, &accessibility);
        Ok::<_, String>((inputs, accessibility, flows))
    })
    .await
    .map_err(|error| error.to_string())??;
    if !inputs.has_cached_accessibility() {
        with_runtime(state, |runtime| {
            runtime.cache_accessibility_if_current(&inputs, accessibility);
            Ok(())
        })?;
    }
    Ok(flows)
}

/// For callers already holding a full solve snapshot.
pub fn mechanic_flow_from_snapshot(
    snapshot: &SolveSnapshot,
    mechanic: MechanicId,
) -> Result<Vec<(DualVar, f64)>, String> {
    let factory = &snapshot.factory_doc;
    let entry = factory
        .mechanics
        .iter()
        .find(|row| row.id == mechanic)
        .ok_or("机制不存在")?;
    let accessibility = snapshot.resolve_accessibility();
    let game = snapshot.game_state(&accessibility);
    expand_entry(&Context::new(&snapshot.store, &game), entry)
}

fn expand_rows<'a>(
    inputs: &ProjectSnapshot,
    settings: &FactorySettings,
    accessibility: &Accessibility,
    rows: impl Iterator<Item = Option<&'a MechanicEntry>>,
) -> Vec<RowPreview> {
    let game = inputs.factory_game_state(settings, accessibility);
    let context = Context::new(&inputs.store, &game);
    rows.map(|row| expand_entry(&context, row.ok_or("机制不存在")?))
        .collect()
}

fn variables(
    context: &Context<'_>,
    entry: &MechanicEntry,
) -> Result<impl Iterator<Item = metatorio_core::prim_var::Flow>, String> {
    validate::configured_machine(context.prototype, entry.id, &entry.mechanic)
        .map_err(|e| e.to_string())?;
    Ok(
        metatorio_core::expand::expand([(entry.id, &entry.mechanic)], context)
            .variables
            .into_iter()
            .map(|v| v.flow),
    )
}

fn expand_entry(context: &Context<'_>, entry: &MechanicEntry) -> RowPreview {
    // Preserve single-row semantics, including both ends of fluid interpolation.
    let mut flow: metatorio_core::prim_var::Flow = Default::default();
    for variable in variables(context, entry)? {
        for (key, value) in variable {
            *flow.entry(key).or_insert(0.0) += value;
        }
    }
    Ok(flow.into_iter().filter(|(_, v)| v.abs() > 1e-12).collect())
}
