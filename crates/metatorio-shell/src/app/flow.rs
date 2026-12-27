//! Independent per-mechanism coefficients. A batch shares its environment,
//! never its expansion: two rows may require different interpolation ends.
use super::{AppState, ensure_context_for_project_offlock, with_runtime};
use crate::host::Host;
use metatorio_core::{Accessibility, Context, DualVar, Location};
use metatorio_runtime::{
    AppMessage, Diagnostic, EditGuard, FactoryId, MechanicEntry, MechanicId, ProjectId,
    ProjectSnapshot, ScopeAction, UniverseMechanicEntry, document::FactorySettings,
    solve::SnapshotTask, state::read::ReadScope, universe,
};
use metatorio_runtime::{InputVersion, analysis::AnalysisScope, validate};
use std::sync::Arc;

#[cfg(test)]
mod tests;

/// Maximum number of rows a single preview request can materialize.
pub const MECHANIC_FLOW_BATCH_LIMIT: usize = 512;

// Published workspace and table. A project may still be cold at publication,
// in which case the first read can load the pinned game from disk.
metatorio_json::json_record! {
    #[cfg_attr(feature = "specta", derive(specta::Type))]
    #[derive(Clone, Debug)]
    pub struct PreviewRequest {
        pub session: String,
        pub project: ProjectId,
        pub scope: AnalysisScope,
        pub revision: u64,
        pub context_generation: Option<u64>,
    }
}

#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, PartialEq, serde::Serialize)]
pub struct MechanicPreview {
    pub id: MechanicId,
    pub flows: MechanicColumn,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub solar_balance: Option<metatorio_core::SolarBalance>,
}

impl MechanicPreview {
    #[cfg(test)]
    pub(crate) fn assert_located(&self, expected: &universe::UniversePreviewEntry) {
        assert_eq!(self.id, expected.id);
        assert_eq!(self.solar_balance, expected.solar_balance);
        assert_eq!(self.error, expected.error);
        assert_eq!(self.flows.len(), expected.flows.len());
        for ((location, flow, amount), source) in self.flows.iter().zip(&expected.flows) {
            assert_eq!(location.as_ref(), Some(&source.flow.location));
            assert_eq!(flow, &source.flow.flow);
            assert_eq!(*amount, source.amount);
        }
    }

    fn local(context: &Context<'_>, entry: &MechanicEntry) -> Self {
        let solar_balance = match &entry.mechanic {
            metatorio_core::Mechanic::Solar(panel) => metatorio_core::solar_balance(context, panel),
            _ => None,
        };
        let (flows, error) = match expand_entry(context, entry) {
            Ok(flows) => (
                flows.into_iter().map(|(key, v)| (None, key, v)).collect(),
                None,
            ),
            Err(error) => (Vec::new(), Some(error)),
        };
        Self {
            id: entry.id,
            flows,
            error,
            solar_balance,
        }
    }
}

impl From<universe::UniversePreviewEntry> for MechanicPreview {
    fn from(entry: universe::UniversePreviewEntry) -> Self {
        Self {
            id: entry.id,
            flows: entry
                .flows
                .into_iter()
                .map(|v| (Some(v.flow.location), v.flow.flow, v.amount))
                .collect(),
            error: entry.error,
            solar_balance: entry.solar_balance,
        }
    }
}

