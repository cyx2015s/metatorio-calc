//! Only live-workspace servers install these tools. A client must echo
//! the same publication as the one shown in its open/save/close review.
use super::{GameServer, McpError};
use metatorio_workspace::{GameDocumentTicket, TabStamp};
use rmcp::{handler::server::wrapper::Parameters, model::CallToolResult, tool, tool_router};
use schemars::JsonSchema;
use serde::Deserialize;
use serde_json::{Value, json};

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct Save {
    /// 原样传回 workspace_tabs 给出的 expected。
    expected: TabStamp,
    /// 留空写入已绑定文件。另存为时指定本机目标路径，成功后修改会写入新文件。
    path: Option<std::path::PathBuf>,
    /// 仅在保存成功且内容未再改变时关闭。
    #[serde(default)]
    close: bool,
}
#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct Close {
    expected: TabStamp,
}

fn tab(ticket: &GameDocumentTicket) -> Value {
    json!({"title":ticket.title,"expected":ticket.stamp(),"file":ticket.file,
            "can_undo":ticket.can_undo,"can_redo":ticket.can_redo})
}

fn rejected(message: String) -> McpError {
    McpError::invalid_params(message, None)
}

#[tool_router(router=tab_tools,vis="pub(super)")]
impl GameServer {
    #[tool(
        description = "查看当前窗口的标签页、未保存标记和文件状态。读到的 expected 只对这一版标签页和文件绑定有效。"
    )]
    async fn workspace_tabs(&self) -> Result<CallToolResult, McpError> {
        let host = self.documents().clone();
        let tabs = tokio::task::spawn_blocking(move || host.read_tabs())
            .await
            .map_err(|e| McpError::internal_error(e.to_string(), None))?
            .map_err(rejected)?;
        Ok(CallToolResult::structured(
            json!({"editors":tabs.editors,"tabs":tabs.tabs.iter().map(tab).collect::<Vec<_>>()}),
        ))
    }

    #[tool(
        description = "将一个标签页保存到已绑定文件，或用 path 另存为。原样传回 workspace_tabs 的 expected。close=true 时保存后关闭。过期或冲突请重新核对。"
    )]
    async fn save_tab(
        &self,
        Parameters(Save {
            expected,
            path,
            close,
        }): Parameters<Save>,
    ) -> Result<CallToolResult, McpError> {
        let saved = self
            .documents()
            .persist_tab(expected, path, close)
            .await
            .map_err(rejected)?;
        Ok(CallToolResult::structured(if close {
            json!({"closed":true})
        } else {
            tab(&saved)
        }))
    }

    #[tool(
        description = "放弃未保存修改并关闭标签页，不删除文件。原样传回 workspace_tabs 的 expected。要先保存请使用 save_tab 的 close 选项。"
    )]
    async fn close_tab(
        &self,
        Parameters(Close { expected }): Parameters<Close>,
    ) -> Result<CallToolResult, McpError> {
        let host = self.documents().clone();
        tokio::task::spawn_blocking(move || host.close_tab(&expected))
            .await
            .map_err(|e| McpError::internal_error(e.to_string(), None))?
            .map_err(rejected)?;
        Ok(CallToolResult::structured(json!({"closed":true})))
    }
}
