//! One MCP handler per installation. Tools contributed by additional hosts
//! share discovery, selection, invocation and the document host's task IDs.
#![forbid(unsafe_code)]

#[cfg(feature = "activities")]
mod activities;
mod documents;
pub mod paging;
mod tabs;
#[cfg(feature = "http")]
mod transport;

pub use documents::{AnalysisCancellation, GameRun, InlineData};
#[cfg(feature = "http")]
pub use transport::{
    DEFAULT_MCP_BIND, DEFAULT_MCP_PORT, MCP_PATH, ServerConfig, resolve_bind, serve, spawn_server,
};

use metatorio_games::Games;
use metatorio_workspace::DocumentHost;
use rmcp::{
    ErrorData as McpError, ServerHandler,
    handler::server::{
        router::tool::{ToolRoute, ToolRouter},
        tool::ToolCallContext,
    },
    model::CallToolRequestParams,
    tool_handler,
};
use std::sync::Arc;

/// All cancellable tools on this transport share a namespace. Reserve
/// four of the task group's 128 ID bytes for its transport prefix.
pub fn analysis_job(id: &str) -> Result<String, McpError> {
    if id.trim().is_empty() || id.len() > 124 {
        return Err(McpError::invalid_params("无效的分析 run_id", None));
    }
    Ok(format!("mcp-{id}"))
}

/// Clones share an immutable set of installed routes. Mount extensions before
/// applying a selection so a request can never enable an unregistered tool.
#[derive(Clone)]
pub struct GameServer {
    host: Arc<DocumentHost>,
    tools: Arc<ToolRouter<Self>>,
}

impl GameServer {
    /// Detached tools can evaluate inline copies but have no file authority.
    pub fn new(games: Games) -> Self {
        Self::with_host(Arc::new(DocumentHost::new(games)))
    }

    /// Share cancellation and game services without granting file authority.
    pub fn with_host(host: Arc<DocumentHost>) -> Self {
        Self {
            host,
            tools: Arc::new(Self::document_tools()),
        }
    }

    /// Explicit opt-in to live tabs and local file writes, before tool selection.
    pub fn with_tabs(self) -> Result<Self, String> {
        self.register(Self::tab_tools(), |server| {
            std::future::ready(server.clone())
        })
    }

    pub fn documents(&self) -> &Arc<DocumentHost> {
        &self.host
    }

    /// Bind a typed rmcp router to its receiver. Construct the receiver
    /// from the restricted server so tool hints honor the active selection.
    pub fn register<S, F>(
        mut self,
        routes: ToolRouter<S>,
        acquire: impl Fn(&GameServer) -> F + Send + Sync + Clone + 'static,
    ) -> Result<Self, String>
    where
        S: Send + Sync + 'static,
        F: Future<Output = S> + Send + 'static,
    {
        let tools = Arc::make_mut(&mut self.tools);
        for route in routes {
            if tools.has_route(route.name()) {
                return Err(format!("MCP 工具重复注册：{}", route.name()));
            }
            let acquire = acquire.clone();
            let invoke = route.call;
            tools.add_route(ToolRoute::new_dyn(route.attr, move |cx| {
                let service = acquire(cx.service);
                let invoke = invoke.clone();
                Box::pin(async move {
                    let service = service.await;
                    // rmcp's context is non-exhaustive. Keep the original
                    // request context and all arguments, including retry state.
                    let mut request = CallToolRequestParams::new(cx.name);
                    request.arguments = cx.arguments;
                    request.input_responses = cx.input_responses;
                    request.request_state = cx.request_state;
                    invoke(ToolCallContext::new(&service, request, cx.request_context)).await
                })
            }));
        }
        Ok(self)
    }

    pub fn has_tool(&self, name: &str) -> bool {
        self.tools.has_route(name)
    }

    pub fn tool_names(&self) -> Vec<String> {
        let mut names: Vec<_> = self.tools.map.keys().map(ToString::to_string).collect();
        names.sort_unstable();
        names
    }

    /// Empty or "all" retains every mounted tool. Reject unknown names even
    /// alongside "all" so a typo cannot accidentally expose additional tools.
    pub fn select(mut self, requested: &[String]) -> Result<Self, String> {
        let mut wanted = Vec::new();
        let mut all = false;
        for name in requested.iter().map(|s| s.trim()).filter(|s| !s.is_empty()) {
            if name.eq_ignore_ascii_case("all") {
                all = true;
            } else if self.has_tool(name) {
                wanted.push(name);
            } else {
                return Err(format!(
                    "--mcp-tools 中的工具 {name} 不存在、未挂载或已禁用。可用工具：{}（或写 all / 留空表示全部）",
                    self.tool_names().join("、")
                ));
            }
        }
        if !all && !wanted.is_empty() {
            Arc::make_mut(&mut self.tools)
                .map
                .retain(|name, _| wanted.contains(&name.as_ref()));
        }
        Ok(self)
    }
}

#[tool_handler(router = self.tools)]
impl ServerHandler for GameServer {}

/// Serve the existing registration over the process' standard streams.
#[cfg(feature = "stdio")]
pub async fn stdio(server: GameServer) -> Result<(), String> {
    use rmcp::ServiceExt;
    let service = server
        .serve(rmcp::transport::stdio())
        .await
        .map_err(|e| e.to_string())?;
    service.waiting().await.map_err(|e| e.to_string())?;
    Ok(())
}