/// A missing or moved row is None. A configuration error stays on its
/// own row and can be retried. A successful empty expansion is valid data.
pub async fn mechanic_preview_batch(
    host: &Arc<dyn Host>,
    request: PreviewRequest,
    rows: Vec<(usize, MechanicId)>,
) -> Result<Vec<Option<MechanicPreview>>, String> {
    if rows.len() > MECHANIC_FLOW_BATCH_LIMIT {
        return Err(format!("单次机制流预览最多 {MECHANIC_FLOW_BATCH_LIMIT} 行"));
    }
    let state = host.state();
    let task = request
        .pin_rows(state, rows.iter().map(|row| row.1))
        .await?;
    match request.scope {
        AnalysisScope::Factory(_) => {
            preview(
                state,
                task,
                move |scope| {
                    let settings = scope.factory_settings().ok_or("工厂不存在")?.clone();
                    Ok((
                        settings,
                        select_page(scope, rows, |i| scope.factory_entry(i)),
                    ))
                },
                |(settings, entries), inputs, accessibility| {
                    let game = inputs.factory_game_state(&settings, accessibility);
                    let context = Context::new(&inputs.store, &game);
                    entries
                        .iter()
                        .map(|e| {
                            e.as_ref()
                                .map(|entry| MechanicPreview::local(&context, entry))
                        })
                        .collect()
                },
            )
            .await
        }
        AnalysisScope::Universe(_) => {
            preview(
                state,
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
                        .map(|e| e.as_ref().map(|entry| page.row(entry).into()))
                        .collect()
                },
            )
            .await
        }
    }
}

