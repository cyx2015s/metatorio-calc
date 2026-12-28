//! 无界面入口。复用通用游戏 CLI 与 metatorio-shell，不链接 tauri/webview/GTK。
//!
//! 对外提供与 metatorio-app --headless 完全相同的 MCP 端点（同一个 shell、
//! 同一份 AppState、同一套工具），但没有窗口、没有 webview、没有事件循环。
//!
//! 更新：与 GUI 共用同一份 latest.json 和同一把 minisign 公钥，只是用不同的
//! target 键（headless-{os}-{arch}）。--check-update 只查，--self-update 查并就地
//! 替换自己（需要外部守护进程/手动重启才生效）。见 docs/updates.md。

mod activities;
mod analysis;
mod exchange;
mod profile;

use std::path::PathBuf;
use std::sync::Arc;

use clap::{CommandFactory, FromArgMatches, Parser};
use metatorio_games::cli::{self, files};
use metatorio_shell::app::AppState;
use metatorio_shell::host::Host;
use metatorio_shell::mcp::ServerConfig;

/// 与 Tauri 侧一致的 bundle identifier（决定 AppData 目录，保证与 GUI 共用上下文）。
const IDENTIFIER: &str = "com.mirac.metatorio-app";

/// 与 GUI 完全相同的更新源与公钥（见 metatorio-app/src-tauri/tauri.conf.json）。
const DEFAULT_UPDATE_ENDPOINT: &str =
    "https://github.com/cyx2015s/metatorio-calc/releases/latest/download/latest.json";
const DEFAULT_UPDATE_PUBKEY: &str = "dW50cnVzdGVkIGNvbW1lbnQ6IG1pbmlzaWduIHB1YmxpYyBrZXk6IEE4OEFFQTI1RUM5QTc4RjIKUldUeWVKcnNKZXFLcUhvTzJPNUR1dlFKdCtGWERveFFJd3ZDMXpJYkwwNUozemsrdjVBVjBqQkUK";

#[derive(Debug, clap::Subcommand)]
enum Command {
    #[command(flatten)]
    Games(cli::Command),
    /// 离线使用已安装的加载器调整、预览或求解独立生产模型。
    Activities(activities::Args),
    /// 离线复算工厂分析请求，并在前沿点上执行已安装的只读检查。
    Analyze(analysis::Args),
    /// 离线联合求解一个普通工厂和一份外部生产模型，只输出报告。
    Exchange(exchange::Args),
    /// 检查 Factorio 数据 ID，或将伴随 Mod 提供的选择应用到独立的数据副本。
    Profile(profile::Args),
}

/// 无界面规划工具。默认启动 MCP 服务。
#[derive(Debug, Parser)]
#[command(
    name = "metatorio-headless",
    version,
    about,
    args_conflicts_with_subcommands = true
)]
struct Cli {
    #[command(subcommand)]
    command: Option<Command>,

    /// MCP 监听地址：默认 127.0.0.1（只有本机能连）。
    #[arg(long, env = "METATORIO_MCP_BIND", default_value_t = metatorio_shell::DEFAULT_MCP_BIND.to_string())]
    mcp_bind: String,

    /// MCP 端点端口。
    #[arg(long, env = "METATORIO_MCP_PORT", default_value_t = metatorio_shell::DEFAULT_MCP_PORT)]
    mcp_port: u16,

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

    /// 只检查更新并打印结果，然后退出。
    #[arg(long)]
    check_update: bool,

    /// 检查 + 下载 + 验签 + 就地替换自己，然后退出（需重启进程才生效）。
    #[arg(long)]
    self_update: bool,

    /// 更新清单地址（默认与 GUI 相同）。
    #[arg(long, env = "METATORIO_UPDATE_ENDPOINT", default_value = DEFAULT_UPDATE_ENDPOINT)]
    update_endpoint: String,

    /// minisign 公钥（默认与 GUI 相同）。
    #[arg(long, env = "METATORIO_UPDATE_PUBKEY", default_value = DEFAULT_UPDATE_PUBKEY)]
    update_pubkey: String,

    /// 覆盖清单里的 target 键（默认 headless-{os}-{arch}）。
    #[arg(long, env = "METATORIO_UPDATE_TARGET")]
    update_target: Option<String>,
}

/// headless 的 Host：没有前端，事件是 no-op；应用数据目录与 Tauri 侧一致。
struct HeadlessHost {
    state: Arc<AppState>,
}

impl Host for HeadlessHost {
    fn state(&self) -> &AppState {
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
        _: metatorio_shell::host::WorkspaceId,
        _: metatorio_shell::host::Solution<'_>,
    ) {
    }
}

