use clap::Parser;
#[cfg(feature = "workspace")]
use metatorio_game_mcp as mcp;
#[cfg(feature = "workspace")]
use std::path::Path;
use std::path::PathBuf;

/// 生产规划工具。通过 --game 选择已安装的游戏并打开其原生文档。
#[derive(Parser)]
#[command(name = "metatorio-app", version, about, long_about = None)]
pub struct Cli {
    /// 配合 --game 打开一份游戏文档。完整编辑器可直接打开多个旧版工程。
    #[arg(value_name = "FILE", num_args = 0..)]
    pub files: Vec<PathBuf>,

    /// 在文档标签中打开指定游戏。可省略文件，在窗口中选择。
    #[arg(long, value_name = "ID", conflicts_with = "games")]
    pub game: Option<String>,

    /// 从游戏选择器打开文档。
    #[arg(long, conflicts_with = "files")]
    pub games: bool,

    #[cfg(feature = "workspace")]
    #[command(flatten)]
    pub http: mcp::ServerConfig,
    #[cfg(feature = "workspace")]
    /// 单次求解的等待上限（毫秒）。超时后后台任务继续运行。
    #[arg(long, env = "METATORIO_SOLVE_TIMEOUT_MS")]
    pub solve_timeout_ms: Option<u64>,

    #[cfg(feature = "workspace")]
    /// 不启动 MCP 端点（只想要 GUI、不开本地端口时用）。
    #[arg(long = "no-mcp", env = "METATORIO_NO_MCP")]
    pub no_mcp: bool,
}

impl Cli {
    pub fn document_window(&self) -> bool {
        !cfg!(feature = "workspace") || self.games || self.game.is_some()
    }
}

pub fn validate(cli: &Cli) -> Result<(), String> {
    if let Some(game) = &cli.game {
        if game.trim().is_empty() {
            return Err("--game 需要指定游戏 ID".into());
        }
        if cli.files.len() > 1 {
            return Err("--game 一次只能打开一份游戏文档".into());
        }
    } else if cli.document_window() && !cli.files.is_empty() {
        return Err("打开游戏文档时请用 --game ID 指定游戏".into());
    }
    #[cfg(feature = "workspace")]
    if !cli.no_mcp {
        cli.http.validate()?;
    }
    Ok(())
}
/// 按第二个进程的工作目录解析转交过来的文件路径参数。
#[cfg(feature = "workspace")]
pub(crate) fn requested_paths(args: Vec<String>, cwd: &Path) -> Result<Vec<PathBuf>, String> {
    let cli = Cli::try_parse_from(args).map_err(|error| error.to_string())?;
    if cli.document_window() {
        return Err("独立游戏文档不能转发到工程编辑器".into());
    }
    Ok(cli
        .files
        .into_iter()
        .map(|path| {
            if path.is_absolute() {
                path
            } else {
                cwd.join(path)
            }
        })
        .collect())
}

#[cfg(all(test, feature = "workspace"))]
mod tests {
    use super::*;
    #[test]
    fn positional_files_support_spaces_unicode_multiple_and_double_dash() {
        let cli =
            Cli::try_parse_from(["app", "--no-mcp", "中文 空格.metatorio", "second.json"]).unwrap();
        assert_eq!(
            cli.files,
            [
                PathBuf::from("中文 空格.metatorio"),
                PathBuf::from("second.json")
            ]
        );
        let cli = Cli::try_parse_from(["app", "--", "-filename.metatorio"]).unwrap();
        assert_eq!(cli.files, [PathBuf::from("-filename.metatorio")]);
    }
    #[test]
    fn forwarded_paths_use_the_sending_process_directory_and_do_not_treat_options_as_files() {
        let cwd = std::env::temp_dir().join("发送端");
        let paths = requested_paths(
            vec![
                "app".into(),
                "--mcp-port".into(),
                "8799".into(),
                "a b.metatorio".into(),
            ],
            &cwd,
        )
        .unwrap();
        assert_eq!(paths, [cwd.join("a b.metatorio")]);
        assert!(
            requested_paths(vec!["app".into(), "--no-mcp".into()], &cwd)
                .unwrap()
                .is_empty()
        );
        assert!(
            requested_paths(
                vec![
                    "app".into(),
                    "--game".into(),
                    "third".into(),
                    "input.json".into()
                ],
                &cwd,
            )
            .is_err()
        );
    }
    #[test]
    fn desktop_checks_the_endpoint_only_if_enabled() {
        let bind = ["app", "--mcp-bind", "0.0.0.0"];
        assert!(validate(&parse(&bind).unwrap()).is_err());
        assert!(validate(&parse(&[&bind[..], &["--no-mcp"]].concat()).unwrap()).is_ok());
    }
}

#[cfg(test)]
fn parse(args: &[&str]) -> Result<Cli, clap::Error> {
    use clap::{CommandFactory, FromArgMatches};
    let command = Cli::command().mut_args(|a| a.env(None::<&str>));
    let matches = command.try_get_matches_from(args)?;
    Cli::from_arg_matches(&matches)
}

#[test]
fn a_document_startup_has_one_explicit_game_and_at_most_one_file() {
    let empty = parse(&["app"]).unwrap();
    assert_eq!(empty.document_window(), !cfg!(feature = "workspace"));
    assert!(validate(&empty).is_ok());
    let game = parse(&["app", "--game", "third"]).unwrap();
    assert!(game.document_window());
    assert!(validate(&game).is_ok());
    assert!(game.files.is_empty());
    let file = parse(&["app", "--game", "third", "--", "-中文 空格.json"]).unwrap();
    assert_eq!(file.game.as_deref(), Some("third"));
    assert_eq!(file.files, [PathBuf::from("-中文 空格.json")]);
    assert!(validate(&file).is_ok());
    let multiple = parse(&["app", "--game", "third", "a", "b"]).unwrap();
    assert!(validate(&multiple).is_err());
    assert!(validate(&parse(&["app", "--game", " "]).unwrap()).is_err());
    assert!(parse(&["app", "--games", "--game", "third"]).is_err());
    assert!(parse(&["app", "--games", "sample.metatorio"]).is_err());
}

#[cfg(not(feature = "workspace"))]
#[test]
fn document_only_build_does_not_guess_a_game_or_advertise_an_mcp_server() {
    assert!(validate(&parse(&["app", "sample.json"]).unwrap()).is_err());
    assert!(parse(&["app", "--mcp-port", "8799"]).is_err());
}
