//! Independent activity models use the same task group, selection and transport as native documents.
use crate::{
    GameServer, analysis_job,
    paging::{PageParams, Pages},
};
use metatorio_activity_io::{
    Model, Outcome, Report,
    editor::Change,
    host::{self, ActivityHost, ActivityRequest},
};
use rmcp::{
    ErrorData as McpError, handler::server::wrapper::Parameters, model::CallToolResult, tool,
    tool_router,
};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::sync::Arc;

impl GameServer {
    pub fn with_activities(self, host: Arc<ActivityHost>) -> Result<Self, String> {
        if !self.documents().tasks().same_instance(host.tasks()) {
            return Err("活动与游戏文档须共用同一任务组".into());
        }
        self.register(Activities::tools(), move |_| {
            std::future::ready(Activities(host.clone()))
        })
    }
}

struct Activities(Arc<ActivityHost>);

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct List {
    /// 省略时只列元数据。精确指定已安装的 ID 可取该项的 example.document。
    loader: Option<String>,
    #[serde(flatten)]
    page: PageParams,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct Configure {
    /// 与分析工具共享的唯一任务名，用于 cancel_analysis。
    run_id: String,
    loader: String,
    /// 加载器的 UTF-8 原文。内置加载器使用 JSON 字符串，不能传文件名或解析后的对象。
    json: String,
    /// 省略或 [] 只读取字段。修改时传原字段 ID 和文本值。
    #[serde(default)]
    changes: Vec<Change>,
    #[serde(flatten)]
    page: PageParams,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct Evaluate {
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
struct Pack {
    run_id: String,
    loader: String,
    /// 原生输入的完整 UTF-8 文本，保留未知字段、词法及空白。
    document: String,
    /// 取自预览的 report.revision，按完整矩阵核对。
    expected_revision: String,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct Inspect {
    run_id: String,
    /// 生产模型工程包原文。不会自动执行其中标明的加载器。
    json: String,
}

fn invalid(message: impl Into<String>) -> McpError {
    McpError::invalid_params(message.into(), None)
}

#[tool_router(router = tools)]
impl Activities {
    #[tool(
        description = "列出已安装的独立活动模型加载器。仅指定 loader 时返回该加载器的样例原文（如有）。"
    )]
    async fn activity_loaders(
        &self,
        Parameters(params): Parameters<List>,
    ) -> Result<CallToolResult, McpError> {
        let mut loaders =
            host::activity_loaders(&self.0).map_err(|e| McpError::internal_error(e, None))?;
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

    #[tool(
        description = "读取独立活动模型的参数，或批量修改后返回新 JSON 字符串和预览。用 activity_loaders 查 loader。不读路径，不改工程。"
    )]
    async fn configure_activity(
        &self,
        Parameters(params): Parameters<Configure>,
    ) -> Result<CallToolResult, McpError> {
        let mut config = host::configure_activity(
            &self.0,
            analysis_job(&params.run_id)?,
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

    #[tool(
        description = "用已安装的 loader 预览或求解独立 JSON 文档。先用 preview 核对单位和假设，接受近似后才可设 allow_approximate=true。行和活动独立分页，单列系数完整，不改工程。"
    )]
    async fn evaluate_activity_catalog(
        &self,
        Parameters(params): Parameters<Evaluate>,
    ) -> Result<CallToolResult, McpError> {
        let report = host::evaluate_activity_catalog_at(
            &self.0,
            analysis_job(&params.run_id)?,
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

    #[tool(
        description = "将原生文档与全部活动候选打包为可离线复算的工程文本。必须传之前预览的 expected_revision。不会保存到磁盘或记录近似授权。"
    )]
    async fn pack_activity_project(
        &self,
        Parameters(params): Parameters<Pack>,
    ) -> Result<CallToolResult, McpError> {
        let project = host::prepare_activity_file(
            &self.0,
            analysis_job(&params.run_id)?,
            params.loader,
            params.document,
            params.expected_revision,
            metatorio_activity_io::project::ActivityFile::Project,
        )
        .await
        .map_err(invalid)?;
        Ok(CallToolResult::structured(json!({
            "run_id": params.run_id, "project":project,
        })))
    }

    #[tool(
        description = "检查生产模型工程文本并取回原文 source 与冻结模型 catalog。不执行原生加载器。恢复原生编辑前需 state=matching，再用 revision 验证预览。"
    )]
    async fn inspect_activity_project(
        &self,
        Parameters(params): Parameters<Inspect>,
    ) -> Result<CallToolResult, McpError> {
        let recovery =
            host::inspect_activity_project(&self.0, analysis_job(&params.run_id)?, params.json)
                .await
                .map_err(invalid)?;
        Ok(CallToolResult::structured(json!({
            "run_id": params.run_id, "recovery":recovery,
        })))
    }
}

impl Pages {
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
}

#[derive(Serialize)]
struct PagedReport {
    version: u32,
    revision: String,
    model: Model,
    #[serde(flatten)]
    outcome: Outcome,
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn approval_and_inline_inputs_are_explicit() {
        let query = json!({"loader":"mill", "json":"{}", "run_id":"q", "request":"preview"});
        let mut invalid = query.clone();
        invalid["json"] = json!({"schema":1});
        assert!(serde_json::from_value::<Evaluate>(invalid).is_err());
        for key in ["script", "path", "manifest"] {
            let mut invalid = query.clone();
            invalid[key] = json!("mill.lua");
            assert!(
                serde_json::from_value::<Evaluate>(invalid).is_err(),
                "{key}"
            );
        }
        for request in [
            json!({"full":[null,true]}),
            json!({"full":{"allow_approximate":true,"solver":"rust-based"}}),
            json!({"full":{"allow_approximate":false,"path":"adapter.json"}}),
            json!({"column-generation":{}}),
        ] {
            let mut invalid = query.clone();
            invalid["request"] = request;
            assert!(serde_json::from_value::<Evaluate>(invalid).is_err());
        }
        for bad in [
            json!(["/water_mB_s", "30"]),
            json!({"id":"/water_mB_s","value":30}),
        ] {
            assert!(
                serde_json::from_value::<Configure>(json!({
                    "loader":"mill", "json":"{}", "run_id":"q", "changes":[bad]
                }))
                .is_err()
            );
        }
        assert!(
            serde_json::from_value::<Inspect>(json!({
                "run_id":"a","json":"{}","script":"malformed.lua"
            }))
            .is_err()
        );
    }
}
