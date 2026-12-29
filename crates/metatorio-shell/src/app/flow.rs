//! Independent per-mechanism coefficients. A batch shares its environment,
//! never its expansion: two rows may require different interpolation ends.
use super::{AppState, ensure_context_for_project_offlock, with_runtime};
use crate::host::Host;
use metatorio_core::{
    Context, DualVar, Location,
    expand::{expand_one, solar_balance_components},
};
use metatorio_runtime::{
    AppMessage, Diagnostic, EditGuard, FactoryEnvironment, FactoryId, MechanicId, ProjectId,
    ProjectSnapshot, ScopeAction,
    editor::ProductionRow,
    solve::SnapshotTask,
    state::read::{ReadRow, ReadScope},
    universe,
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

    fn local(context: &Context<'_>, entry: ReadRow<'_>) -> Self {
        let solar_balance = entry
            .local()
            .and_then(|fields| solar_balance_components(context, fields));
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
    preview_rows(state, task, move |scope, inputs| {
        Ok(match request.scope {
            AnalysisScope::Factory(_) => {
                let settings = scope.factory_environment().ok_or("工厂不存在")?;
                let game = inputs.factory_game_state(settings);
                let context = Context::new(&inputs.store, &game);
                select_page(scope, rows, |row| MechanicPreview::local(&context, row))
            }
            AnalysisScope::Universe(_) => {
                let base = inputs.base_game_state();
                let mut page = universe::PreviewRows::new(
                    &inputs.store,
                    &base,
                    &inputs.selected.settings.orbital_transport_costs,
                );
                select_page(scope, rows, |row| page.row(row).into())
            }
        })
    })
    .await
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
        |sites, inputs| sites.sources(&inputs.store, inputs.resolve_accessibility()),
    )
    .await
}

/// A single installed operating point at rated load. Keep ambient heating
/// separate from the rated column, and gross returns even at zero net.
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, serde::Serialize)]
pub struct ProcessPreview {
    pub site: metatorio_runtime::editor::ProcessSite,
    pub machine: metatorio_core::IdWithQuality,
    pub net: Vec<(DualVar, f64)>,
    pub returns: Vec<(DualVar, f64, f64)>,
}

pub async fn process_preview(
    host: &Arc<dyn Host>,
    request: PreviewRequest,
    process: metatorio_core::ProcessKey,
    location: Option<metatorio_core::Location>,
) -> Result<ProcessPreview, String> {
    // Unlike a saved row, a menu option can only originate from an
    // installed catalog. Never silently substitute a cold/new installation.
    if request.context_generation.is_none() {
        return Err("生产方式目录尚未同步，请刷新后重新选择".into());
    }
    let task = request.pin_rows(host.state(), []).await?;
    tokio::task::spawn_blocking(move || {
        let mode = process.get(task.store())?;
        let rows = task.scope().ok_or(STALE_VIEW)?;
        if rows.planning_version() > request.revision {
            return Err(STALE_VIEW.into());
        }
        Ok(ProcessPreview {
            site: rows.process_site(task.store(), mode, location.as_ref())?,
            machine: mode.machine().clone(),
            net: mode.net().iter().map(|(k, v)| (k.clone(), *v)).collect(),
            returns: mode.returns().to_vec(),
        })
    })
    .await
    .map_err(|e| e.to_string())?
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

/// An existing row or the exact initial layout used by World insertion.
/// Looking up a first choice never allocates a row or consumes an ID.
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Clone, Copy, serde::Serialize, serde::Deserialize, schemars::JsonSchema)]
#[serde(untagged, deny_unknown_fields)]
pub enum PickerTarget {
    Row(MechanicId),
    New {
        create: metatorio_runtime::ActivityKind,
    },
}

/// The client supplies an address, never a second description of the
/// machine/recipe pair. A physical picker works even on unfinished rows.
pub async fn mechanic_options(
    host: &Arc<dyn Host>,
    request: PreviewRequest,
    mechanic: PickerTarget,
    field: validate::MechanicPicker,
) -> Result<Option<validate::MechanicOptions>, String> {
    let row = match mechanic {
        PickerTarget::Row(id) => Some(id),
        PickerTarget::New { .. } => None,
    };
    let task = request.pin_rows(host.state(), row).await?;
    read_options(task, mechanic, field).await
}

