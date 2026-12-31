//! Detached document tools. Pass [GameServer] to an rmcp transport or
//! implement [GameTools] on a larger server and merge its tool routers.
//! No transport, application directory or particular game is installed here.
#![forbid(unsafe_code)]

use metatorio_games::{EditRequest, GameSelection, Games, Source};
use metatorio_workspace::DocumentHost;
use rmcp::{
    ErrorData as McpError, ServerHandler,
    handler::server::{
        common::{schema_for_empty_input, schema_for_input},
        router::tool::{ToolRoute, ToolRouter},
        wrapper::Parameters,
    },
    model::{CallToolResult, Tool},
    tool_handler,
};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use std::{future::Future, pin::Pin, sync::Arc};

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

/// All cancellable tools on this transport share a namespace. Reserve
/// four of the task group's 128 ID bytes for its transport prefix.
pub fn analysis_job(id: &str) -> Result<String, McpError> {
    if id.trim().is_empty() || id.len() > 124 {
        return Err(McpError::invalid_params("无效的分析 run_id", None));
    }
    Ok(format!("mcp-{id}"))
}

pub type ToolCall<'a> = Pin<Box<dyn Future<Output = Result<CallToolResult, McpError>> + Send + 'a>>;

// Infer the schema from the actual handler. AsyncTool::Parameter would
// require inventing defaults for mandatory native documents and commands.
fn command<S: GameTools, T: DeserializeOwned + JsonSchema + 'static>(
    name: &'static str,
    description: &'static str,
    handler: fn(&S, Parameters<T>) -> ToolCall<'_>,
) -> ToolRoute<S> {
    let schema = schema_for_input::<Parameters<T>>()
        .unwrap_or_else(|e| panic!("invalid schema for {name}: {e}"));
    ToolRoute::new(Tool::new(name, description, schema), handler)
}

/// Provide the installation and its shared task group. The router captures
/// no host, so a server can cache, merge or filter it per installation.
pub trait GameTools: Send + Sync + Sized + 'static {
    fn game_host(&self) -> &DocumentHost;

    fn game_tools() -> ToolRouter<Self> {
        ToolRouter::<Self>::new()
            .with_route((
                Tool::new(
                    "game_capabilities",
                    "列出当前宿主的游戏、文档结构、可选功能及实现。只可调用带 input_schema 的功能。",
                    schema_for_empty_input(),
                ),
                Self::game_capabilities,
            ))
            .with_route(command(
                "game_example",
                "获取原生示例 document。用 game_capabilities 查看 document.has_example，传 game 和可选的 selection JSON 字符串。示例随加载器变化，有些选择没有示例。继续 evaluate_game 时沿用选择并提供所需配套数据。",
                Self::game_example,
            ))
            .with_route(command(
                "evaluate_game",
                "只读运行一个游戏原生文档。用 game_capabilities 发现参数。document 传原文，data 传原文或含 base64 字段的对象，selection 和 input 传 JSON 字符串。不填 capability 时执行基础求解。任务可以用 cancel_analysis 取消。",
                Self::evaluate_game,
            ))
            .with_route(command(
                "copy_game_document",
                "导出 game_capabilities 中 document.writable 为 true 的游戏原生文档副本。request 只传 game 和可选的 selection JSON 字符串。document 传原文，data 传原文或含 base64 字段的对象。无需编辑器或求解，不写磁盘。导入可能修复原文，请核对 warnings，重开 document 时使用返回的 selection 和原配套数据。",
                Self::copy_game_document,
            ))
            .with_route(command(
                "edit_game_copy",
                "对提交的原生文档副本执行一次编辑或生成方案。查看 game_capabilities 的 write。editor 和 worksheet 先用 evaluate_game 读取表单或工作表。worksheet 一次提交非空数组，每项为 set 或 remove，所有行号均以原工作表为准。proposal 按 input_schema 传参，一次生成 result 和对应副本。三者都用 input JSON 字符串。配套数据可用原文或含 base64 字段的对象。返回 changed、原文导入警告 source_warnings、saved.document、saved.selection 和编辑后警告 saved.warnings。请先核对两组警告。不会写入磁盘或更改桌面工程。",
                Self::edit_game_copy,
            ))
            .with_route(command(
                "cancel_analysis",
                "按 run_id 取消当前宿主中运行的游戏文档或分析任务，或释放保留的预览。",
                Self::cancel_analysis,
            ))
    }

    fn game_capabilities(&self) -> ToolCall<'_> {
        Box::pin(async move {
            let games = self
                .game_host()
                .games()
                .map_err(|e| McpError::internal_error(e, None))?;
            Ok(CallToolResult::structured(
                serde_json::json!({"games":games.descriptors()}),
            ))
        })
    }

    fn game_example(&self, Parameters(target): Parameters<GameSelection>) -> ToolCall<'_> {
        Box::pin(async move {
            let games = self
                .game_host()
                .games()
                .map_err(|e| McpError::internal_error(e, None))?;
            let document = games
                .example(&target.game, target.selection.as_deref().unwrap_or("{}"))
                .map_err(|e| McpError::invalid_params(e, None))?;
            Ok(CallToolResult::structured(
                serde_json::json!({"document": document}),
            ))
        })
    }

    fn evaluate_game(&self, Parameters(run): Parameters<GameRun>) -> ToolCall<'_> {
        self.native_game(run, Games::execute)
    }

    fn copy_game_document(
        &self,
        Parameters(run): Parameters<GameRun<GameSelection>>,
    ) -> ToolCall<'_> {
        self.native_game(run, Games::save_copy)
    }

    fn edit_game_copy(&self, Parameters(run): Parameters<GameRun<EditRequest>>) -> ToolCall<'_> {
        self.native_game(run, Games::edit_copy)
    }

    fn cancel_analysis(
        &self,
        Parameters(params): Parameters<AnalysisCancellation>,
    ) -> ToolCall<'_> {
        Box::pin(async move {
            self.game_host()
                .tasks()
                .cancel(&analysis_job(&params.run_id)?)
                .map_err(|e| McpError::internal_error(e, None))?;
            Ok(CallToolResult::structured(
                serde_json::json!({"run_id":params.run_id}),
            ))
        })
    }

    /// Run an inline operation off the transport thread. Reserve the ID
    /// before decoding binary data. Dropping the request cancels its task.
    fn native_game<T: Send + 'static, R: Serialize + Send + 'static>(
        &self,
        run: GameRun<T>,
        invoke: impl FnOnce(&Games, Source<'_>, &T) -> Result<R, String> + Send + 'static,
    ) -> ToolCall<'_> {
        Box::pin(async move {
            let id = analysis_job(&run.run_id)?;
            let host = self.game_host();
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
        })
    }
}

/// Standalone handler. Clones share one installation and cancellation table.
#[derive(Clone)]
pub struct GameServer {
    host: Arc<DocumentHost>,
    tools: Arc<ToolRouter<Self>>,
}

impl GameServer {
    pub fn new(games: Games) -> Self {
        Self::with_host(Arc::new(DocumentHost::new(games)))
    }

    pub fn with_host(host: Arc<DocumentHost>) -> Self {
        Self {
            host,
            tools: Arc::new(Self::game_tools()),
        }
    }
}

impl GameTools for GameServer {
    fn game_host(&self) -> &DocumentHost {
        &self.host
    }
}

#[tool_handler(router = self.tools)]
impl ServerHandler for GameServer {}
