//! A planning request pins exactly one World publication. Cut ordered
//! entity ranges before decoding rows or serializing domain values.
mod solutions;
#[cfg(test)]
mod tests;

use super::{
    AppState, Arc, FactoryId, McpError, Page, PageReport, ProjectId, PrototypeStore, page_overrides,
};
use metatorio_runtime::{
    EditGuard, MechanicId, ProjectSnapshot, RuntimeError,
    analysis::AnalysisScope,
    settings::fields::MajorQuality,
    solve::SnapshotTask,
    state::read::{ReadProject, ReadScope, ReadSnapshot},
};
use serde_json::{Value, json};

pub(super) struct RowTask {
    pub(super) id: MechanicId,
    pub(super) task: SnapshotTask<ProjectSnapshot>,
}

pub(super) struct PlanningRead {
    pub(super) view: ReadSnapshot,
    pub(super) workspace: metatorio_runtime::solve::WorkspaceId,
    pub(super) guard: Option<EditGuard>,
    pub(super) history: Option<metatorio_runtime::HistoryStatus>,
    // Only a scope document page needs a catalog for implicit quality floors.
    catalog: Option<Result<Arc<PrototypeStore>, RuntimeError>>,
    notices: Vec<String>,
    notice_count: usize,
}

fn invalid(e: RuntimeError) -> McpError {
    McpError::invalid_params(format!("get_planning_state 执行失败: {e}"), None)
}

impl PlanningRead {
    /// Warm a referenced catalog before publishing the effective settings and
    /// guard together. A document remains inspectable offline. A field picker
    /// or expansion always requires its real game data.
    pub(super) async fn query(
        state: &AppState,
        project: Option<ProjectId>,
        scope: Option<AnalysisScope>,
        mechanic: Option<u64>,
        page: Page,
    ) -> Result<(Self, Option<RowTask>), McpError> {
        if let (Some(project), Some(_)) = (project, mechanic) {
            crate::app::ensure_context_for_project_offlock(state, project)
                .await
                .map_err(|e| McpError::invalid_params(e, None))?;
        }
        let pin = || Self::pin(state, project, scope, mechanic, page);
        let (read, row) = pin()?;
        let Some(Err(RuntimeError::ContextNotFound(id))) = &read.catalog else {
            return Ok((read, row));
        };
        let result = crate::app::ensure_context_loaded_offlock(state, id).await;
        let (mut fresh, row) = pin()?;
        if fresh.workspace != read.workspace || fresh.view.revision() != read.view.revision() {
            return Err(super::stale_read());
        }
        if let Some(Err(error)) = &mut fresh.catalog {
            // An install changes the generation. A failed load can describe
            // only the original offline generation, which need not be zero.
            if fresh.guard != read.guard {
                return Err(super::stale_read());
            }
            *error = RuntimeError::DataLoad(result.err().ok_or_else(super::stale_read)?);
        }
        Ok((fresh, row))
    }

    pub(super) fn pin(
        state: &AppState,
        project: Option<ProjectId>,
        scope: Option<AnalysisScope>,
        mechanic: Option<u64>,
        page: Page,
    ) -> Result<(Self, Option<RowTask>), McpError> {
        let runtime = state
            .runtime
            .lock()
            .map_err(|_| McpError::internal_error("runtime 锁已损坏（poisoned）", None))?;
        let guard = project
            .map(|p| runtime.edit_guard(p))
            .transpose()
            .map_err(invalid)?;
        let notices = match (project, scope) {
            (Some(p), None) => runtime.state().import_notices(p),
            _ => &[],
        };
        // Pin coefficients, configuration and the response guard together.
        // Ordinary pages need no worker or accessibility graph.
        let row = match (mechanic, project, scope) {
            (Some(id), Some(p), Some(target)) => Some(RowTask {
                id: MechanicId(id),
                task: runtime.settings_task(p, Some(target)).map_err(invalid)?,
            }),
            (None, _, _) => None,
            _ => {
                return Err(McpError::invalid_params(
                    "mechanic 需要 project 和工厂",
                    None,
                ));
            }
        };
        let view = match &row {
            Some(row) => row.task.view().clone(),
            None => runtime.state().read_snapshot(),
        };
        Ok((
            Self {
                view,
                workspace: runtime.workspace_id(),
                guard,
                history: project.is_none().then(|| runtime.state().history_status()),
                catalog: project
                    .filter(|_| scope.is_some() && row.is_none())
                    .map(|p| runtime.context_arc(p)),
                notices: notices
                    .iter()
                    .skip(page.offset)
                    .take(page.limit)
                    .map(|d| d.message.clone())
                    .collect(),
                notice_count: notices.len(),
            },
            row,
        ))
    }

