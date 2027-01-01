//! Stateless HTTP transport for a mounted server.
use super::GameServer;
use axum::{
    Router,
    extract::{Request, State},
    http::StatusCode,
    middleware::{self, Next},
    response::{IntoResponse, Response},
};
use rmcp::transport::streamable_http_server::{
    StreamableHttpServerConfig, StreamableHttpService, session::local::LocalSessionManager,
};
use std::net::{IpAddr, SocketAddr, TcpListener};

pub const DEFAULT_MCP_BIND: &str = "127.0.0.1";
pub const DEFAULT_MCP_PORT: u16 = 8765;
pub const MCP_PATH: &str = "/mcp";

#[derive(Clone)]
#[cfg_attr(feature = "http-cli", derive(clap::Args))]
pub struct ServerConfig {
    /// 监听地址。非回环地址必须同时设置 --mcp-token。
    #[cfg_attr(feature = "http-cli", arg(long = "mcp-bind", env = "METATORIO_MCP_BIND", default_value = DEFAULT_MCP_BIND))]
    pub bind: String,
    /// MCP 端口。
    #[cfg_attr(feature = "http-cli", arg(long = "mcp-port", env = "METATORIO_MCP_PORT", default_value_t = DEFAULT_MCP_PORT))]
    pub port: u16,
    /// 访问令牌，仅回环地址允许省略。
    #[cfg_attr(
        feature = "http-cli",
        arg(
            long = "mcp-token",
            env = "METATORIO_MCP_TOKEN",
            hide_env_values = true
        )
    )]
    pub token: Option<String>,
    /// 额外允许的 Host。可多次传入，或用逗号分隔。
    #[cfg_attr(
        feature = "http-cli",
        arg(
            long = "mcp-allow-host",
            env = "METATORIO_MCP_ALLOW_HOSTS",
            value_delimiter = ','
        )
    )]
    pub allow_hosts: Vec<String>,
    /// 以逗号分隔的工具名。默认公开已安装的全部工具。
    #[cfg_attr(
        feature = "http-cli",
        arg(long = "mcp-tools", env = "METATORIO_MCP_TOOLS", value_delimiter = ',')
    )]
    pub tools: Vec<String>,
}

impl ServerConfig {
    pub fn validate(&self) -> Result<(), String> {
        self.binding().map(drop)
    }

    fn binding(&self) -> Result<(IpAddr, Option<Vec<String>>), String> {
        let binding = resolve_bind(&self.bind, &self.allow_hosts)?;
        if !binding.0.is_loopback() && self.token.as_deref().is_none_or(|t| t.trim().is_empty()) {
            return Err(format!(
                "--mcp-bind {} 会把 MCP 端点暴露到回环之外，必须同时提供 --mcp-token",
                self.bind
            ));
        }
        Ok(binding)
    }
}

/// Check the tool selection and bind the socket before returning to the GUI.
/// No editor lock is held by the transport.
pub fn spawn_server(server: GameServer, config: ServerConfig) -> Result<(), String> {
    let task = listen(server, config)?;
    std::thread::Builder::new()
        .name("mcp".into())
        .spawn(move || {
            let result = tokio::runtime::Builder::new_multi_thread()
                .enable_all()
                .build()
                .map_err(|e| e.to_string())
                .and_then(|runtime| runtime.block_on(task));
            if let Err(error) = result {
                eprintln!("metatorio MCP 服务出错：{error}");
            }
        })
        .map_err(|e| e.to_string())?;
    Ok(())
}

pub async fn serve(server: GameServer, config: ServerConfig) -> Result<(), String> {
    listen(server, config)?.await
}

