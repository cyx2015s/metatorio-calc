//! Preview, solve or explicitly join a loader document to a read-only factory. Keep input as text until the selected loader
//! can validate duplicate fields, numeric literals and its own version.
use super::{AppState, CallToolResult, JsonSchema, McpError, Page, PageParams, PageReport};
use crate::activities::{Model, Outcome, Report, editor::Change};
use crate::app::{self, ActivityRequest};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

#[cfg(test)]
mod tests;

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(super) struct List {
    /// 省略时只列元数据。精确指定已安装的 ID 可取该项的 example.document。
    loader: Option<String>,
    #[serde(flatten)]
    page: PageParams,
}

// The activity crate has no schema dependency. Deserialize with the real
// Change type (including its strict object check), only describe its shape.
#[derive(JsonSchema)]
#[schemars(deny_unknown_fields)]
#[allow(dead_code)]
pub(super) struct ChangeSchema {
    id: String,
    value: String,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(super) struct Configure {
    /// 与分析工具共享的唯一任务名，用于 cancel_analysis。
    run_id: String,
    loader: String,
    /// 加载器的 UTF-8 原文。内置加载器使用 JSON 字符串，不能传文件名或解析后的对象。
    json: String,
    /// 省略或 [] 只读取字段。修改时传原字段 ID 和文本值。
    #[serde(default)]
    #[schemars(with = "Vec<ChangeSchema>")]
    changes: Vec<Change>,
    #[serde(flatten)]
    page: PageParams,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(super) struct Evaluate {
    /// 与分析工具共享的唯一任务名，用于 cancel_analysis。
    run_id: String,
    loader: String,
    /// 加载器的 UTF-8 原文，可直接传 configure_activity 的 configuration.document。
    json: String,
    request: ActivityRequest,
    /// 预览报告的 revision。求解或翻页前核对同一份完整活动模型。
    #[serde(default)]
    expected_revision: Option<String>,
    #[serde(flatten)]
    page: PageParams,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(super) struct Pack {
    run_id: String,
    loader: String,
    /// 原生输入的完整 UTF-8 文本，保留未知字段、词法及空白。
    document: String,
    /// 取自预览的 report.revision，按完整矩阵核对。
    expected_revision: String,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(super) struct Inspect {
    run_id: String,
    /// 生产模型工程包原文。不会自动执行其中标明的加载器。
    json: String,
}

pub(super) async fn pack(state: &AppState, params: Pack) -> Result<CallToolResult, McpError> {
    let project = app::prepare_activity_file(
        state,
        job(&params.run_id)?,
        params.loader,
        params.document,
        params.expected_revision,
        crate::activities::project::ActivityFile::Project,
    )
    .await
    .map_err(invalid)?;
    Ok(CallToolResult::structured(json!({
        "run_id": params.run_id, "project":project,
    })))
}

pub(super) async fn inspect(state: &AppState, params: Inspect) -> Result<CallToolResult, McpError> {
    let recovery = app::inspect_activity_project(state, job(&params.run_id)?, params.json)
        .await
        .map_err(invalid)?;
    Ok(CallToolResult::structured(json!({
        "run_id": params.run_id, "recovery":recovery,
    })))
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(super) struct Exchange {
    run_id: String,
    project: metatorio_runtime::ProjectId,
    factory: metatorio_runtime::FactoryId,
    /// 原生模型与单向交换端口。推荐把预览的 revision 放到 expected_revision。
    input: app::exchange::Input,
    /// 在其他工具中读取的工程编辑版本，传入后会在试算前核对。
    expected: Option<metatorio_runtime::EditGuard>,
    #[serde(flatten)]
    page: PageParams,
}

fn job(id: &str) -> Result<String, McpError> {
    if id.trim().is_empty() {
        return Err(invalid("run_id 不能为空"));
    }
    Ok(format!("mcp-{id}"))
}

fn invalid(message: impl Into<String>) -> McpError {
    McpError::invalid_params(message.into(), None)
}

pub(super) fn list(state: &AppState, params: List) -> Result<CallToolResult, McpError> {
    let mut loaders =
        app::activity_loaders(state).map_err(|e| McpError::internal_error(e, None))?;
    if let Some(id) = &params.loader {
        loaders.retain(|entry| &entry.id == id);
        if loaders.is_empty() {
            return Err(invalid(format!("[unknown-loader] 未安装加载器 {id:?}")));
        }
    }
    let mut pages = Pages::new(params.page);
    pages.trim("loaders", &mut loaders);
    let entries: Vec<_> = loaders
        .into_iter()
        .map(|mut entry| {
            let example = entry.example.take();
            let mut value = json!(entry);
            if let Some(example) = example {
                if params.loader.is_some() {
                    value["example"] = json!(example);
                } else {
                    value["example_label"] = json!(example.label);
                }
            }
            value
        })
        .collect();
    Ok(CallToolResult::structured(json!({
        "loaders": entries, "page": pages.finish()
    })))
}

pub(super) async fn configure(
    state: &AppState,
    params: Configure,
) -> Result<CallToolResult, McpError> {
    let mut config = app::configure_activity(
        state,
        job(&params.run_id)?,
        params.loader.clone(),
        params.json,
        params.changes,
    )
    .await
    .map_err(invalid)?;
    let mut pages = Pages::new(params.page);
    pages.trim("fields", &mut config.fields);
    let preview = config.preview.map(|report| pages.report(report));
    Ok(CallToolResult::structured(json!({
        "run_id": params.run_id,
        "loader": params.loader,
        "configuration": {
            "fields": config.fields, "document": config.document, "preview": preview,
        },
        "page": pages.finish(),
    })))
}

pub(super) async fn evaluate(
    state: &AppState,
    params: Evaluate,
) -> Result<CallToolResult, McpError> {
    let report = app::evaluate_activity_catalog_at(
        state,
        job(&params.run_id)?,
        params.json,
        params.request,
        params.loader.clone(),
        params.expected_revision,
    )
    .await
    .map_err(invalid)?;
    let mut pages = Pages::new(params.page);
    Ok(CallToolResult::structured(json!({
        "run_id": params.run_id, "loader": params.loader,
        "report": pages.report(report), "page": pages.finish(),
    })))
}

pub(super) async fn exchange(
    state: &AppState,
    params: Exchange,
) -> Result<CallToolResult, McpError> {
    let mut output = app::exchange::analyze(
        state,
        job(&params.run_id)?,
        params.project,
        params.factory,
        params.input,
        params.expected,
    )
    .await
    .map_err(invalid)?;
    let mut pages = Pages::new(params.page);
    let report = &mut output.report;
    pages.trim("mechanics", &mut report.mechanics);
    pages.trim("supplies", &mut report.supplies);
    pages.trim("limits", &mut report.limits);
    pages.trim("ports", &mut report.ports);
    pages.trim("activities", &mut report.activities);
    pages.trim("activity_units", &mut output.activity_units);
    pages.trim("rows", &mut report.rows);
    pages.trim("row_units", &mut output.row_units);
    Ok(CallToolResult::structured(json!({
        "run_id":params.run_id,"exchange":output,"page":pages.finish(),
    })))
}

struct Pages {
    page: Page,
    report: PageReport,
    omitted: serde_json::Map<String, Value>,
}

impl Pages {
    fn new(params: PageParams) -> Self {
        Self {
            page: params.resolve(),
            report: PageReport::default(),
            omitted: Default::default(),
        }
    }

    fn trim<T>(&mut self, name: &str, entries: &mut Vec<T>) {
        let total = entries.len();
        self.report.trim(entries, name, self.page);
        self.omitted
            .insert(name.into(), json!(total - entries.len()));
    }

    fn report(&mut self, report: Report) -> PagedReport {
        let revision = report.revision().to_owned();
        let (version, model, mut outcome) = report.into_parts();
        // Each visible activity keeps every term. Never page assumptions,
        // aggregate costs, diagnostic details or a native export payload.
        match &mut outcome {
            Outcome::Preview {
                rows, activities, ..
            } => {
                self.trim("rows", rows);
                self.trim("activities", activities);
            }
            Outcome::Solved {
                rows, activities, ..
            } => {
                self.trim("rows", rows);
                self.trim("activities", activities);
            }
        }
        PagedReport {
            version,
            revision,
            model,
            outcome,
        }
    }

    fn finish(self) -> Value {
        let mut value = self.report.value(self.page);
        value["omitted"] = Value::Object(self.omitted);
        if !self.report.truncated.is_empty() {
            value["hint"] = json!(
                "各集合独立分页，omitted 是本页未展示的条数。调整 offset / limit 翻页。编辑和求解会重新执行，请沿用相同文档与参数，换用新的 run_id。evaluate_activity_catalog 可传 expected_revision 核对完整模型。"
            );
        }
        value
    }
}

#[derive(Serialize)]
struct PagedReport {
    version: u32,
    revision: String,
    model: Model,
    #[serde(flatten)]
    outcome: Outcome,
}
