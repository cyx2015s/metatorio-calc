//! Share admission, replay and completion for every idempotent MCP write.
//! The response belongs to one command family and one mounted workspace.
use super::{
    CallToolResult, Claimed, FactoryTools, McpError, RequestClaim, RequestKind, RequestSource,
    claim_request_id,
};
use metatorio_runtime::solve::WorkspaceId;
use serde_json::{Value, json};

pub(super) enum Admission {
    Start(Write),
    Replay(Value, bool),
}

pub(super) struct Write {
    pub workspace: WorkspaceId,
    claim: Option<RequestClaim>,
}

impl Write {
    pub(super) async fn begin(
        tools: &FactoryTools,
        kind: RequestKind,
        key: Option<&str>,
    ) -> Result<Admission, McpError> {
        let host = &tools.host;
        let workspace = host
            .read(|r| r.workspace_id())
            .map_err(|e| McpError::internal_error(e, None))?;
        let claim = if let Some(id) = key {
            let source = RequestSource { workspace, kind };
            match claim_request_id(&tools.session.requests, id, source).await {
                Claimed::Replay(mut payload, error) => {
                    if host
                        .read(|r| r.workspace_id())
                        .map_err(|e| McpError::internal_error(e, None))?
                        != workspace
                    {
                        return Err(McpError::invalid_params(
                            "请求执行期间工作区已更换，请核对当前工程",
                            Some(json!({"code":"stale-edit"})),
                        ));
                    }
                    payload["idempotent_replay"] = Value::Bool(true);
                    return Ok(Admission::Replay(payload, error));
                }
                Claimed::Own(claim) => Some(claim),
                Claimed::Conflict => {
                    return Err(McpError::invalid_params(
                        "这个 request_id 属于另一个工作区或工具。请核对原操作，为新的操作使用新编号。",
                        Some(json!({"code":"request-id-conflict"})),
                    ));
                }
                Claimed::Busy => {
                    return Err(McpError::internal_error(
                        format!("同一 request_id（{id}）的请求仍在处理中，请稍后重试"),
                        None,
                    ));
                }
                Claimed::Unavailable => {
                    return Err(McpError::internal_error("请求缓存不可用，未执行修改", None));
                }
            }
        } else {
            None
        };
        Ok(Admission::Start(Self { workspace, claim }))
    }

    pub(super) fn keyed(&self) -> bool {
        self.claim.is_some()
    }

    pub(super) fn finish(mut self, payload: &Value, changed: bool, is_error: bool) {
        // Retry a rejection, but replay even a failed autosave after a commit.
        if (changed || !is_error)
            && let Some(claim) = &mut self.claim
        {
            claim.finish(payload.clone(), is_error);
        }
    }
}

pub(super) fn response(payload: Value, error: bool) -> CallToolResult {
    let mut result = CallToolResult::structured(payload);
    if error {
        result.is_error = Some(true);
    }
    result
}