fn listen(
    server: GameServer,
    config: ServerConfig,
) -> Result<impl Future<Output = Result<(), String>>, String> {
    let (bind, allowed_hosts) = config.binding()?;
    let handler = server.select(&config.tools)?;
    let token = config.token.filter(|token| !token.trim().is_empty());
    let addr = SocketAddr::new(bind, config.port);
    let socket =
        TcpListener::bind(addr).map_err(|e| format!("metatorio MCP 服务绑定 {addr} 失败：{e}"))?;
    socket.set_nonblocking(true).map_err(|e| e.to_string())?;
    let addr = socket.local_addr().map_err(|e| e.to_string())?;
    Ok(async move {
        let listener = tokio::net::TcpListener::from_std(socket).map_err(|e| e.to_string())?;
        let server_config = StreamableHttpServerConfig::default()
            .with_legacy_session_mode(false)
            .with_json_response(true);
        let server_config = match &allowed_hosts {
            Some(hosts) => server_config.with_allowed_hosts(hosts.clone()),
            None => server_config.disable_allowed_hosts(),
        };
        if !config.tools.is_empty() {
            eprintln!("  --mcp-tools 已启用 {}", handler.tool_names().join("、"));
        }
        let service = StreamableHttpService::new(
            move || Ok(handler.clone()),
            LocalSessionManager::default().into(),
            server_config,
        );

        let router = Router::new()
            .nest_service(MCP_PATH, service)
            .layer(middleware::from_fn_with_state(token.clone(), require_token));
        eprintln!(
            "metatorio MCP 服务已启动：http://{addr}{MCP_PATH}{}",
            if token.is_some() {
                "（已启用 token 鉴权）"
            } else {
                "（无 token 鉴权；仅回环）"
            }
        );
        // 手机等其它设备要连的地址、以及最容易踩的坑，直接打在启动日志里：这个端点不再
        // 只给本机用时，「手机上填什么」完全取决于它。
        if !bind.is_loopback() {
            let reachable = if bind.is_unspecified() {
                guess_lan_ip()
                    .map(|ip| ip.to_string())
                    .unwrap_or_else(|| "<本机局域网 IP>".to_string())
            } else {
                bind.to_string()
            };
            eprintln!(
                "  其它设备（手机/局域网）：http://{reachable}:{}{MCP_PATH}",
                addr.port()
            );
            match &allowed_hosts {
                Some(hosts) => eprintln!("  Host 白名单：{}", hosts.join(", ")),
                None => eprintln!(
                    "  注意：绑定 {bind} 时 Host 校验已关闭（无法枚举本机地址），访问控制只靠 token"
                ),
            }
        }
        axum::serve(listener, router)
            .await
            .map_err(|e| e.to_string())
    })
}

/// 把 `--mcp-bind` 解析成「监听地址 + Host 白名单」。
///
/// 白名单来自 rmcp 的 DNS-rebinding 防护（默认只认回环 Host）：绑到具体 IP 时把该 IP
/// 加进去，客户端用 `http://<那个 IP>:<port>/mcp` 就不会被 Host 校验拦下。绑到
/// `0.0.0.0`/`::` 时无从枚举本机地址，返回 `None` 表示**关闭**这项校验——此时调用方
/// 已明确要求对所有网卡开放，访问控制只剩 token（启动日志会写明这一点）。
///
/// `pub` 是为了让 bin 的 `validate` 复用同一份解析（非回环必须有 token 的判断要用它），
/// 而不是各写一份「什么算回环」。
pub fn resolve_bind(
    bind: &str,
    allow_hosts: &[String],
) -> Result<(IpAddr, Option<Vec<String>>), String> {
    let bind = bind.trim();
    if bind.is_empty() {
        return Err("--mcp-bind 不能为空".to_string());
    }
    let addr: IpAddr = if bind.eq_ignore_ascii_case("localhost") {
        IpAddr::from([127, 0, 0, 1])
    } else {
        bind.parse().map_err(|_| {
            format!(
                "--mcp-bind `{bind}` 不是合法地址：只接受 IP 字面量（`127.0.0.1` / \
                 `0.0.0.0` / `192.168.1.23`）或 `localhost`"
            )
        })?
    };
    if addr.is_unspecified() {
        return Ok((addr, None));
    }
    let mut hosts = vec![
        "localhost".to_string(),
        "127.0.0.1".to_string(),
        "::1".to_string(),
    ];
    hosts.push(addr.to_string());
    for host in allow_hosts {
        let host = host.trim();
        if !host.is_empty() && !hosts.iter().any(|existing| existing == host) {
            hosts.push(host.to_string());
        }
    }
    Ok((addr, Some(hosts)))
}

