//! Detached games and optional MCP transports share the same installer.

#[cfg(feature = "catalog")]
mod activities;
#[cfg(feature = "factorio-editor")]
mod analysis;
#[cfg(feature = "factorio-editor")]
mod exchange;
#[cfg(any(feature = "stdio", feature = "http"))]
mod mcp;
#[cfg(feature = "factorio-editor")]
mod profile;
#[cfg(feature = "factorio-editor")]
mod update;
#[cfg(all(feature = "factorio-editor", any(feature = "stdio", feature = "http")))]
mod workspace;

use clap::{CommandFactory, FromArgMatches, Parser};
use metatorio_games::cli;
#[cfg(feature = "catalog")]
use metatorio_games::cli::files;

#[derive(Debug, clap::Subcommand)]
enum Command {
    #[command(flatten)]
    Games(cli::Command),
    /// 通过标准输入输出提供本次安装启用的 MCP 工具。
    #[cfg(feature = "stdio")]
    GameStdio,
    /// 离线使用已安装的加载器调整、预览或求解独立生产模型。
    #[cfg(feature = "catalog")]
    Activities(activities::Args),
    /// 离线复算工厂分析请求，并在前沿点上执行已安装的只读检查。
    #[cfg(feature = "factorio-editor")]
    Analyze(analysis::Args),
    /// 离线联合求解一个普通工厂和一份外部生产模型，只输出报告。
    #[cfg(feature = "factorio-editor")]
    Exchange(exchange::Args),
    /// 检查 Factorio 数据 ID，或将伴随 Mod 提供的选择应用到独立的数据副本。
    #[cfg(feature = "factorio-editor")]
    Profile(profile::Args),
}

/// 无界面规划工具。
#[derive(Parser)]
#[command(
    name = "metatorio-headless",
    version,
    about,
    args_conflicts_with_subcommands = true
)]
struct Cli {
    #[command(subcommand)]
    command: Option<Command>,

    #[cfg(feature = "factorio-editor")]
    #[command(flatten)]
    update: update::Options,

    #[cfg(feature = "http")]
    #[command(flatten)]
    http: metatorio_game_mcp::ServerConfig,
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
            Command::Games(command) => command.execute(metatorio_bundle::configured_games()),
            #[cfg(feature = "stdio")]
            Command::GameStdio => mcp::run(metatorio_game_mcp::stdio)
                .map_err(|e| serde_json::json!({"code":"stdio","message":e})),
            #[cfg(feature = "catalog")]
            Command::Activities(args) => activities::run(args),
            #[cfg(feature = "factorio-editor")]
            Command::Analyze(args) => analysis::run(args),
            #[cfg(feature = "factorio-editor")]
            Command::Exchange(args) => exchange::run(args),
            #[cfg(feature = "factorio-editor")]
            Command::Profile(args) => profile::run(args),
        };
        if let Err(error) = result {
            eprintln!("{error}");
            std::process::exit(1);
        }
        return;
    }
    #[cfg(feature = "factorio-editor")]
    if let Some(code) = update::handle(&cli.update) {
        std::process::exit(code);
    }
    #[cfg(feature = "http")]
    if let Err(error) = cli
        .http
        .validate()
        .and_then(|_| mcp::run(|server| metatorio_game_mcp::serve(server, cli.http)))
    {
        eprintln!("MCP 服务启动失败或已中断。{error}");
        std::process::exit(1);
    }
    #[cfg(not(feature = "http"))]
    Cli::command().print_help().unwrap_or_else(|e| {
        eprintln!("{e}");
        std::process::exit(1)
    });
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

    #[cfg(feature = "http")]
    #[test]
    fn http_stays_independent_of_offline_commands() {
        let server = Cli::try_parse_from(["headless", "--mcp-port", "9123"]).unwrap();
        assert!(server.command.is_none());
        assert_eq!(server.http.port, 9123);
        assert!(
            Cli::try_parse_from(["headless", "--mcp-port", "9123", "game", "kiln", "-"]).is_err()
        );
    }

    #[cfg(feature = "factorio-editor")]
    #[test]
    fn update_stays_independent_of_offline_commands() {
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
            assert!(cli.update.check_update || cli.update.self_update);
            assert!(Cli::try_parse_from(["headless", update, "activities", "-"]).is_err());
        }
    }
}