pub(crate) async fn read_options(
    task: SnapshotTask<ProjectSnapshot>,
    mechanic: PickerTarget,
    field: validate::MechanicPicker,
) -> Result<Option<validate::MechanicOptions>, String> {
    tokio::task::spawn_blocking(move || {
        let scope = task.scope().ok_or(STALE_VIEW)?;
        let content = match mechanic {
            PickerTarget::Row(id) => scope.row(scope.index(id).ok_or("机制不存在")?).content,
            PickerTarget::New { create } => {
                if matches!(create, metatorio_runtime::ActivityKind::Cargo(_))
                    && scope.factory_environment().is_some()
                {
                    return Err("普通工厂不能添加轨道货运".into());
                }
                create.initial().ok_or("该类型不能新建机制")?
            }
        };
        field
            .for_content(task.store(), content)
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
            if self.revision > runtime.state().revision()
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

fn select_page<'a, R>(
    scope: ReadScope<'a>,
    rows: Vec<(usize, MechanicId)>,
    mut read: impl FnMut(ReadRow<'a>) -> R,
) -> Vec<Option<R>> {
    // Empty requests and pages consisting solely of stale addresses need
    // no production columns. Bind once at the first surviving position.
    let mut reader = None;
    rows.into_iter()
        .map(|(index, id)| {
            if scope.row_id(index) != Some(id) {
                return None;
            }
            let lookup = reader.get_or_insert_with(|| scope.row_reader());
            lookup(index).map(&mut read)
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
        &FactoryEnvironment,
        ReadScope<'_>,
    ) -> Result<T, String>
    + Send
    + 'static,
) -> Result<T, String> {
    let task = flow_task(state, project, factory).await?;
    tokio::task::spawn_blocking(move || {
        let scope = task.scope().ok_or("工厂不存在")?;
        let settings = scope.factory_environment().ok_or("工厂不存在")?;
        read(task.store(), settings, scope)
    })
    .await
    .map_err(|error| error.to_string())?
}

/// Only the MCP reply owns an editor configuration. Expansion always
/// borrows the live roles from the task's original snapshot.
pub(crate) async fn factory_row_preview(
    state: &AppState,
    task: SnapshotTask<ProjectSnapshot>,
    index: usize,
) -> Result<(ProductionRow, Vec<(DualVar, f64)>), String> {
    preview_rows(state, task, move |scope, inputs| {
        let settings = scope.factory_environment().ok_or("工厂不存在")?;
        let row = row_at(scope, index)?;
        let game = inputs.factory_game_state(settings);
        let flows = expand_entry(&Context::new(&inputs.store, &game), row)?;
        Ok((row.editor_row(), flows))
    })
    .await
}

/// A located row also reports solar balance and per-row expansion errors.
pub(crate) async fn universe_row_preview(
    state: &AppState,
    task: SnapshotTask<ProjectSnapshot>,
    index: usize,
) -> Result<(ProductionRow, universe::UniversePreviewEntry), String> {
    preview_rows(state, task, move |scope, inputs| {
        let row = row_at(scope, index)?;
        if row.location.is_none() {
            return Err("宇宙工厂不存在".into());
        }
        let game = inputs.base_game_state();
        let preview = universe::PreviewRows::new(
            &inputs.store,
            &game,
            &inputs.selected.settings.orbital_transport_costs,
        )
        .row(row);
        Ok((row.editor_row(), preview))
    })
    .await
}

fn row_at(scope: ReadScope<'_>, index: usize) -> Result<ReadRow<'_>, String> {
    scope.row_reader()(index).ok_or_else(|| "机制不存在".into())
}

/// One column of the physical expansion, before solver-only auxiliary
/// variables. A location is present for every flow of a universe column.
pub type MechanicColumn = Vec<(Option<Location>, DualVar, f64)>;

/// A valid draft may have no column. Preserve the distinction between an
/// unexpanded selection and one physical operation with a zero net flow.
pub async fn mechanic_columns(
    host: &Arc<dyn Host>,
    project: ProjectId,
    scope: AnalysisScope,
    version: InputVersion,
    index: usize,
    id: MechanicId,
) -> Result<Vec<MechanicColumn>, String> {
    let state = host.state();
    let stale = "机制或游戏数据已更改，请重新选择";
    let task = with_runtime(state, |r| {
        if r.input_version() != version {
            return Err(stale.into());
        }
        r.settings_task(project, Some(scope))
            .map_err(|e| e.to_string())
    })?;
    preview_rows(state, task, move |rows, inputs| {
        if rows.row_id(index) != Some(id) {
            return Err(stale.into());
        }
        let row = rows.row(index);
        Ok(match scope {
            AnalysisScope::Factory(_) => {
                let game = inputs.factory_game_state(rows.factory_environment().ok_or(stale)?);
                let ctx = Context::new(&inputs.store, &game);
                variable(&ctx, row)?
                    .into_iter()
                    .map(|flow| flow.into_iter().map(|(k, v)| (None, k, v)).collect())
                    .collect()
            }
            AnalysisScope::Universe(_) => {
                let base = inputs.base_game_state();
                universe::PreviewRows::new(
                    &inputs.store,
                    &base,
                    &inputs.selected.settings.orbital_transport_costs,
                )
                .column(row)?
                .into_iter()
                .map(|(flow, _)| {
                    flow.into_iter()
                        .map(|(k, v)| (Some(k.location), k.flow, v))
                        .collect()
                })
                .collect()
            }
        })
    })
    .await
}

/// Read a page under the pinned generation. Only the final display data
/// leaves the blocking worker. No row, World clone or task handle escapes.
async fn preview_rows<T: Send + 'static>(
    state: &AppState,
    task: SnapshotTask<ProjectSnapshot>,
    read: impl FnOnce(ReadScope<'_>, &ProjectSnapshot) -> Result<T, String> + Send + 'static,
) -> Result<T, String> {
    let (project, target) = task.scope_key().ok_or("工厂不存在")?;
    run_preview(state, move || {
        task.resolve_with(|view, inputs| {
            let rows = view.scope(project, target).ok_or("工厂不存在")?;
            Ok(render(inputs, |inputs| read(rows, inputs)))
        })
        .map_err(|e| e.to_string())?
    })
    .await?
}

/// A detached selector releases the World before inspecting the catalog.
pub(super) async fn preview<S, T: Send + 'static>(
    state: &AppState,
    task: SnapshotTask<ProjectSnapshot>,
    select: impl FnOnce(ReadScope<'_>) -> Result<S, String> + Send + 'static,
    expand: impl FnOnce(S, &ProjectSnapshot) -> T + Send + 'static,
) -> Result<T, String> {
    run_preview(state, move || {
        let selected = select(task.scope().ok_or("工厂不存在")?)?;
        let inputs = task.resolve().map_err(|e| e.to_string())?;
        Ok(render(inputs, |inputs| expand(selected, inputs)))
    })
    .await
}

fn render<T>(
    inputs: ProjectSnapshot,
    expand: impl FnOnce(&ProjectSnapshot) -> T,
) -> (Option<ProjectSnapshot>, T) {
    let cold = !inputs.has_cached_accessibility();
    let flows = expand(&inputs);
    (cold.then_some(inputs), flows)
}

async fn run_preview<T: Send + 'static>(
    state: &AppState,
    work: impl FnOnce() -> Result<(Option<ProjectSnapshot>, T), String> + Send + 'static,
) -> Result<T, String> {
    let (publish, flows) = tokio::task::spawn_blocking(work)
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
    let factory = snapshot.frame();
    let entry = factory
        .mechanics
        .iter()
        .find(|row| row.id == mechanic)
        .ok_or("机制不存在")?;
    let game = snapshot.game_state();
    let ctx = Context::new(&snapshot.store, &game);
    validate::configured_machine(ctx.prototype, entry.id, &entry.mechanic)
        .map_err(|e| e.to_string())?;
    Ok(
        metatorio_core::expand::expand([(entry.id, &entry.mechanic)], &ctx)
            .variables
            .into_iter()
            .flat_map(|v| v.flow)
            .filter(|(_, v)| v.abs() > 1e-12)
            .collect(),
    )
}

fn variable(
    context: &Context<'_>,
    entry: ReadRow<'_>,
) -> Result<Option<metatorio_core::Flow>, String> {
    let fields = entry.local().ok_or("请选择本地生产机制")?;
    validate::configured_components(context.prototype, entry.id, fields)
        .map_err(|e| e.to_string())?;
    Ok(expand_one(entry.id, fields, context).map(|v| v.flow))
}

fn expand_entry(context: &Context<'_>, entry: ReadRow<'_>) -> Result<Vec<(DualVar, f64)>, String> {
    Ok(variable(context, entry)?
        .into_iter()
        .flatten()
        .filter(|(_, v)| v.abs() > 1e-12)
        .collect())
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
        revision: r.state().revision(),
        context_generation: r.context_generation(project),
    }
}
