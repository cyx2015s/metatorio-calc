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
}

pub(super) fn run(args: Args) -> Result<(), Value> {
    let report = metatorio_shell::app::offline::analyze(
        &args.project_path,
        &args.dump,
        &read(&args.request)?,
    )
    .map_err(|e| json!({"code":"analysis-error","message":e}))?;
    write_json(&report)
}