/// A source picker needs the referenced sites, not a simulation of every
/// machine. Release the World before resolving which sites are accessible.
pub async fn universe_sources(
    host: &Arc<dyn Host>,
    request: PreviewRequest,
) -> Result<Vec<metatorio_core::LocatedDualVar>, String> {
    if !matches!(request.scope, AnalysisScope::Universe(_)) {
        return Err("请选择宇宙工厂".into());
    }
    let task = request.pin(host.state()).await?;
    if task
        .scope()
        .is_none_or(|scope| scope.solve_version() > request.revision)
    {
        return Err(STALE_VIEW.into());
    }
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

/// Trial exactly the requested field edit. Check the editor's original
/// precondition and capture both inputs in one read. Never upgrade a stale
/// guard to the latest revision, even when the trial would be harmless.
pub async fn preview_local_edit(
    host: &Arc<dyn Host>,
    message: AppMessage,
    expected: EditGuard,
) -> Result<metatorio_runtime::state::read::LocalEditPreview, Diagnostic> {
    let state = host.state();
    ensure_context_for_project_offlock(state, expected.project)
        .await
        .map_err(|reason| Diagnostic::new("context-unavailable", reason))?;
    let (task, mechanic, action) = {
        let rt = state
            .runtime
            .lock()
            .map_err(|_| "runtime 锁已损坏（poisoned）")?;
        rt.check_edit(&expected, &message)?;
        let AppMessage::Edit {
            project,
            target,
            action: ScopeAction::Mechanic { mechanic, action },
        } = message
        else {
            return Err(Diagnostic::new(
                "invalid-command",
                "请选择一个本地生产字段进行试算",
            ));
        };
        (rt.settings_task(project, Some(target))?, mechanic, action)
    };
    tokio::task::spawn_blocking(move || {
        let scope = task.scope().ok_or(STALE_VIEW)?;
        scope
            .preview_local_edit(task.store(), mechanic, action)
            .map_err(Diagnostic::from)
    })
    .await
    .map_err(|e| Diagnostic::new("preview-failed", e.to_string()))?
}

/// The client supplies an address, never a second description of the
/// machine/recipe pair. A physical picker works even on unfinished rows.
pub async fn mechanic_options(
    host: &Arc<dyn Host>,
    request: PreviewRequest,
    mechanic: MechanicId,
    field: validate::MechanicPicker,
) -> Result<Option<validate::MechanicOptions>, String> {
    let task = request.pin_rows(host.state(), [mechanic]).await?;
    read_options(task, mechanic, field).await
}

pub(crate) async fn read_options(
    task: SnapshotTask<ProjectSnapshot>,
    mechanic: MechanicId,
    field: validate::MechanicPicker,
) -> Result<Option<validate::MechanicOptions>, String> {
    tokio::task::spawn_blocking(move || {
        let scope = task.scope().ok_or(STALE_VIEW)?;
        let index = scope.index(mechanic).ok_or("机制不存在")?;
        let row = scope.row(index).local().ok_or("运输机制没有此字段")?;
        field
            .options(task.store(), row)
            .map_err(|error| error.to_string())
    })
    .await
    .map_err(|error| error.to_string())?
}

const STALE_VIEW: &str = "机制或游戏数据已过期，请刷新后重试";
impl PreviewRequest {
    async fn pin(&self, state: &AppState) -> Result<SnapshotTask<ProjectSnapshot>, String> {
        if self.context_generation.is_none() {
            ensure_context_for_project_offlock(state, self.project).await?;
        }
        with_runtime(state, |runtime| {
            if self.revision > runtime.state().revision
                || self.session != runtime.workspace_id().wire_session()
                || self
                    .context_generation
                    .is_some_and(|v| runtime.context_generation(self.project) != Some(v))
            {
                return Err(STALE_VIEW.into());
            }
            runtime
                .settings_task(self.project, Some(self.scope))
                .map_err(|e| e.to_string())
        })
    }

    async fn pin_rows(
        &self,
        state: &AppState,
        rows: impl IntoIterator<Item = MechanicId>,
    ) -> Result<SnapshotTask<ProjectSnapshot>, String> {
        let task = self.pin(state).await?;
        // An unrelated edit need not invalidate a visible page or menu.
        let scope = task.scope().ok_or(STALE_VIEW)?;
        if scope.inputs_version() > self.revision
            || rows.into_iter().any(|id| {
                scope
                    .mechanic_version(id)
                    .is_some_and(|v| v > self.revision)
            })
        {
            return Err(STALE_VIEW.into());
        }
        Ok(task)
    }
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

pub(super) async fn flow_task(
    state: &AppState,
    project: ProjectId,
    factory: FactoryId,
) -> Result<SnapshotTask<ProjectSnapshot>, String> {
    ensure_context_for_project_offlock(state, project).await?;
    with_runtime(state, |runtime| {
        runtime
            .settings_task(project, Some(factory.into()))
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
    let task = flow_task(state, project, factory).await?;
    tokio::task::spawn_blocking(move || {
        let scope = task.scope().ok_or("工厂不存在")?;
        let settings = scope.factory_settings().ok_or("工厂不存在")?;
        read(task.store(), settings, scope)
    })
    .await
    .map_err(|error| error.to_string())?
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
    let (publish, flows) = tokio::task::spawn_blocking(move || {
        let selected = select(task.scope().ok_or("工厂不存在")?)?;
        let inputs = task.resolve().map_err(|e| e.to_string())?;
        let cold = !inputs.has_cached_accessibility();
        let accessibility = inputs.resolve_accessibility();
        let flows = expand(selected, &inputs, &accessibility);
        Ok::<_, String>((cold.then_some(inputs), flows))
    })
    .await
    .map_err(|error| error.to_string())??;
    if let Some(inputs) = publish {
        with_runtime(state, |runtime| {
            runtime.cache_accessibility_if_current(&inputs);
            Ok(())
        })?;
    }
    Ok(flows)
}

/// Independent full snapshot oracle for the paged reader.
#[cfg(test)]
pub(super) fn mechanic_flow_from_snapshot(
    snapshot: &metatorio_runtime::SolveSnapshot,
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

fn expand_entry(
    context: &Context<'_>,
    entry: &MechanicEntry,
) -> Result<Vec<(DualVar, f64)>, String> {
    // Preserve single-row semantics, including both ends of fluid interpolation.
    let mut flow: metatorio_core::prim_var::Flow = Default::default();
    for variable in variables(context, entry)? {
        for (key, value) in variable {
            *flow.entry(key).or_insert(0.0) += value;
        }
    }
    Ok(flow.into_iter().filter(|(_, v)| v.abs() > 1e-12).collect())
}

#[cfg(test)]
pub(crate) fn request(
    state: &AppState,
    project: ProjectId,
    scope: impl Into<AnalysisScope>,
) -> PreviewRequest {
    let r = state.runtime.lock().unwrap();
    PreviewRequest {
        session: r.workspace_id().wire_session(),
        project,
        scope: scope.into(),
        revision: r.state().revision,
        context_generation: r.context_generation(project),
    }
}
