use clap::Parser;
#[cfg(feature = "factorio-editor")]
use metatorio_game_mcp as mcp;
use metatorio_game_tauri::OpenRequest;
use std::path::{Path, PathBuf};

/// 生产规划工具。通过 --game 选择已安装的游戏并打开其原生文档。
#[derive(Parser)]
#[command(name = "metatorio-app", version, about, long_about = None)]
pub struct Cli {
    /// 打开一份或多份文档。多个文件可以共用同一个 --game 参数。
    #[arg(value_name = "FILE", num_args = 0..)]
    pub files: Vec<PathBuf>,

    /// 在文档标签中打开指定游戏。可省略文件，在窗口中选择。
    #[arg(long, value_name = "ID", conflicts_with = "games")]
    pub game: Option<String>,

    /// 从游戏选择器打开文档。
    #[arg(long, conflicts_with = "files")]
    pub games: bool,

    #[cfg(feature = "factorio-editor")]
    #[command(flatten)]
    pub http: mcp::ServerConfig,
    #[cfg(feature = "factorio-editor")]
    /// 单次求解的等待上限（毫秒）。超时后后台任务继续运行。
    #[arg(long, env = "METATORIO_SOLVE_TIMEOUT_MS")]
    pub solve_timeout_ms: Option<u64>,

    #[cfg(feature = "factorio-editor")]
    /// 不启动 MCP 端点（只想要 GUI、不开本地端口时用）。
    #[arg(long = "no-mcp", env = "METATORIO_NO_MCP")]
    pub no_mcp: bool,
}

impl Cli {
    pub(crate) fn requests(&self, cwd: &Path) -> Vec<OpenRequest<PathBuf>> {
        if self.files.is_empty() {
            return if self.games || self.game.is_some() {
                vec![OpenRequest {
                    game: self.game.clone(),
                    source: None,
                }]
            } else {
                Vec::new()
            };
        }
        self.files
            .iter()
            .map(|path| {
                let game = self.game.clone();
                // Windows file association declared in tauri.conf.json. An
                // ambiguous JSON file needs a reader choice, not a guessed game.
                #[cfg(feature = "factorio-editor")]
                let game = game.or_else(|| {
                    path.extension()
                        .is_some_and(|ext| ext.eq_ignore_ascii_case("metatorio"))
                        .then(|| metatorio_factorio_tauri::GAME.to_owned())
                });
                OpenRequest {
                    game,
                    source: Some(cwd.join(path)),
                }
            })
            .collect()
    }
}

pub fn validate(cli: &Cli) -> Result<(), String> {
    if cli.game.as_ref().is_some_and(|id| id.trim().is_empty()) {
        return Err("--game 需要指定游戏 ID".into());
    }
    #[cfg(feature = "factorio-editor")]
    if !cli.no_mcp {
        cli.http.validate()?;
    }
    Ok(())
}

#[cfg(feature = "factorio-editor")]
pub(crate) fn forward(args: Vec<String>, cwd: &Path) -> Result<Vec<OpenRequest<PathBuf>>, String> {
    let cli = Cli::try_parse_from(args).map_err(|error| error.to_string())?;
    validate(&cli)?;
    Ok(cli.requests(cwd))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(args: &[&str]) -> Cli {
        use clap::{CommandFactory, FromArgMatches};
        let command = Cli::command().mut_args(|a| a.env(None::<&str>));
        Cli::from_arg_matches(&command.get_matches_from(args)).unwrap()
    }

    #[test]
    fn forwarded_documents_keep_their_reader_and_sending_directory() {
        let dir = std::env::temp_dir().join("发送端");
        let cli = parse(&["app", "--game", "third", "--", "中文 空格.json", "-data"]);
        let requests = cli.requests(&dir);
        assert_eq!(requests.len(), 2);
        for (request, name) in requests.iter().zip(["中文 空格.json", "-data"]) {
            assert_eq!(request.game.as_deref(), Some("third"));
            assert_eq!(request.source, Some(dir.join(name)));
        }
        assert!(parse(&["app"]).requests(&dir).is_empty());
        assert!(
            parse(&["app", "order.json"]).requests(&dir)[0]
                .game
                .is_none()
        );
    }

    #[cfg(feature = "factorio-editor")]
    #[test]
    fn desktop_checks_the_endpoint_only_if_enabled() {
        let bind = ["app", "--mcp-bind", "0.0.0.0"];
        assert!(validate(&parse(&bind)).is_err());
        assert!(validate(&parse(&[&bind[..], &["--no-mcp"]].concat())).is_ok());
    }
}
