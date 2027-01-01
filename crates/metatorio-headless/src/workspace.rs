//! Mount the Factorio workspace and its shared document and activity hosts.
use metatorio_factorio_host::{app::FactorioEditor, host::FactorioHost};
use metatorio_game_mcp::GameServer;
use std::{path::PathBuf, sync::Arc};

/// 与 Tauri 侧一致的 bundle identifier（决定 AppData 目录，保证与 GUI 共用上下文）。
const IDENTIFIER: &str = "com.mirac.metatorio-app";

/// headless 的 FactorioHost：没有前端，事件是 no-op；应用数据目录与 Tauri 侧一致。
struct HeadlessHost {
    state: Arc<FactorioEditor>,
}

impl FactorioHost for HeadlessHost {
    fn state(&self) -> &FactorioEditor {
        &self.state
    }

    fn app_data_dir(&self) -> PathBuf {
        let base = if cfg!(target_os = "windows") {
            std::env::var_os("APPDATA").map(PathBuf::from)
        } else if cfg!(target_os = "macos") {
            std::env::var_os("HOME")
                .map(|home| PathBuf::from(home).join("Library/Application Support"))
        } else {
            std::env::var_os("XDG_DATA_HOME")
                .map(PathBuf::from)
                .or_else(|| {
                    std::env::var_os("HOME").map(|home| PathBuf::from(home).join(".local/share"))
                })
        };
        base.unwrap_or_else(|| PathBuf::from(".")).join(IDENTIFIER)
    }

    fn emit(&self, _event: &str, _payload: serde_json::Value) {}

    // MCP reads the typed command result. No WebView subscribes to a
    // second copy of the complete solution serialized as a JSON tree.
    fn publish_solution(
        &self,
        _: metatorio_factorio_host::host::WorkspaceId,
        _: &metatorio_factorio_host::host::ScopedSolution,
    ) {
    }
}

/// Both transports use the same installation and the same tool registry.
pub(super) fn server() -> Result<GameServer, String> {
    let state = Arc::new(FactorioEditor::configured(metatorio_bundle::BUNDLED)?);
    let server = GameServer::with_host(state.documents().clone())
        .with_activities(state.activities().clone())?;
    let host: Arc<dyn FactorioHost> = Arc::new(HeadlessHost { state });
    metatorio_factorio_host::app::restore_contexts(&host);
    metatorio_factorio_host::mcp::mount(server, host)
}
