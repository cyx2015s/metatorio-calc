use clap::Parser;
#[cfg(feature = "mcp")]
use metatorio_game_mcp as mcp;
use std::path::{Path, PathBuf};

/// 生产规划工具。打开一份或多份工程。
#[derive(Parser)]
#[command(name = "metatorio-app", version, about, long_about = None)]
pub struct Cli {
    /// 要打开的工程文件。
    #[arg(value_name = "FILE", num_args = 0..)]
    pub files: Vec<PathBuf>,

    #[cfg(feature = "mcp")]
    #[command(flatten)]
    pub http: mcp::ServerConfig,
    /// 单次求解的等待上限（毫秒）。超时后后台任务继续运行。
    #[arg(long, env = "METATORIO_SOLVE_TIMEOUT_MS")]
    pub solve_timeout_ms: Option<u64>,

    #[cfg(feature = "mcp")]
    /// 不启动 MCP 端点（只想要 GUI、不开本地端口时用）。
    #[arg(long = "no-mcp", env = "METATORIO_NO_MCP")]
    pub no_mcp: bool,
}

impl Cli {
    pub(crate) fn requests(&self, cwd: &Path) -> Vec<PathBuf> {
        self.files.iter().map(|file| cwd.join(file)).collect()
    }
}

pub fn validate(cli: &Cli) -> Result<(), String> {
    #[cfg(not(feature = "mcp"))]
    let _ = cli;
    #[cfg(feature = "mcp")]
    if !cli.no_mcp {
        cli.http.validate()?;
    }
    Ok(())
}

pub(crate) fn forward(args: Vec<String>, cwd: &Path) -> Result<Vec<PathBuf>, String> {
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
    fn forwarded_files_use_the_sending_directory() {
        let dir = std::env::temp_dir().join("发送端");
        let cli = parse(&["app", "--", "中文 空格.metatorio", "-data"]);
        assert_eq!(
            cli.requests(&dir),
            [dir.join("中文 空格.metatorio"), dir.join("-data")]
        );
        assert!(parse(&["app"]).requests(&dir).is_empty());
    }

    #[cfg(feature = "mcp")]
    #[test]
    fn desktop_checks_the_endpoint_only_if_enabled() {
        let bind = ["app", "--mcp-bind", "0.0.0.0"];
        assert!(validate(&parse(&bind)).is_err());
        assert!(validate(&parse(&[&bind[..], &["--no-mcp"]].concat())).is_ok());
    }
}
