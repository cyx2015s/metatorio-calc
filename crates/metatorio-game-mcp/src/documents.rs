//! Read and edit native copies without acquiring a live editor.
use super::{GameServer, analysis_job};
use metatorio_games::{EditRequest, GameSelection, Games, Source};
use rmcp::{
    ErrorData as McpError, handler::server::wrapper::Parameters, model::CallToolResult, tool,
    tool_router,
};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

/// Inline companion data. Paths are never interpreted by a detached operation.
#[derive(Deserialize, JsonSchema)]
#[serde(untagged, deny_unknown_fields)]
pub enum InlineData {
    Text(String),
    /// Standard Base64 with padding.
    Binary {
        base64: String,
    },
}

impl InlineData {
    fn into_bytes(self) -> Result<Vec<u8>, String> {
        use base64::Engine;
        match self {
            Self::Text(text) => Ok(text.into_bytes()),
            Self::Binary { base64 } => base64::engine::general_purpose::STANDARD
                .decode(base64)
                .map_err(|e| format!("配套数据的 Base64 编码无效，{e}")),
        }
    }
}

/// Request-scoped inline input, with no access to an active document.
#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct GameRun<T = metatorio_games::Request> {
    /// Shared cancellation key, unique among running analyses.
    pub run_id: String,
    pub request: T,
    /// Native text, never decoded as a JSON object by the caller.
    pub document: String,
    /// Optional companion bytes. Supply UTF-8 text or a {"base64":"..."} object.
    pub data: Option<InlineData>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct AnalysisCancellation {
    pub run_id: String,
}

#[tool_router(router = document_tools, vis = "pub(super)")]
impl GameServer {
    #[tool(
        description = "列出当前宿主的游戏、文档结构、可选功能及实现。只可调用带 input_schema 的功能。"
    )]
    async fn game_capabilities(&self) -> Result<CallToolResult, McpError> {
        let games = self
            .documents()
            .games()
            .map_err(|e| McpError::internal_error(e, None))?;
        Ok(CallToolResult::structured(
            serde_json::json!({"games":games.descriptors()}),
        ))
    }

    #[tool(
        description = "获取原生示例 document。用 game_capabilities 查看 document.has_example，传 game 和可选的 selection JSON 字符串。示例随加载器变化，有些选择没有示例。继续 evaluate_game 时沿用选择并提供所需配套数据。"
    )]
    async fn game_example(
        &self,
        Parameters(target): Parameters<GameSelection>,
    ) -> Result<CallToolResult, McpError> {
        let games = self
            .documents()
            .games()
            .map_err(|e| McpError::internal_error(e, None))?;
        let document = games
            .example(&target.game, target.selection.as_deref().unwrap_or("{}"))
            .map_err(|e| McpError::invalid_params(e, None))?;
        Ok(CallToolResult::structured(
            serde_json::json!({"document": document}),
        ))
    }

    #[tool(
        description = "只读运行一个游戏原生文档。用 game_capabilities 发现参数。document 传原文，data 传原文或含 base64 字段的对象，selection 和 input 传 JSON 字符串。不填 capability 时执行基础求解。任务可以用 cancel_analysis 取消。"
    )]
    async fn evaluate_game(
        &self,
        Parameters(run): Parameters<GameRun>,
    ) -> Result<CallToolResult, McpError> {
        self.native_game(run, Games::execute).await
    }

    #[tool(
        description = "导出 game_capabilities 中 document.writable 为 true 的游戏原生文档副本。request 只传 game 和可选的 selection JSON 字符串。document 传原文，data 传原文或含 base64 字段的对象。无需编辑器或求解，不写磁盘。导入可能修复原文，请核对 warnings，重开 document 时使用返回的 selection 和原配套数据。"
    )]
    async fn copy_game_document(
        &self,
        Parameters(run): Parameters<GameRun<GameSelection>>,
    ) -> Result<CallToolResult, McpError> {
        self.native_game(run, Games::save_copy).await
    }

    #[tool(
        description = "对提交的原生文档副本执行一次编辑或生成方案。查看 game_capabilities 的 write。editor 和 worksheet 先用 evaluate_game 读取表单或工作表。worksheet 一次提交非空数组，每项为 set 或 remove，所有行号均以原工作表为准。proposal 按 input_schema 传参，一次生成 result 和对应副本。三者都用 input JSON 字符串。配套数据可用原文或含 base64 字段的对象。返回 changed、原文导入警告 source_warnings、saved.document、saved.selection 和编辑后警告 saved.warnings。请先核对两组警告。不会写入磁盘或更改桌面工程。"
    )]
    async fn edit_game_copy(
        &self,
        Parameters(run): Parameters<GameRun<EditRequest>>,
    ) -> Result<CallToolResult, McpError> {
        self.native_game(run, Games::edit_copy).await
    }

    #[tool(description = "按 run_id 取消当前宿主中运行的游戏文档或分析任务，或释放保留的预览。")]
    async fn cancel_analysis(
        &self,
        Parameters(params): Parameters<AnalysisCancellation>,
    ) -> Result<CallToolResult, McpError> {
        self.documents()
            .tasks()
            .cancel(&analysis_job(&params.run_id)?)
            .map_err(|e| McpError::internal_error(e, None))?;
        Ok(CallToolResult::structured(
            serde_json::json!({"run_id":params.run_id}),
        ))
    }
}

