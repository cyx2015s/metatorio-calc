use crate::files::{read, write_json};
use std::path::PathBuf;

use metatorio_factorio_host::activities::loaders;
use metatorio_factorio_host::app::exchange::{Input, offline};
use serde_json::{Value, json};

#[derive(Debug, clap::Args)]
pub(super) struct Args {
    /// 只读工程文件。
    project_path: PathBuf,
    /// 对应的 Factorio 原型 JSON。
    #[arg(long)]
    dump: PathBuf,
    /// 外部模型文件。用 - 从标准输入读取，可接 activities --freeze。
    #[arg(long)]
    model: PathBuf,
    /// 交换端口的 JSON 数组。模型来自文件时也可用 - 从标准输入读取端口。
    #[arg(long)]
    ports: PathBuf,
    /// 外部模型加载器。默认读取通用活动目录。
    #[arg(long, value_name = "ID", default_value = loaders::DEFAULT_ID)]
    loader: String,
    /// 要求外部模型与预览时的 revision 一致。
    #[arg(long)]
    expect_revision: Option<String>,
    /// 允许使用声明了近似假设的外部模型。
    #[arg(long)]
    allow_approximate: bool,
    /// 选择工程文件中的项目 ID。
    #[arg(long, value_name = "ID")]
    project: Option<u64>,
    /// 选择项目中的普通工厂 ID。
    #[arg(long, value_name = "ID")]
    factory: Option<u64>,
}

pub(super) fn run(args: Args) -> Result<(), Value> {
    if args.model.as_os_str() == "-" && args.ports.as_os_str() == "-" {
        return Err(
            json!({"code":"input-error", "message":"--model 和 --ports 只能有一项从标准输入读取"}),
        );
    }
    let report = Input::parse(
        args.loader,
        read(&args.model)?,
        &read(&args.ports)?,
        args.expect_revision,
        args.allow_approximate,
    )
    .and_then(|input| {
        offline(
            metatorio_bundle::BUNDLED,
            &args.project_path,
            &args.dump,
            args.project,
            args.factory,
            input,
        )
    })
    .map_err(|e| json!({"code":"exchange-error", "message":e}))?;

    write_json(&report)
}
