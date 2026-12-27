//! Independent per-mechanism coefficients. A batch shares its environment,
//! never its expansion: two rows may require different interpolation ends.
use super::{AppState, ensure_context_for_project_offlock, with_runtime};
use crate::host::Host;
use metatorio_core::{Accessibility, Context, DualVar, Location};
use metatorio_runtime::{
    FactoryId, MechanicEntry, MechanicId, ProjectId, ProjectSnapshot, SolveSnapshot,
    document::FactorySettings,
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
    let results = read_flows(host.state(), project, factory, Some(revision), |entries| {
        rows.into_iter()
            .map(|(index, id)| entries.get(index).filter(|entry| entry.id == id).cloned())
            .collect()
    })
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
    read_flows(state, project, factory, None, |entries| {
        vec![entries.iter().find(|row| row.id == mechanic).cloned()]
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
    select: impl FnOnce(&[MechanicEntry]) -> Vec<Option<MechanicEntry>>,
) -> Result<Vec<RowPreview>, String> {
    ensure_context_for_project_offlock(state, project).await?;
    // Check the version and capture both settings and selected rows in
    // one read. In particular, never clone a whole factory per page.
    let (inputs, settings, entries) = with_runtime(state, |runtime| {
        if revision.is_some_and(|base| runtime.state.revision != base) {
            return Err("机制流预览的工程版本已过期".into());
        }
        let doc = runtime
            .state
            .factory(project, factory)
            .map_err(|e| e.to_string())?;
        let inputs = runtime
            .settings_snapshot(project, Some(AnalysisScope::Factory(factory)))
            .map_err(|e| e.to_string())?;
        Ok((inputs, doc.settings.clone(), select(&doc.mechanics)))
    })?;
    preview(state, inputs, move |inputs, accessibility| {
        expand_rows(
            inputs,
            &settings,
            accessibility,
            entries.iter().map(Option::as_ref),
        )
    })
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
    let (inputs, selected) = with_runtime(state, |r| {
        let stale = "机制或游戏数据已更改，请重新选择";
        if r.input_version() != version {
            return Err(stale.into());
        }
        let inputs = r
            .settings_snapshot(project, Some(scope))
            .map_err(|e| e.to_string())?;
        let selected = match scope {
            AnalysisScope::Factory(fid) => {
                let f = r.state.factory(project, fid).map_err(|e| e.to_string())?;
                let entry = f.mechanics.get(index).filter(|e| e.id == id).ok_or(stale)?;
                Selected::Local(f.settings.clone(), entry.clone())
            }
            AnalysisScope::Universe(uid) => {
                let u = r.state.universe(project, uid).map_err(|e| e.to_string())?;
                let entry = u.mechanics.get(index).filter(|e| e.id == id).ok_or(stale)?;
                Selected::Located(entry.mechanic.clone())
            }
        };
        Ok((inputs, selected))
    })?;
    preview(state, inputs, move |inputs, accessibility| match selected {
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
    })
    .await?
}

async fn preview<T: Send + 'static>(
    state: &AppState,
    inputs: ProjectSnapshot,
    expand: impl FnOnce(&ProjectSnapshot, &Accessibility) -> T + Send + 'static,
) -> Result<T, String> {
    let (inputs, accessibility, flows) = tokio::task::spawn_blocking(move || {
        let accessibility = inputs.resolve_accessibility();
        let flows = expand(&inputs, &accessibility);
        (inputs, accessibility, flows)
    })
    .await
    .map_err(|error| error.to_string())?;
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
