//! Choose the installation once, independently of its transport.
use metatorio_game_mcp::GameServer;

#[cfg(feature = "workspace")]
use crate::workspace::server;

#[cfg(not(feature = "workspace"))]
fn server() -> Result<GameServer, String> {
    #[cfg(feature = "catalog")]
    {
        use metatorio_activity_io::host::ActivityHost;
        let installation = metatorio_bundle::CATALOG.configured();
        let server = GameServer::new(installation.games?);
        let activities =
            ActivityHost::new(server.documents().tasks().clone(), installation.loaders);
        server.with_activities(activities.into())
    }
    #[cfg(not(feature = "catalog"))]
    {
        Ok(GameServer::new(metatorio_bundle::configured_games()?))
    }
}

pub(super) fn run<F: Future<Output = Result<(), String>>>(
    start: impl FnOnce(GameServer) -> F,
) -> Result<(), String> {
    let server = server()?;
    tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .map_err(|e| e.to_string())?
        .block_on(start(server))
}

#[cfg(feature = "http")]
#[derive(Debug, clap::Args)]
pub(super) struct Http {
    /// MCP 监听地址：默认 127.0.0.1（只有本机能连）。
    #[arg(long, env = "METATORIO_MCP_BIND", default_value = metatorio_game_mcp::DEFAULT_MCP_BIND)]
    mcp_bind: String,

    /// MCP 端点端口。
    #[arg(long, env = "METATORIO_MCP_PORT", default_value_t = metatorio_game_mcp::DEFAULT_MCP_PORT)]
    pub(super) mcp_port: u16,

    /// 额外允许的 Host（可重复，或一个逗号分隔的环境变量）。
    #[arg(
        long = "mcp-allow-host",
        env = "METATORIO_MCP_ALLOW_HOSTS",
        value_delimiter = ','
    )]
    mcp_allow_hosts: Vec<String>,

    /// 对外暴露哪些 MCP 工具（逗号分隔；留空 = 全部）。
    #[arg(long = "mcp-tools", env = "METATORIO_MCP_TOOLS", value_delimiter = ',')]
    mcp_tools: Vec<String>,

    /// MCP 鉴权 token（非回环绑定时必须提供）。
    #[arg(long, env = "METATORIO_MCP_TOKEN")]
    mcp_token: Option<String>,
}

#[cfg(feature = "http")]
impl Http {
    pub(super) fn serve(self) -> Result<(), String> {
        let config = metatorio_game_mcp::ServerConfig {
            bind: self.mcp_bind,
            port: self.mcp_port,
            token: self.mcp_token,
            allow_hosts: self.mcp_allow_hosts,
            tools: self.mcp_tools,
        };
        config.validate()?;
        run(|server| metatorio_game_mcp::serve(server, config))
    }
}

#[cfg(all(test, feature = "catalog", not(feature = "workspace")))]
#[test]
fn detached_catalog_serves_its_example_and_game_tools() {
    use metatorio_activity_io::loaders::DEFAULT_ID;
    use rmcp::{
        RoleServer, ServerHandler,
        model::{CallToolRequestParams, CallToolResponse, NumberOrString},
        service::{RequestContext, serve_directly},
    };

    run(|server| async move {
        assert!(server.has_tool("game_capabilities"));
        assert!(!server.has_tool("dispatch"));
        let (wire, _client) = tokio::io::duplex(4096);
        let session = serve_directly::<RoleServer, _, _, _, _>(server.clone(), wire, None);
        let context = RequestContext::new(NumberOrString::Number(1), session.peer().clone());
        let request = CallToolRequestParams::new("activity_loaders").with_arguments(
            serde_json::Map::from_iter([("loader".into(), DEFAULT_ID.into())]),
        );
        let CallToolResponse::Complete(reply) = server.call_tool(request, context).await.unwrap()
        else {
            panic!("expected a completed catalogue lookup")
        };
        let response = reply.structured_content.unwrap();
        let loader = &response["loaders"][0];
        assert_eq!(loader["id"], DEFAULT_ID);
        assert!(loader["example"]["document"].is_string());
        Ok(())
    })
    .unwrap();
}
