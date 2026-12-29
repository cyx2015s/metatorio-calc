//! Independent per-mechanism coefficients. A batch shares its environment,
//! never its expansion: two rows may require different interpolation ends.
use super::{AppState, ensure_context_for_project_offlock, with_runtime};
use crate::host::Host;
use metatorio_core::DualVar;
#[cfg(test)]
use metatorio_core::{Context, Location};
pub use metatorio_runtime::editor::{MechanicColumn, MechanicPreview};
#[cfg(test)]
use metatorio_runtime::universe;
use metatorio_runtime::{
    AppMessage, Diagnostic, EditGuard, FactoryEnvironment, FactoryId, MechanicId, ProjectId,
    ProjectSnapshot, ScopeAction,
    editor::{ProcessSite, UnitExpansion},
    solve::SnapshotTask,
    state::read::{ReadContent, ReadRow, ReadScope},
};
use metatorio_runtime::{InputVersion, analysis::AnalysisScope, validate};
use metatorio_runtime::{editor::PreviewRows, prototype::DeviceControls};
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
    preview_rows(state, task, move |scope, page, _| {
        Ok(select_page(scope, rows, |row| page.row(row)))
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
    let task = request.pin_template(host.state()).await?;
    tokio::task::spawn_blocking(move || {
        let mode = process.get(task.store())?;
        let rows = task.scope().ok_or(STALE_VIEW)?;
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

/// An existing row, or exactly what would be passed to an insertion.
/// A picker may look up the first selection on an empty template.
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize, schemars::JsonSchema)]
#[serde(untagged, deny_unknown_fields)]
pub enum PickerTarget {
    Row(MechanicId),
    Template {
        template: metatorio_runtime::NewMechanic,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        location: Option<metatorio_core::Location>,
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
    let task = match &mechanic {
        PickerTarget::Row(id) => request.pin_rows(host.state(), [*id]).await?,
        PickerTarget::Template { .. } => request.pin_template(host.state()).await?,
    };
    read_options(task, mechanic, field).await
}

pub(crate) async fn read_options(
    task: SnapshotTask<ProjectSnapshot>,
    mechanic: PickerTarget,
    field: validate::MechanicPicker,
) -> Result<Option<validate::MechanicOptions>, String> {
    tokio::task::spawn_blocking(move || {
        let scope = task.scope().ok_or(STALE_VIEW)?;
        match mechanic {
            PickerTarget::Row(id) => {
                let content = scope.row(scope.index(id).ok_or("机制不存在")?).content;
                field.for_content(task.store(), content)
            }
            PickerTarget::Template { template, location } => {
                scope.template_options(task.store(), location.as_ref(), template, field)
            }
        }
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

    async fn pin_template(
        &self,
        state: &AppState,
    ) -> Result<SnapshotTask<ProjectSnapshot>, String> {
        let task = self.pin_rows(state, []).await?;
        // Inference can observe planning preferences even in a manual draft.
        if task.scope().ok_or(STALE_VIEW)?.planning_version() > self.revision {
            return Err(STALE_VIEW.into());
        }
        Ok(task)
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

/// One inspected row, saved or prospective. A visible page only requests
/// expansion coefficients. This richer view is computed on demand.
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, serde::Serialize)]
pub struct ProductionPreview {
    pub configuration: metatorio_core::mechanic::ComponentValues<metatorio_runtime::ActivityKind>,
    pub controls: Option<DeviceControls>,
    pub expansion: UnitExpansion,
    /// A provider can require heat even when placement was relaxed.
    pub site: Option<ProcessSite>,
    /// Gross ports which net quantities alone cannot reconstruct.
    pub returns: Vec<(DualVar, f64, f64)>,
}

impl ProductionPreview {
    fn inspect(
        scope: ReadScope<'_>,
        store: &metatorio_data::store::PrototypeStore,
        content: ReadContent<'_>,
        location: Option<&metatorio_core::Location>,
        expansion: UnitExpansion,
    ) -> Result<Self, String> {
        let mut result = Self {
            configuration: content.editor_components(),
            controls: None,
            expansion,
            site: None,
            returns: vec![],
        };
        if let ReadContent::Local(row) = content {
            if let Some(key) = row.process {
                // A retired point remains readable, with the original
                // expansion error. Never borrow ports from another provider.
                if result.expansion.error.is_none() {
                    let mode = key.get(store)?;
                    result.site = Some(scope.process_site(store, mode, location)?);
                    result.returns = mode.returns().to_vec();
                }
            } else if row.machine.is_some() {
                result.controls = Some(DeviceControls::for_row(store, row));
            }
        }
        Ok(result)
    }
}

pub(crate) async fn focus_row(
    state: &AppState,
    task: SnapshotTask<ProjectSnapshot>,
    index: usize,
) -> Result<ProductionPreview, String> {
    preview_rows(state, task, move |scope, page, store| {
        let row = scope.row_reader()(index).ok_or("机制不存在")?;
        ProductionPreview::inspect(
            scope,
            store,
            row.content,
            row.location,
            page.row(row).expansion,
        )
    })
    .await
}

pub(crate) async fn focus_template(
    state: &AppState,
    task: SnapshotTask<ProjectSnapshot>,
    template: metatorio_runtime::NewMechanic,
    location: Option<metatorio_core::Location>,
) -> Result<ProductionPreview, String> {
    preview_rows(state, task, move |scope, page, store| {
        let location = location.as_ref();
        scope
            .inspect_template(store, location, template, |content| {
                ProductionPreview::inspect(
                    scope,
                    store,
                    content,
                    location,
                    page.template(content, location),
                )
            })
            .map_err(|e| e.to_string())?
    })
    .await
}

pub async fn preview_template(
    host: &Arc<dyn Host>,
    request: PreviewRequest,
    template: metatorio_runtime::NewMechanic,
    location: Option<metatorio_core::Location>,
) -> Result<ProductionPreview, String> {
    let state = host.state();
    let task = request.pin_template(state).await?;
    focus_template(state, task, template, location).await
}

/// A valid draft may have no column. Preserve the distinction between an
/// unexpanded selection and one physical operation with a zero net flow.
pub async fn mechanic_preview(
    host: &Arc<dyn Host>,
    project: ProjectId,
    scope: AnalysisScope,
    version: InputVersion,
    index: usize,
    id: MechanicId,
) -> Result<MechanicPreview, String> {
    let state = host.state();
    let stale = "机制或游戏数据已更改，请重新选择";
    let task = with_runtime(state, |r| {
        if r.input_version() != version {
            return Err(stale.into());
        }
        r.settings_task(project, Some(scope))
            .map_err(|e| e.to_string())
    })?;
    preview_rows(state, task, move |rows, page, _| {
        if rows.row_id(index) != Some(id) {
            return Err(stale.into());
        }
        Ok(page.row(rows.row(index)))
    })
    .await
}

/// Read a page under the pinned generation. Only the final display data
/// leaves the blocking worker. No row, World clone or task handle escapes.
async fn preview_rows<T: Send + 'static>(
    state: &AppState,
    task: SnapshotTask<ProjectSnapshot>,
    read: impl for<'r> FnOnce(
        ReadScope<'r>,
        &mut PreviewRows<'r>,
        &metatorio_data::store::PrototypeStore,
    ) -> Result<T, String>
    + Send
    + 'static,
) -> Result<T, String> {
    let (project, target) = task.scope_key().ok_or("工厂不存在")?;
    run_preview(state, move || {
        task.resolve_with(|view, inputs| {
            let rows = view.scope(project, target).ok_or("工厂不存在")?;
            Ok(render(inputs, |inputs| {
                let game = match target {
                    AnalysisScope::Factory(_) => {
                        inputs.factory_game_state(rows.factory_environment().ok_or("工厂不存在")?)
                    }
                    AnalysisScope::Universe(_) => inputs.base_game_state(),
                };
                let mut page = PreviewRows::new(
                    &inputs.store,
                    &game,
                    &inputs.selected.settings.orbital_transport_costs,
                );
                read(rows, &mut page, &inputs.store)
            }))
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
            .filter(|(_, v)| *v != 0.)
            .collect(),
    )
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