    pub(super) fn scope(
        &self,
        project: ProjectId,
        target: AnalysisScope,
    ) -> Result<ReadScope<'_>, McpError> {
        self.view.scope(project, target).ok_or_else(|| {
            invalid(match target {
                AnalysisScope::Factory(factory) => {
                    RuntimeError::FactoryNotFound { project, factory }
                }
                AnalysisScope::Universe(universe) => {
                    RuntimeError::UniverseNotFound { project, universe }
                }
            })
        })
    }

    pub(super) fn add_effective(
        &self,
        value: &mut Value,
        project: ProjectId,
        target: AnalysisScope,
        report: &mut PageReport,
        page: Page,
    ) -> Result<(), McpError> {
        let settings = match self.catalog.as_ref().expect("scope document") {
            Ok(store) => self.view.resolved_inputs(project, Some(target), store),
            Err(error) => {
                value["context_error"] = json!(metatorio_runtime::Diagnostic::new(
                    "context-unavailable",
                    format!("{error}。仅展示工程内的设置与继承，未应用游戏数据推导的品质上限。"),
                ));
                self.view.resolved_settings(project, Some(target))
            }
        }
        .map_err(invalid)?;
        value["effective"] = super::effective_page(&settings, report, page);
        Ok(())
    }

    pub(super) fn add_notices(&self, value: &mut Value, report: &mut PageReport) {
        if self.notice_count != 0 {
            value["import_notices"] = json!(self.notices);
            report.record_key(
                value.as_object_mut().unwrap(),
                "import_notices",
                "import_notices",
                self.notice_count,
            );
        }
    }
}

/// Static layout discovery needs neither an open project nor a game catalog.
/// Keep the selectors of one layout together, just like the desktop contract.
pub(super) fn forms(page: Page) -> Value {
    let forms = metatorio_runtime::editor::forms();
    let visible = &forms[page.window(forms.len())];
    let mut report = PageReport::default();
    report.record("forms", forms.len(), visible.len());
    json!({"forms":visible, "page":report.value(page)})
}

/// Field lookup also works before a row is allocated or has a flow.
/// Return the edit guard that owns this result, never one read afterwards.
pub(super) async fn inspect(
    host: &Arc<dyn crate::host::Host>,
    project: ProjectId,
    target: AnalysisScope,
    mechanic: crate::app::PickerTarget,
    field: Option<metatorio_runtime::validate::MechanicPicker>,
    page: Page,
) -> Result<Value, McpError> {
    let state = host.state();
    crate::app::ensure_context_for_project_offlock(state, project)
        .await
        .map_err(|e| McpError::invalid_params(e, None))?;
    let (guard, task) = {
        let runtime = state
            .runtime
            .lock()
            .map_err(|_| McpError::internal_error("runtime 锁已损坏（poisoned）", None))?;
        (
            runtime.edit_guard(project).map_err(invalid)?,
            runtime
                .settings_task(project, Some(target))
                .map_err(invalid)?,
        )
    };
    let mut report = PageReport::default();
    let mut value = json!({
        "project":project,"target":target,"mechanic":mechanic,
        "edit_guard":guard,"revision":guard.revision,
    });
    if let Some(field) = field {
        use metatorio_runtime::validate::{MechanicOptions::*, ModuleOptions};
        let store = task.store().clone();
        let mut options = crate::app::read_options(task, mechanic, field)
            .await
            .map_err(|e| McpError::invalid_params(e, None))?;
        value["picker"] = json!(field);
        let mut catalog = None;
        match &mut options {
            Some(Process) => {
                // Page through the actual catalog without copying every point.
                let iter = metatorio_core::Processes::options(&store);
                let total = iter.len();
                let choices: Vec<_> = iter.skip(page.offset.min(total)).take(page.limit).collect();
                report.record("options.choices", total, choices.len());
                catalog = Some(json!({"kind":"process", "choices":choices}));
            }
            Some(Beacon { choices }) => report.trim(choices, "options.choices", page),
            Some(
                Prototype { names, .. }
                | Fuel { names, .. }
                | LaunchSilo { names }
                | Module(ModuleOptions { names, .. }),
            ) => report.trim(names, "options.names", page),
            None => {}
        }
        value["options"] = catalog.unwrap_or_else(|| json!(options));
    } else {
        let crate::app::PickerTarget::Template { template, location } = mechanic else {
            return Err(McpError::invalid_params("请提供新建模板", None));
        };
        let detail = crate::app::focus_template(state, task, template, location)
            .await
            .map_err(|e| McpError::invalid_params(e, None))?;
        value["level"] = json!("template");
        let (configuration, details) = super::production_detail(detail, page, &mut report);
        value["configuration"] = json!(configuration);
        value
            .as_object_mut()
            .expect("response object")
            .extend(details);
    }
    super::verify_expansion_read(host, &guard)?;
    value["page"] = report.value(page);
    Ok(value)
}

fn counts<'a>(scopes: impl IntoIterator<Item = ReadScope<'a>>) -> Value {
    let (mut mechanics, mut targets, mut expressions, mut inputs, mut budgets) = (0, 0, 0, 0, 0);
    for scope in scopes {
        mechanics += scope.len();
        targets += scope.target_count();
        expressions += scope.expression_count();
        inputs += scope.external_input_count();
        budgets += scope.budgets().len();
    }
    json!({
        "mechanics": mechanics, "targets": targets, "target_expressions": expressions,
        "external_inputs": inputs, "budgets": budgets,
    })
}

