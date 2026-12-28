//! Optional command line for a host's own game installation. A larger
//! executable can flatten [Command] into its Clap subcommands and supply
//! the same registry it uses elsewhere.
//!
//! ```no_run
//! use ecs_app::App;
//! fn main() -> std::process::ExitCode {
//!     // Add each game or algorithm with .add(my_game::install).
//!     metatorio_games::cli::run(App::new())
//! }
//! ```

pub mod files;

use crate::{Games, Request, Source};
use clap::Parser;
use ecs_app::App;
use serde_json::{Value, json};
use std::{path::PathBuf, process::ExitCode};

#[derive(Debug, Parser)]
pub enum Command {
    /// 输出本次启动已注册的游戏、可选功能、提供者及有效选择。
    Games,
    /// 只读打开游戏原生工程。省略 --capability 运行基础求解。
    Game {
        /// 已安装的游戏 ID，运行 games 查看。
        game: String,
        /// 原生文档路径。使用 - 从标准输入读取。
        document: PathBuf,
        /// 游戏声明需要的附加数据文件。
        #[arg(long)]
        data: Option<PathBuf>,
        /// 选择文档中的目标范围，JSON 对象。
        #[arg(long)]
        selection: Option<String>,
        /// 带 input_schema 的可选功能。
        #[arg(long)]
        capability: Option<String>,
        /// 此次调用的实现 ID。省略时使用宿主选择。
        #[arg(long, requires = "capability")]
        provider: Option<String>,
        /// 求解或可选功能的参数，原始 JSON 文本。
        #[arg(long)]
        input: Option<String>,
    },
}

impl Command {
    /// Write a single compact JSON result to stdout. Preserve the existing
    /// discovery error envelope and game diagnostics, including when host
    /// configuration fails before opening any files or blocking on stdin.
    pub fn execute(self, installation: Result<Games, String>) -> Result<(), Value> {
        let Self::Game {
            game,
            document,
            data,
            capability,
            provider,
            selection,
            input,
        } = self
        else {
            let games = installation.map_err(|error| json!({"error": error}))?;
            return files::write_json(&json!({"games": games.descriptors()}));
        };
        let games = installation.map_err(|e| json!({"code":"configuration","message":e}))?;
        let document = files::read(&document)?;
        let data = data.as_deref().map(files::read_bytes).transpose()?;
        let reply = games
            .execute(
                Source {
                    document: &document,
                    data: data.as_deref(),
                },
                &Request {
                    game,
                    capability,
                    provider,
                    selection,
                    input,
                },
            )
            .map_err(|e| json!({"code":"game-error","message":e}))?;
        files::write_json(&reply)
    }
}

/// Standalone process entry point. Only reads the explicitly selected files,
/// standard input and [crate::PROVIDERS]. No home directory or server.
pub fn run(app: App) -> ExitCode {
    run_with(|| Ok(app))
}

/// Build the installation only after parsing the command. A host reading
/// trusted plugins can use `?` here. Startup errors use the same diagnostic
/// envelope as registry errors and never cause the input file to be read.
pub fn run_with(build: impl FnOnce() -> Result<App, String>) -> ExitCode {
    let command = Command::parse();
    let installation = build().and_then(assemble);
    match command.execute(installation) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("{error}");
            ExitCode::FAILURE
        }
    }
}

fn assemble(app: App) -> Result<Games, String> {
    app.try_finish(|slots| {
        let games = Games::assemble(slots)?;
        // A standalone host has no consumers for editor or UI slots. Report
        // the full list as a configuration error before try_finish checks it.
        let mut unused: Vec<_> = slots.unclaimed_names().collect();
        if !unused.is_empty() {
            unused.sort_unstable();
            return Err(format!("以下扩展没有对应的宿主入口：{}", unused.join("、")));
        }
        games.with_provider_env()
    })
}
