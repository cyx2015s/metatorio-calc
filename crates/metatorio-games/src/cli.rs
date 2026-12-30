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

use crate::{EditRequest, GameSelection, Games, Request, Source};
use clap::{Args, Parser};
use ecs_app::App;
use serde::Serialize;
use serde_json::{Value, json};
use std::{path::PathBuf, process::ExitCode};

#[derive(Debug, Args)]
pub struct DocumentArgs {
    /// 已安装的游戏 ID，运行 games 查看。
    pub game: String,
    /// 原生文档路径。使用 - 从标准输入读取。
    pub document: PathBuf,
    /// 游戏声明需要的附加数据文件，部分游戏也支持直接指定安装目录。
    #[arg(long)]
    pub data: Option<PathBuf>,
    /// 选择文档中的目标范围，传入符合游戏 selection_schema 的 JSON 文本。
    #[arg(long)]
    pub selection: Option<String>,
}

#[derive(Debug, Parser)]
pub enum Command {
    /// 输出本次启动已注册的游戏、可选功能、提供者及有效选择。
    Games,
    /// 输出当前游戏及加载器的原生示例，配套数据仍需自行提供。
    GameExample {
        game: String,
        /// 符合游戏 selection_schema 的 JSON 文本。
        #[arg(long)]
        selection: Option<String>,
    },
    /// 从用户指定的本地目录提取配套数据，原样写入标准输出。仅供个人本地使用。
    GameData { game: String, directory: PathBuf },
    /// 只读打开游戏原生工程。省略 --capability 运行基础求解。
    Game {
        #[command(flatten)]
        source: DocumentArgs,
        /// 带 input_schema 的可选功能。指定编辑器时只返回当前表单。
        #[arg(long)]
        capability: Option<String>,
        /// 此次调用的实现 ID。省略时使用宿主选择。
        #[arg(long, requires = "capability")]
        provider: Option<String>,
        /// 求解或可选功能的参数，原始 JSON 文本。
        #[arg(long)]
        input: Option<String>,
        /// 同时生成界面摘要与完整的原始 JSON 文本。view.edits 中的各项是独立建议。
        /// 选中一项后，对同一份原始文档用 game-edit 提交其 capability、provider 和 input。
        #[arg(long)]
        view: bool,
    },
    /// 导出 writable 游戏的原生文档副本，无需编辑器或求解。仅向标准输出返回 document、selection 和 warnings。
    GameCopy {
        #[command(flatten)]
        source: DocumentArgs,
    },
    /// 对副本执行一次编辑或生成一份方案。返回 changed、saved 及方案的 result，不写文件。
    GameEdit {
        #[command(flatten)]
        source: DocumentArgs,
        /// games 中 write 为 editor、worksheet 或 proposal 的功能。
        #[arg(long)]
        capability: String,
        /// 此次调用的实现 ID。省略时使用宿主选择。
        #[arg(long)]
        provider: Option<String>,
        /// 原始 JSON 文本。editor 和 worksheet 用 game --capability 查询表单或工作表。worksheet 提交一行 set 或 remove。proposal 按 input_schema 提交。
        #[arg(long)]
        input: String,
    },
}

fn game_error(message: String) -> Value {
    json!({"code":"game-error","message":message})
}

fn invoke<T: Serialize>(
    games: &Games,
    game: &str,
    document: PathBuf,
    data: Option<PathBuf>,
    prepared: Result<impl FnOnce(Source<'_>) -> Result<T, String>, String>,
) -> Result<(), Value> {
    let run = prepared.map_err(game_error)?;
    let document = files::read(&document)?;
    let data = match data {
        Some(path) if path.is_dir() => Some(import(games, game, &path)?),
        Some(path) => Some(files::read_bytes(&path)?),
        None => None,
    };
    let reply = run(Source {
        document: &document,
        data: data.as_deref(),
    })
    .map_err(game_error)?;
    files::write_json(&reply)
}

fn import(games: &Games, game: &str, path: &std::path::Path) -> Result<Vec<u8>, Value> {
    games
        .directory_import(game)
        .and_then(|d| d.ok_or_else(|| format!("游戏 {game} 不支持从本地目录导入")))
        .and_then(|d| d.import(path))
        .map_err(game_error)
}

impl Command {
    /// Write a single compact JSON result to stdout. Preserve the existing
    /// discovery error envelope and game diagnostics, including when host
    /// configuration fails before opening any files or blocking on stdin.
    pub fn execute(self, installation: Result<Games, String>) -> Result<(), Value> {
        let games = installation.map_err(|error| match &self {
            Self::Games => json!({"error": error}),
            _ => json!({"code":"configuration","message":error}),
        })?;
        match self {
            Self::Games => files::write_json(&json!({"games": games.descriptors()})),
            Self::GameExample { game, selection } => {
                let text = games
                    .example(&game, selection.as_deref().unwrap_or("{}"))
                    .map_err(game_error)?;
                files::write_bytes(text.as_bytes())
            }
            Self::GameData { game, directory } => {
                files::write_bytes(&import(&games, &game, &directory)?)
            }
            Self::Game {
                source:
                    DocumentArgs {
                        game,
                        document,
                        data,
                        selection,
                    },
                capability,
                provider,
                input,
                view,
            } => {
                let request = Request {
                    game: game.clone(),
                    selection,
                    capability,
                    provider,
                    input,
                };
                let run = games.prepare_read(&request, view).map_err(game_error)?;
                #[derive(Serialize)]
                #[serde(untagged)]
                enum Output {
                    Raw(crate::Reply),
                    View(crate::GameQuery),
                }
                invoke(
                    &games,
                    &game,
                    document,
                    data,
                    Ok(move |source: Source<'_>| {
                        let reply = run(source)?;
                        if view {
                            reply.into_query().map(Output::View)
                        } else {
                            Ok(Output::Raw(reply))
                        }
                    }),
                )
            }
            Self::GameCopy {
                source:
                    DocumentArgs {
                        game,
                        document,
                        data,
                        selection,
                    },
            } => invoke(
                &games,
                &game,
                document,
                data,
                games.prepare_copy(&GameSelection {
                    game: game.clone(),
                    selection,
                }),
            ),
            Self::GameEdit {
                source:
                    DocumentArgs {
                        game,
                        document,
                        data,
                        selection,
                    },
                capability,
                provider,
                input,
            } => invoke(
                &games,
                &game,
                document,
                data,
                games.prepare_edit(&EditRequest {
                    game: game.clone(),
                    selection,
                    capability,
                    provider,
                    input,
                }),
            ),
        }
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
    crate::finish(app, Games::assemble)?.with_provider_env()
}