/// 处理 --check-update / --self-update。返回 Some(exit_code) 表示应当退出。
fn handle_update(cli: &Cli) -> Option<i32> {
    if !cli.check_update && !cli.self_update {
        return None;
    }
    let current = env!("CARGO_PKG_VERSION");
    match metatorio_shell::update::check(
        &cli.update_endpoint,
        cli.update_target.as_deref(),
        current,
    ) {
        Err(error) => {
            eprintln!("检查更新失败：{error}");
            Some(1)
        }
        Ok(None) => {
            println!("已是最新版本 {current}");
            Some(0)
        }
        Ok(Some(release)) => {
            println!(
                "发现新版本 {}（当前 {current}）{}",
                release.version,
                release
                    .pub_date
                    .as_deref()
                    .map(|date| format!(" 发布于 {date}"))
                    .unwrap_or_default()
            );
            if let Some(notes) = &release.notes {
                println!("更新说明：{notes}");
            }
            if !cli.self_update {
                println!("（加 --self-update 可下载并替换本二进制）");
                return Some(0);
            }
            match metatorio_shell::update::install(&release, &cli.update_pubkey) {
                Ok(path) => {
                    println!("已替换：{}（重启进程后生效）", path.display());
                    Some(0)
                }
                Err(error) => {
                    eprintln!("安装更新失败：{error}");
                    Some(1)
                }
            }
        }
    }
}

fn parse_cli() -> Cli {
    let mut parser = Cli::command();
    // Root arguments conflict with subcommands, but clap still validates
    // their environment defaults (e.g. a malformed MCP port) unless removed.
    if std::env::args_os().nth(1).is_some_and(|name| {
        parser
            .get_subcommands()
            .any(|command| command.get_name() == name)
    }) {
        parser = parser.mut_args(|arg| arg.env(None));
    }
    Cli::from_arg_matches_mut(&mut parser.get_matches()).unwrap_or_else(|error| error.exit())
}

fn main() {
    let cli = parse_cli();
    if let Some(command) = cli.command {
        let result = match command {
            Command::Games(command) => {
                command.execute(metatorio_bundle::BUNDLED.configured_games())
            }
            Command::Activities(args) => activities::run(args),
            Command::Analyze(args) => analysis::run(args),
            Command::Exchange(args) => exchange::run(args),
            Command::Profile(args) => profile::run(args),
        };
        if let Err(error) = result {
            eprintln!("{error}");
            std::process::exit(1);
        }
        return;
    }
    if let Some(code) = handle_update(&cli) {
        std::process::exit(code);
    }

    let config = ServerConfig {
        bind: cli.mcp_bind.clone(),
        port: cli.mcp_port,
        token: cli.mcp_token.clone(),
        allow_hosts: cli.mcp_allow_hosts.clone(),
        tools: cli.mcp_tools.clone(),
    };
    let state = config
        .headless_state(metatorio_bundle::BUNDLED)
        .unwrap_or_else(|error| {
            eprintln!("metatorio MCP server 未启动：{error}");
            std::process::exit(1);
        });
    let host: Arc<dyn Host> = Arc::new(HeadlessHost {
        state: Arc::new(state),
    });
    println!(
        "切向量化 headless（无 GUI）：MCP 端点在 http://{}:{}{}",
        cli.mcp_bind,
        cli.mcp_port,
        metatorio_shell::MCP_PATH
    );

    metatorio_shell::app::start_host(&host, Some(config));

    loop {
        std::thread::park();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn native_copy_does_not_accept_an_operation_or_an_edit() {
        let copy = ["headless", "game-copy", "foundry", "-"];
        assert!(Cli::try_parse_from(copy).is_ok());
        for extra in [
            ["--input", "{}"],
            ["--capability", "parameters"],
            ["--provider", "standard"],
        ] {
            assert!(Cli::try_parse_from(copy.into_iter().chain(extra)).is_err());
        }
    }

    #[test]
    fn offline_edits_require_an_explicit_editor_and_one_change() {
        let base = ["headless", "game-edit", "foundry", "-"];
        let editor = ["--capability", "parameters"];
        let change = ["--input", "{}"];
        for incomplete in [editor, change] {
            assert!(Cli::try_parse_from(base.into_iter().chain(incomplete)).is_err());
        }
        let edit = base.into_iter().chain(editor).chain(change);
        assert!(Cli::try_parse_from(edit.clone()).is_ok());
        assert!(Cli::try_parse_from(edit.clone().chain(change)).is_err());
        assert!(Cli::try_parse_from(edit.chain(["--self-update"])).is_err());
    }

    #[test]
    fn old_modes_stay_independent_of_offline_commands() {
        let server = Cli::try_parse_from(["headless", "--mcp-port", "9123"]).unwrap();
        assert!(server.command.is_none());
        assert_eq!(server.mcp_port, 9123);
        assert!(
            Cli::try_parse_from([
                "headless",
                "game",
                "foundry",
                "-",
                "--provider",
                "equipment"
            ])
            .is_err()
        );
        for update in ["--check-update", "--self-update"] {
            let cli = Cli::try_parse_from(["headless", update]).unwrap();
            assert!(cli.command.is_none());
            assert!(cli.check_update || cli.self_update);
            assert!(Cli::try_parse_from(["headless", update, "activities", "-"]).is_err());
        }
    }
}
