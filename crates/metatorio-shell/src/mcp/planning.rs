//! A planning request pins exactly one World publication. Cut ordered
//! entity ranges before decoding rows or serializing domain values.
mod solutions;
#[cfg(test)]
mod tests;

use super::{
    AppState, Arc, FactoryId, McpError, Page, PageReport, ProjectId, PrototypeStore, page_overrides,
};
use metatorio_runtime::{
    EditGuard, MechanicId, ProjectSnapshot, ResolvedSettings, RuntimeError,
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
    catalog: Option<Arc<PrototypeStore>>,
    notices: Vec<String>,
    notice_count: usize,
}

fn invalid(e: RuntimeError) -> McpError {
    McpError::invalid_params(format!("get_planning_state 执行失败: {e}"), None)
}

impl PlanningRead {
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
                catalog: project
                    .filter(|_| scope.is_some() && row.is_none())
                    .and_then(|p| runtime.context_arc(p).ok()),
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

    pub(super) fn effective(
        &self,
        project: ProjectId,
        target: AnalysisScope,
    ) -> Result<ResolvedSettings, McpError> {
        match &self.catalog {
            Some(store) => self.view.resolved_inputs(project, Some(target), store),
            None => self.view.resolved_settings(project, Some(target)),
        }
        .map_err(invalid)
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

/// Field lookup also works while a card is incomplete and has no flow.
/// Return the edit guard that owns this result, never one read afterwards.
pub(super) async fn picker(
    host: &Arc<dyn crate::host::Host>,
    project: ProjectId,
    target: AnalysisScope,
    mechanic: u64,
    field: metatorio_runtime::validate::MechanicPicker,
    page: Page,
) -> Result<Value, McpError> {
    use metatorio_runtime::validate::{MechanicOptions as Options, ModuleOptions};
    let state = host.state();
    crate::app::ensure_context_for_project_offlock(state, project)
        .await
        .map_err(|e| McpError::invalid_params(e, None))?;
    let (read, row) = PlanningRead::pin(state, Some(project), Some(target), Some(mechanic), page)?;
    let guard = read.guard.as_ref().expect("project guard");
    let row = row.expect("mechanic address");
    let mut options = crate::app::read_options(row.task, row.id, field)
        .await
        .map_err(|e| McpError::invalid_params(e, None))?;
    let mut report = PageReport::default();
    if let Some(options) = &mut options {
        let names = match options {
            Options::Machine { names }
            | Options::MiningMachine { names }
            | Options::Resource { names }
            | Options::Fluid { names }
            | Options::Item { names }
            | Options::Module(ModuleOptions { names, .. }) => names,
        };
        report.trim(names, "options.names", page);
    }
    super::verify_expansion_read(host, guard)?;
    Ok(
        json!({"project":project,"target":target,"mechanic":mechanic,"picker":field,
        "options":options,"edit_guard":guard,"revision":guard.revision,"page":report.value(page)}),
    )
}

fn project_summary(project: ReadProject<'_>) -> Value {
    let (mut mechanics, mut targets) = (0, 0);
    let factories = project.factories();
    let count = factories.len();
    for (_, scope) in factories {
        mechanics += scope.len();
        targets += scope.target_count();
    }
    json!({
        "id": project.id(), "name": project.name(), "context_id": project.context_id(),
        "factories": count, "universes": project.universes().len(),
        "mechanics": mechanics, "targets": targets,
    })
}

fn factory_summary((id, factory): (FactoryId, ReadScope<'_>)) -> Value {
    let settings = factory.factory_settings().expect("ordinary factory");
    let targets: Vec<_> = (0..factory.target_count())
        .map(|index| {
            let (_, flow, amount) = factory.target(index);
            json!({"id": factory.target_id(index), "flow": flow, "amount": amount})
        })
        .collect();
    json!({
        "id": id, "name": factory.name(),
        "planet": settings.planet, "surface": settings.surface,
        "major_quality": factory.setting::<MajorQuality>().expect("committed setting"),
        "local_fields": factory.local_fields().collect::<Vec<_>>(),
        "strict_source": factory.strict_source(), "strict_sink": factory.strict_sink(),
        "mechanics": factory.len(), "targets": targets,
        "external_inputs": factory.external_input_count(),
        "target_expressions": factory.expression_count(),
    })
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
    value["factories"] = report.index("factories", page, project.factories(), factory_summary);
    value["universes"] = report.index("universes", page, project.universes(), |(id, u)| {
        json!({
            "id": id, "name": u.name(), "mechanics": u.len(), "targets":u.target_count(),
            "external_inputs":u.external_input_count(),
            "local_fields": u.local_fields().collect::<Vec<_>>(),
        })
    });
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
    let mut value = serde_json::to_value(scope.document_page(window))
        .map_err(|e| McpError::internal_error(format!("工厂序列化失败: {e}"), None))?;
    let document = value.as_object_mut().expect("scope document");
    let ordinary = scope.factory_settings().is_some();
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
    // Keep the existing contract for the two budget fields. Universe
    // budgets are part of the header. Empty lists are omitted by serde.
    if ordinary {
        report.page_key(document, "budgets", "budgets", page);
    }
    Ok(value)
}