fn project_summary(project: ReadProject<'_>) -> Value {
    let factories = project.factories();
    let universes = project.universes();
    let (ordinary, located) = (factories.len(), universes.len());
    let mut summary = counts(factories.map(|(_, f)| f).chain(universes.map(|(_, u)| u)));
    summary["id"] = json!(project.id());
    summary["name"] = json!(project.name());
    summary["context_id"] = json!(project.context_id());
    summary["factories"] = json!(ordinary);
    summary["universes"] = json!(located);
    summary
}

fn scope_summary<Id: Copy + serde::Serialize + Into<AnalysisScope>>(
    (id, scope): (Id, ReadScope<'_>),
) -> Value {
    let mut summary = counts([scope]);
    summary["id"] = json!(id);
    let target: AnalysisScope = id.into();
    summary["target"] = json!(target);
    summary["name"] = json!(scope.name());
    summary["major_quality"] = json!(scope.setting::<MajorQuality>().expect("committed setting"));
    summary["local_fields"] = json!(scope.local_fields().collect::<Vec<_>>());
    summary["strict_source"] = json!(scope.strict_source());
    summary["strict_sink"] = json!(scope.strict_sink());
    if let Some(site) = scope.factory_environment() {
        summary["planet"] = json!(site.planet);
        summary["surface"] = json!(site.surface);
    }
    summary
}

impl PageReport {
    fn index<T>(
        &mut self,
        name: &str,
        page: Page,
        rows: impl ExactSizeIterator<Item = T>,
        summary: impl FnMut(T) -> Value,
    ) -> Value {
        let total = rows.len();
        let items: Vec<_> = rows
            .skip(page.offset)
            .take(page.limit)
            .map(summary)
            .collect();
        self.record(name, total, items.len());
        Value::Array(items)
    }
}

pub(super) fn document_index(view: &ReadSnapshot, page: Page, report: &mut PageReport) -> Value {
    let mut value = json!({"level":"document"});
    value["projects"] = report.index("projects", page, view.project_rows(), project_summary);
    value
}

pub(super) fn project_index(
    view: &ReadSnapshot,
    id: ProjectId,
    page: Page,
    report: &mut PageReport,
) -> Result<Value, McpError> {
    let project = view
        .project(id)
        .ok_or_else(|| invalid(RuntimeError::ProjectNotFound(id)))?;
    let defaults = view.resolved_settings(id, None).map_err(invalid)?;
    let mut value = json!({
        "level":"project", "project": id, "name":project.name(), "context_id":project.context_id(),
        "settings":defaults.settings, "planning":defaults.planning,
    });
    report.page_settings(&mut value, "", page);
    value["factories"] = report.index("factories", page, project.factories(), scope_summary);
    value["universes"] = report.index("universes", page, project.universes(), scope_summary);
    if !view.inspection_controls().is_empty() {
        let (items, total) = page.slice(view.inspection_controls());
        report.record("inspection_catalog", total, items.len());
        value["inspection_catalog"] = json!(items);
    }
    let inspections = project.inspection_settings();
    if !inspections.is_empty() {
        value["inspection_settings"] = json!(inspections);
        report.field_map(
            &mut value["inspection_settings"],
            "inspection_settings",
            page,
        );
    }
    Ok(value)
}

pub(super) fn factory_value(
    project: ProjectId,
    factory: FactoryId,
    scope: ReadScope<'_>,
    page: Page,
    report: &mut PageReport,
) -> Result<Value, McpError> {
    let mut value = json!({"level":"factory", "project":project, "factory":factory});
    value["factory_document"] = scope_page(scope, page, report)?;
    Ok(value)
}

pub(super) fn scope_page(
    scope: ReadScope<'_>,
    page: Page,
    report: &mut PageReport,
) -> Result<Value, McpError> {
    let window = page.offset..page.offset.saturating_add(page.limit);
    let mut value = serde_json::to_value(scope.editor_page(window))
        .map_err(|e| McpError::internal_error(format!("工厂序列化失败: {e}"), None))?;
    let document = value.as_object_mut().expect("scope document");
    let ordinary = scope.factory_environment().is_some();
    let name = if ordinary {
        "factory_document"
    } else {
        "universe"
    };
    page_overrides(document, name, report, page);
    for (key, total) in [
        ("mechanics", scope.len()),
        ("targets", scope.target_count()),
        ("target_expressions", scope.expression_count()),
        ("external_inputs", scope.external_input_count()),
    ] {
        let path = if ordinary {
            key
        } else {
            &format!("universe.{key}")
        };
        report.record_key(document, key, path, total);
    }
    // Budgets are still serialized with the header. Empty lists are omitted.
    let path = if ordinary {
        "budgets"
    } else {
        "universe.budgets"
    };
    if scope.budgets().is_empty() {
        report.record(path, 0, 0);
    } else {
        report.page_key(document, "budgets", path, page);
    }
    Ok(value)
}