/// 猜一个「手机该连的地址」：绑到 `0.0.0.0` 时本机可能有多个网卡，这里 connect 一个
/// 公网地址（UDP，不发包）让内核挑一条出口路由，得到最可能的局域网 IP。**只是提示**，
/// 多网卡/无默认路由时会不准（返回 `None`，日志里就写占位符）。
fn guess_lan_ip() -> Option<IpAddr> {
    let socket = std::net::UdpSocket::bind("0.0.0.0:0").ok()?;
    socket.connect("8.8.8.8:80").ok()?;
    socket.local_addr().ok().map(|addr| addr.ip())
}

/// Bearer token 闸门：`token` 为 `None`（没配置）时直接放行；否则请求必须带
/// `Authorization: Bearer <token>`（或裸 token）。
async fn require_token(
    State(token): State<Option<String>>,
    request: Request,
    next: Next,
) -> Response {
    if let Some(token) = token {
        let authorized = request
            .headers()
            .get("authorization")
            .and_then(|value| value.to_str().ok())
            .map(|header| header.strip_prefix("Bearer ").unwrap_or(header))
            .is_some_and(|presented| presented == token);
        if !authorized {
            return (StatusCode::UNAUTHORIZED, "unauthorized").into_response();
        }
    }
    next.run(request).await
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn non_loopback_requires_a_token_even_without_a_cli() {
        let mut config = ServerConfig {
            bind: "0.0.0.0".into(),
            port: 0,
            token: Some("   ".into()),
            allow_hosts: vec![],
            tools: vec![],
        };
        assert!(config.validate().is_err());
        config.token = Some("secret".into());
        config.validate().unwrap();
        config.token = None;
        config.bind = "localhost".into();
        config.validate().unwrap();
    }
    /// `--mcp-bind` 解析：默认/`localhost` → 回环；本机 IP → 该 IP 进 Host 白名单；
    /// `0.0.0.0` → 无从枚举地址，返回 `None`（关闭 Host 校验，启动日志会写明）；
    /// 非法地址必须报错，而不是静默退化成回环。
    #[test]
    fn bind_parsing_is_explicit_about_hosts_and_wildcards() {
        // 默认：回环，白名单只含回环名。
        let (addr, hosts) = resolve_bind("127.0.0.1", &[]).unwrap();
        assert!(addr.is_loopback());
        let hosts = hosts.expect("回环也要给白名单");
        assert!(hosts.contains(&"127.0.0.1".to_string()));
        assert!(hosts.contains(&"localhost".to_string()));

        // localhost 归一化成 127.0.0.1。
        assert_eq!(
            resolve_bind("localhost", &[]).unwrap().0,
            resolve_bind("127.0.0.1", &[]).unwrap().0
        );

        // 具体局域网 IP：该 IP 必须在白名单里（手机用 http://<IP>:port 访问）。
        let (addr, hosts) = resolve_bind(" 192.168.1.23 ", &[]).unwrap();
        assert_eq!(addr.to_string(), "192.168.1.23");
        let hosts = hosts.unwrap();
        assert!(hosts.contains(&"192.168.1.23".to_string()));
        // 额外 Host（主机名/mDNS）会追加，且不重复。
        let (_, hosts) = resolve_bind(
            "192.168.1.23",
            &["mirac-pc.local".to_string(), " 192.168.1.23 ".to_string()],
        )
        .unwrap();
        let hosts = hosts.unwrap();
        assert!(hosts.contains(&"mirac-pc.local".to_string()));
        assert_eq!(
            hosts.iter().filter(|host| *host == "192.168.1.23").count(),
            1
        );

        // 所有网卡：白名单为 None = 关闭 Host 校验（日志里会说明）。
        assert!(resolve_bind("0.0.0.0", &[]).unwrap().1.is_none());
        assert!(resolve_bind("::", &[]).unwrap().1.is_none());

        // 非法地址 / 空串：报错带上开关名，便于排查。
        assert!(
            resolve_bind("not-an-ip", &[])
                .unwrap_err()
                .contains("mcp-bind")
        );
        assert!(resolve_bind("  ", &[]).unwrap_err().contains("mcp-bind"));
        // 主机名不解析（只接受 IP 字面量与 localhost），避免依赖 DNS 结果。
        assert!(resolve_bind("mirac-pc", &[]).is_err());
    }
}
