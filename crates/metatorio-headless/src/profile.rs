use metatorio_shell::profiles;
use serde_json::{Value, json};
use std::{fs, io, path::PathBuf};

#[derive(Debug, clap::Args)]
pub(super) struct Args {
    /// 原始 Factorio data-raw-dump.json。单独提供时检查数据并打印上下文 ID。
    dump: PathBuf,
    /// 已确定的规则清单（UTF-8 JSON），需匹配原始上下文。
    #[arg(long, requires = "output")]
    rules: Option<PathBuf>,
    /// 独立的输出文件，拒绝覆盖现有文件。原始 dump 和本地工程不变。
    #[arg(long, requires = "rules")]
    output: Option<PathBuf>,
}

pub(super) fn run(args: Args) -> Result<(), Value> {
    let read_error = |e: io::Error| json!({"code":"input-error","message":e.to_string()});
    let raw = fs::read(args.dump).map_err(read_error)?;
    let result = if let (Some(path), Some(output)) = (args.rules, args.output) {
        let rules = fs::read_to_string(path).map_err(read_error)?;
        profiles::derive_file(&raw, &rules, &output)
    } else {
        profiles::inspect(&raw)
    }
    .map_err(|e| json!({"code":"profile-error","message":e}))?;
    crate::files::write_json(&result)
}
