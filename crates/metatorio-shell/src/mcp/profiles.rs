//! UI and remote sessions use the same installed, immutable compiler set.
//! A remote caller never supplies a manifest, filesystem path or script.
use super::{
    CallToolResult, Host, JsonSchema, McpError, PageParams, PageReport, activities::ChangeSchema,
};
use crate::{activities::editor::Change, app, profiles::ProfilePreview};
use serde::Deserialize;
use serde_json::json;
use std::sync::Arc;

#[cfg(test)]
mod tests;

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct Input {
    /// 采集时的原始游戏数据 ID，不能使用已应用规则的副本。
    base_context: String,
    /// 以下两项二选一。游戏导出的 UTF-8 采集记录原文，不能传路径。
    capture: Option<String>,
    /// 已登记可重放副本的 ID。用 list_contexts 查询。
    source_context: Option<String>,
    /// 从预览里取 field.id 与所选选项的 value。每次都以原始输入为起点。
    #[serde(default)]
    #[schemars(with = "Vec<ChangeSchema>")]
    changes: Vec<Change>,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(super) struct Preview {
    input: Input,
    /// 按字段 ID、标签、选项值、说明、配方或设备名过滤。只影响显示。
    query: Option<String>,
    #[serde(flatten)]
    page: PageParams,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(super) struct Publish {
    input: Input,
    /// preview_profile 返回的 rules_revision。覆盖全部字段，不受分页影响。
    expected_revision: String,
}

fn invalid(message: impl Into<String>) -> McpError {
    McpError::invalid_params(message.into(), None)
}

async fn compile(host: &Arc<dyn Host>, params: Input) -> Result<ProfilePreview, McpError> {
    let worker = host.clone();
    tokio::task::spawn_blocking(move || {
        let state = worker.state();
        let text = match (params.capture, params.source_context) {
            (Some(text), None) => text,
            (None, Some(id)) => app::profile_rules(state, &id)?,
            _ => return Err("请指定 capture 或 source_context 其中一项".to_owned()),
        };
        state
            .profile_compilers()?
            .preview(&params.base_context, &text, params.changes)
    })
    .await
    .map_err(|err| McpError::internal_error(err.to_string(), None))?
    .map_err(invalid)
}

fn revision(rules: &str) -> String {
    format!("{:032x}", xxhash_rust::xxh3::xxh3_128(rules.as_bytes()))
}

pub(super) async fn preview(
    host: &Arc<dyn Host>,
    params: Preview,
) -> Result<CallToolResult, McpError> {
    let mut view = compile(host, params.input).await?;
    let rules_revision = view.rules.take().as_deref().map(revision);
    if let Some(query) = params.query.filter(|q| !q.trim().is_empty()) {
        let query = query.trim().to_lowercase();
        view.fields
            .retain(|item| item.search_text().contains(&query));
    }
    let page = params.page.resolve();
    let mut report = PageReport::default();
    report.trim(&mut view.fields, "fields", page);
    Ok(CallToolResult::structured(json!({
        "base_context":view.base_context,"save":view.save,"force":view.force,
        "revision":view.revision,"providers":view.providers,"fields":view.fields,
        "notes":view.notes,"blocked":view.blocked,
        "rules_revision":rules_revision,"page":report.value(page),
    })))
}

pub(super) async fn publish(
    host: &Arc<dyn Host>,
    params: Publish,
) -> Result<CallToolResult, McpError> {
    let view = compile(host, params.input).await?;
    let base = view.base_context.clone();
    let rules = view.into_rules().map_err(invalid)?;
    if revision(&rules) != params.expected_revision {
        return Err(invalid(
            "升级规则与预览版本不同，请重新调用 preview_profile",
        ));
    }
    let context = app::install_profile(host, base, rules)
        .await
        .map_err(invalid)?;
    Ok(CallToolResult::structured(json!({"context":context})))
}
