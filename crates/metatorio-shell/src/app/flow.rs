//! Independent per-mechanism coefficients. A batch shares its environment,
//! never its expansion: two rows may require different interpolation ends.
use super::{AppState, ensure_context_for_project_offlock, with_runtime};
use crate::host::Host;
use metatorio_core::{Accessibility, Context, DualVar, Location};
use metatorio_runtime::{
    FactoryId, MechanicEntry, MechanicId, ProjectId, ProjectSnapshot, SolveSnapshot,
    document::FactorySettings,
    solve::SnapshotTask,
    state::read::{ReadScope, ReadSnapshot},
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
    if rows.len() > MECHANIC_FLOW_BATCH_LIMIT {
        return Err(format!("单次机制流预览最多 {MECHANIC_FLOW_BATCH_LIMIT} 行"));
    }
    let results = read_flows(
        host.state(),
        project,
        factory,
        Some(revision),
        move |scope| {
            rows.into_iter()
                .map(|(index, id)| scope.factory_entry(index).filter(|entry| entry.id == id))
                .collect()
        },
    )
    .await?;
    Ok(results.into_iter().map(Result::ok).collect())
}

/// Shared by the single-row desktop command and MCP get_planning_state.
pub(crate) async fn mechanic_flow_for(
    state: &AppState,
    project: ProjectId,
    factory: FactoryId,
    mechanic: MechanicId,
) -> Result<Vec<(DualVar, f64)>, String> {
    read_flows(state, project, factory, None, move |scope| {
        vec![
            scope
                .index(mechanic)
                .and_then(|index| scope.factory_entry(index)),
        ]
    })
    .await?
    .pop()
    .ok_or("机制不存在")?
}

async fn read_flows(
    state: &AppState,
    project: ProjectId,
    factory: FactoryId,
    revision: Option<u64>,
    select: impl FnOnce(ReadScope<'_>) -> Vec<Option<MechanicEntry>> + Send + 'static,
) -> Result<Vec<RowPreview>, String> {
    ensure_context_for_project_offlock(state, project).await?;
    // Check the version and capture both settings and selected rows in
    // one read. In particular, never clone a whole factory per page.
    let target = AnalysisScope::Factory(factory);
    let task = with_runtime(state, |runtime| {
        if revision.is_some_and(|base| runtime.state.revision != base) {
            return Err("机制流预览的工程版本已过期".into());
        }
        runtime
            .settings_task(project, Some(target))
            .map_err(|e| e.to_string())
    })?;
    preview(
        state,
        task,
        move |view| {
            let scope = view.scope(project, target).ok_or("工厂不存在")?;
            let settings = scope.factory_settings().ok_or("工厂不存在")?.clone();
            Ok((settings, select(scope)))
        },
        move |(settings, entries), inputs, accessibility| {
            expand_rows(
                inputs,
                &settings,
                accessibility,
                entries.iter().map(Option::as_ref),
            )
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
        Located(metatorio_core::LocatedMechanic),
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
        move |view| {
            let rows = view.scope(project, scope).ok_or(stale)?;
            if rows.row_id(index) != Some(id) {
                return Err(stale.into());
            }
            Ok(match scope {
                AnalysisScope::Factory(_) => Selected::Local(
                    rows.factory_settings().ok_or(stale)?.clone(),
                    rows.factory_entry(index).ok_or(stale)?,
                ),
                AnalysisScope::Universe(_) => {
                    Selected::Located(rows.universe_entry(index).ok_or(stale)?.mechanic)
                }
            })
        },
        move |selected, inputs, accessibility| match selected {
            Selected::Local(settings, entry) => {
                let game = game_state(inputs, &settings, accessibility);
                let ctx = Context::new(&inputs.store, &game);
                Ok(variables(&ctx, &entry)?
                    .map(|flow| flow.into_iter().map(|(k, v)| (None, k, v)).collect())
                    .collect())
            }
            Selected::Located(mechanic) => {
                if let metatorio_core::LocatedMechanic::Local(local) = &mechanic {
                    validate::configured_machine(&inputs.store, id, &local.mechanic)
                        .map_err(|e| e.to_string())?;
                }
                let game = metatorio_runtime::solve::make_game_state_with_accessibility(
                    &inputs.store,
                    &inputs.project_doc,
                    accessibility,
                );
                let variants = metatorio_runtime::universe::expand_located_mechanic_with_costs(
                    &inputs.store,
                    &game,
                    &mechanic,
                    &inputs.project_doc.settings.orbital_transport_costs,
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

async fn preview<S, T: Send + 'static>(
    state: &AppState,
    task: SnapshotTask<ProjectSnapshot>,
    select: impl FnOnce(&ReadSnapshot) -> Result<S, String> + Send + 'static,
    expand: impl FnOnce(S, &ProjectSnapshot, &Accessibility) -> T + Send + 'static,
) -> Result<T, String> {
    let (inputs, accessibility, flows) = tokio::task::spawn_blocking(move || {
        let selected = select(task.view())?;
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
    let game = game_state(snapshot, &factory.settings, &accessibility);
    expand_entry(&Context::new(&snapshot.store, &game), entry)
}

fn game_state(
    inputs: &ProjectSnapshot,
    settings: &FactorySettings,
    accessibility: &Accessibility,
) -> metatorio_core::GameState {
    let mut game = metatorio_runtime::solve::make_game_state_with_accessibility(
        &inputs.store,
        &inputs.project_doc,
        accessibility,
    );
    metatorio_runtime::solve::apply_environment_to_game_state(
        &inputs.store,
        &mut game,
        settings.planet.as_deref(),
        settings.surface.as_deref(),
    );
    game
}

fn expand_rows<'a>(
    inputs: &ProjectSnapshot,
    settings: &FactorySettings,
    accessibility: &Accessibility,
    rows: impl Iterator<Item = Option<&'a MechanicEntry>>,
) -> Vec<RowPreview> {
    let game = game_state(inputs, settings, accessibility);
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
