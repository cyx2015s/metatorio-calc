use crate::files::{read, write_json};
use serde_json::{Value, json};
use std::path::PathBuf;

#[derive(Debug, clap::Args)]
pub(super) struct Args {
    /// 只读工程文件。
    project_path: PathBuf,
    /// 与该工程匹配的 Factorio 原型 JSON。
    #[arg(long)]
    dump: PathBuf,
    /// 与 MCP 相同的 AnalysisRequest JSON。用 - 读取标准输入。
    /// 前沿请求的 budgets 完整替代本次试算使用的工程预算。
    #[arg(long)]
    request: PathBuf,
    /// 只估价所选物理配置。仅适用于 recipe-quotes。未指定时沿用全量输出。
    #[arg(long)]
    quote_limit: Option<std::num::NonZeroUsize>,
    /// 从命中配置的第几项开始，第一项为 0。
    #[arg(long, requires = "quote_limit")]
    quote_offset: Option<usize>,
    /// 只查原型 ID 包含此字符串的配方，区分大小写。
    #[arg(long, requires = "quote_limit")]
    quote_recipe: Option<String>,
}

pub(super) fn run(args: Args) -> Result<(), Value> {
    use metatorio_shell::app::offline::{QuoteRange, analyze_window};
    let range = args.quote_limit.map(|limit| QuoteRange {
        offset: args.quote_offset.unwrap_or(0),
        limit,
        recipe: args.quote_recipe.as_deref(),
    });
    let report = analyze_window(&args.project_path, &args.dump, &read(&args.request)?, range)
        .map_err(|e| json!({"code":"analysis-error","message":e}))?;
    write_json(&report)
}
