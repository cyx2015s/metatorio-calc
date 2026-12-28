//! A one-shot caller. It only knows how to read files and pass their content
//! to the same game registration used by interactive hosts.
use crate::files;
use metatorio_shell::{
    extensions::Extensions,
    games::{Request, Source},
};
use serde_json::{Value, json};
use std::path::PathBuf;

#[derive(Debug, clap::Args)]
pub struct Args {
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
}

pub(super) fn run(args: Args) -> Result<(), Value> {
    let games =
        Extensions::configured_games().map_err(|e| json!({"code":"configuration","message":e}))?;
    let document = files::read(&args.document)?;
    let data = args
        .data
        .map(|path| {
            std::fs::read(&path).map_err(|e| {
                json!({
                    "code":"input-error","message":format!("{}: {e}",path.display())
                })
            })
        })
        .transpose()?;
    let reply = games
        .execute(
            Source {
                document: &document,
                data: data.as_deref(),
            },
            &Request {
                game: args.game,
                capability: args.capability,
                provider: args.provider,
                selection: args.selection,
                input: args.input,
            },
        )
        .map_err(|e| json!({"code":"game-error","message":e}))?;
    files::write_json(&reply)
}