impl GameServer {
    /// Run an inline operation off the transport thread. Reserve the ID
    /// before decoding binary data. Dropping the request cancels its task.
    async fn native_game<T: Send + 'static, R: Serialize + Send + 'static>(
        &self,
        run: GameRun<T>,
        invoke: impl FnOnce(&Games, Source<'_>, &T) -> Result<R, String> + Send + 'static,
    ) -> Result<CallToolResult, McpError> {
        let id = analysis_job(&run.run_id)?;
        let host = self.documents();
        let invalid = |e: String| McpError::invalid_params(e, None);
        let games = host.games().map_err(invalid)?;
        let reply = host
            .tasks()
            .begin(&id)
            .map_err(invalid)?
            .compute(move || {
                let data = run.data.map(InlineData::into_bytes).transpose()?;
                invoke(
                    &games,
                    Source {
                        document: &run.document,
                        data: data.as_deref(),
                    },
                    &run.request,
                )
            })
            .await
            .map_err(invalid)?;
        Ok(CallToolResult::structured(
            serde_json::to_value(reply)
                .map_err(|e| McpError::internal_error(e.to_string(), None))?,
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[tokio::test]
    async fn native_game_receives_exact_companion_bytes_and_rejects_paths() {
        let mcp = GameServer::new(Games::default());
        fn read(data: serde_json::Value) -> serde_json::Result<GameRun> {
            serde_json::from_value(json!({
                "run_id":"binary-test", "document":"sample",
                "data":data, "request":{"game":"third-party"}
            }))
        }
        for (data, expected) in [
            (json!("✓"), "✓".as_bytes().to_vec()),
            (json!({"base64":"AP+A"}), vec![0, 255, 128]),
            (json!({"base64":""}), vec![]),
        ] {
            let result = mcp
                .native_game(read(data).unwrap(), |_, source, _| {
                    Ok(json!({"bytes":source.data}))
                })
                .await
                .unwrap();
            assert_eq!(result.structured_content.unwrap()["bytes"], json!(expected));
        }
        for rejected in [
            json!({"path":"hidden"}),
            json!({"base64":"AA==","path":"hidden"}),
            json!([1, 2, 3]),
        ] {
            assert!(read(rejected).is_err());
        }
        let err = mcp
            .native_game::<_, ()>(read(json!({"base64":"AB=="})).unwrap(), |_, _, _| {
                panic!("a noncanonical encoding cannot reach a loader")
            })
            .await
            .unwrap_err();
        assert!(err.message.contains("Base64"), "{err:?}");
    }
}
