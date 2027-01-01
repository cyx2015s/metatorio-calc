use metatorio_activity_io::editor::Change;
use metatorio_bundle::BUNDLED;
use metatorio_extensions::profiles;
use serde_json::{Value, json};
use std::{fs, io, path::PathBuf};

#[derive(Debug, clap::Args)]
pub(super) struct Args {
    /// 原始 Factorio data-raw-dump.json。单独提供时检查数据并打印上下文 ID。
    dump: PathBuf,
    /// 已确定的规则清单（UTF-8 JSON），需匹配原始上下文。
    #[arg(long, requires = "output", group = "source")]
    rules: Option<PathBuf>,
    /// 势力采集文件或可重放的规则档。未指定 --output 时预览表单和变更。
    #[arg(long, group = "source")]
    capture: Option<PathBuf>,
    /// 显式信任的本机编译器清单，可重复。默认使用 METATORIO_LUA_PROFILES。
    #[arg(long, requires = "capture")]
    compiler: Vec<PathBuf>,
    /// 同时提交一批选择，每项都使用“扩展ID/字段=选项”。
    #[arg(long = "set", requires = "capture", value_parser = assignment)]
    edits: Vec<Change>,
    /// 仅向标准输出写可重放的已编译规则。
    #[arg(long, requires = "capture", conflicts_with = "output")]
    rules_only: bool,
    /// 独立的输出文件，拒绝覆盖现有文件。原始 dump 和本地工程不变。
    #[arg(long, requires = "source")]
    output: Option<PathBuf>,
}

fn assignment(text: &str) -> Result<Change, String> {
    let (id, value) = text.split_once('=').ok_or("需要 扩展ID/字段=选项")?;
    Ok(Change {
        id: id.to_owned(),
        value: value.to_owned(),
    })
}

pub(super) fn run(args: Args) -> Result<(), Value> {
    let read_error = |e: io::Error| json!({"code":"input-error","message":e.to_string()});
    let invalid = |e: String| json!({"code":"profile-error","message":e});
    let raw = fs::read(args.dump).map_err(read_error)?;
    let result = if let Some(path) = args.capture {
        let text = crate::files::read(&path)?;
        let compilers = if args.compiler.is_empty() {
            BUNDLED.configured_profiles()
        } else {
            let paths = args
                .compiler
                .iter()
                .map(fs::canonicalize)
                .collect::<io::Result<Vec<_>>>()
                .map_err(read_error)?;
            BUNDLED.scripts.profiles(paths)
        }
        .map_err(invalid)?;
        let source = profiles::ProfileSource::new(raw);
        let preview = compilers
            .preview(&source, &text, args.edits)
            .map_err(invalid)?;
        if let Some(output) = args.output {
            profiles::derive_file(
                source.bytes(),
                &preview.into_rules().map_err(invalid)?,
                &output,
            )
        } else if args.rules_only {
            let rules = preview.into_rules().map_err(invalid)?;
            let value: Value = serde_json::from_str(&rules).map_err(|e| invalid(e.to_string()))?;
            return crate::files::write_json(&value);
        } else {
            return crate::files::write_json(&preview);
        }
    } else if let (Some(path), Some(output)) = (args.rules, args.output) {
        let rules = fs::read_to_string(path).map_err(read_error)?;
        profiles::derive_file(&raw, &rules, &output)
    } else {
        profiles::inspect(&raw)
    }
    .map_err(invalid)?;
    crate::files::write_json(&result)
}
