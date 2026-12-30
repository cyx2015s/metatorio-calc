use crate::files::{read, write_json};
use std::io::{self, Write};
use std::path::PathBuf;

use metatorio_activity_io::{
    Evaluation, Mode, NativeExport,
    editor::Change,
    loaders::{self, Loaders},
    project::{self, ActivityCompatibility, ActivityRecovery},
};
use serde_json::{Value, json};

#[derive(Clone, Copy, Debug, clap::ValueEnum)]
enum Export {
    /// 只输出加载器的原生结果。没有导出器时明确报错。
    Native,
    /// 在通用结果中附上可用的原生结果，供桌面等宿主展示。
    Attached,
}

#[derive(Clone, Copy, Debug, clap::ValueEnum)]
enum Unpack {
    /// 原生文档的 UTF-8 原文，保留换行和空白。
    Source,
    /// 可独立运行的通用活动目录。
    Catalog,
    /// 原文、目录、版本和当前加载器的匹配状态。不会执行适配器。
    Recovery,
}

#[derive(Clone, Copy, Debug, clap::ValueEnum)]
enum Replay {
    /// 用版本匹配的已安装加载器重新编译原生文档，支持 --export。
    Native,
    /// 只使用包中的通用活动目录，不读取外部插件。
    Frozen,
}

#[derive(Debug, clap::Args)]
#[command(group(
    clap::ArgGroup::new("data_only")
        .args(["list_loaders", "fields", "set", "freeze", "pack", "unpack"])
        .conflicts_with_all(["solver", "column_generation", "preview", "allow_approximate", "export", "from_project"])
))]
pub(super) struct Args {
    /// 加载器的 UTF-8 文档路径。内置加载器使用 JSON。用 - 从标准输入读取。
    #[arg(required_unless_present = "list_loaders")]
    file: Option<PathBuf>,

    /// 列出本构建注册的加载器及其稳定 ID。
    #[arg(long, conflicts_with_all = ["file", "loader"])]
    list_loaders: bool,

    /// 使用指定的模型加载器。默认读取通用活动目录。
    #[arg(long, value_name = "ID", default_value = loaders::DEFAULT_ID)]
    loader: String,

    /// 列出当前文件可以调整的字段、原始值、单位或可选项。
    #[arg(long)]
    fields: bool,

    /// 批量修改原生参数。可重复。验证成功后将新文件写到标准输出，原文件保持不变。
    #[arg(long, value_name = "ID=VALUE")]
    set: Vec<String>,

    /// 只检查数据并返回合并后的净系数。
    #[arg(long, conflicts_with_all = ["solver", "column_generation"])]
    preview: bool,

    /// 保存可独立复算的活动目录。保留全部候选和模型假设，无需安装原生加载器即可重放。
    #[arg(long)]
    freeze: bool,

    /// 将原文和可复算目录打包为 .mactivity，输出到标准输出。
    #[arg(long)]
    pack: bool,

    /// 从 .mactivity 取回数据，不求解。
    #[arg(long, value_enum, conflicts_with = "loader")]
    unpack: Option<Unpack>,

    /// 明确选择如何预览或求解 .mactivity，校验包中保存的模型版本。
    #[arg(long, value_enum, conflicts_with = "loader")]
    from_project: Option<Replay>,

    /// 全量求解后端。省略时使用当前构建的默认后端。
    #[arg(long, value_name = "NAME")]
    solver: Option<String>,

    /// 使用 HiGHS 列生成求解。
    #[arg(long, conflicts_with = "solver")]
    column_generation: bool,

    /// 与之前预览报告的 revision 匹配才继续，可用于打包、复算、冻结或导出。
    #[arg(long, value_name = "REVISION", conflicts_with_all = ["list_loaders", "fields", "set", "unpack"])]
    expect_revision: Option<String>,

    /// 允许求解作者标为 approximate 的模型。
    #[arg(long)]
    allow_approximate: bool,

    /// 从同一份解导出原生清单，或用 --export=attached 保留通用报告。
    #[arg(long, value_enum, num_args = 0..=1, default_missing_value = "native",
        require_equals = true, conflicts_with = "preview")]
    export: Option<Export>,
}

pub(super) fn run(args: Args) -> Result<(), Value> {
    // Recovery and frozen replay must still work with a broken installation.
    if let Some(part) = args.unpack {
        let (project, _) = recover(&args, matches!(part, Unpack::Recovery))?;
        return match part {
            Unpack::Source => write_source(&project.source),
            Unpack::Catalog => write_document(&project.catalog),
            Unpack::Recovery => write_json(&project),
        };
    }
    if let Some(replay) = args.from_project {
        return replay_project(&args, replay);
    }
    if args.list_loaders {
        let loaders = metatorio_bundle::CATALOG
            .configured()
            .loaders
            .map_err(extension_error)?;
        return write_json(&loaders.descriptors());
    }
    // An editor can be registered separately, even on the reserved
    // catalogue decoder. Resolve forms against the same group as discovery.
    let editing = args.fields || !args.set.is_empty();
    let loaders = if editing {
        metatorio_bundle::CATALOG.configured().loaders
    } else {
        metatorio_bundle::CATALOG.for_loader(&args.loader)
    }
    .map_err(extension_error)?;
    let input = read_input(&args)?;
    if args.pack {
        let document = project::pack(
            &loaders,
            &args.loader,
            &input,
            args.expect_revision.as_deref(),
        )
        .map_err(|e| json!(e))?;
        return write_document(&document);
    }
    if editing {
        let changes = args
            .set
            .iter()
            .map(|pair| {
                let (id, value) = pair.split_once('=').ok_or_else(|| {
                    json!({
                        "code":"invalid-change","message":"--set 需要 ID=VALUE"
                    })
                })?;
                Ok::<_, Value>(Change {
                    id: id.to_owned(),
                    value: value.to_owned(),
                })
            })
            .collect::<Result<_, _>>()?;
        let result = loaders
            .configure(&args.loader, input, changes)
            .map_err(|e| json!(e))?;
        if args.fields {
            return write_json(&result.fields);
        }
        let document = result.document.ok_or_else(|| {
            json!({
                "code":"edit-failed","message":"未收到编辑后的原生模型"
            })
        })?;
        // The editor owns the native encoding. A round trip through Value
        // could change its numeric values or whitespace.
        return write_source(&document);
    }
    evaluate(
        &args,
        &loaders,
        &args.loader,
        input,
        args.expect_revision.as_deref(),
    )
}

fn extension_error(message: String) -> Value {
    json!({"code":"extension-error","message":message})
}

fn read_input(args: &Args) -> Result<String, Value> {
    let file = args
        .file
        .as_ref()
        .ok_or_else(|| json!({"code":"input-error","message":"缺少输入文件"}))?;
    read(file)
}

// Check and run against the very same installed loader snapshot. Only the
// explicit native replay below is allowed to call the adapter.
fn recover(
    args: &Args,
    inspect_installation: bool,
) -> Result<(ActivityRecovery, Option<Loaders>), Value> {
    let input = read_input(args)?;
    let installed = if inspect_installation {
        metatorio_bundle::CATALOG.configured().loaders.ok()
    } else {
        None
    };
    let recovered = project::read(&input, installed.as_ref()).map_err(|e| json!(e))?;
    Ok((recovered, installed))
}

fn replay_project(args: &Args, replay: Replay) -> Result<(), Value> {
    if matches!(replay, Replay::Frozen) && args.export.is_some() {
        return Err(
            json!({"code":"export-unavailable","message":"原生导出需要 --from-project native"}),
        );
    }
    let (project, installed) = recover(args, matches!(replay, Replay::Native))?;
    if args
        .expect_revision
        .as_ref()
        .is_some_and(|expected| expected != &project.revision)
    {
        return Err(json!({"code":"stale-preview","message":"工程包与预览的模型版本不一致"}));
    }
    // Release the unused half of the package before building the LP.
    let (loaders, loader, input) = match replay {
        Replay::Native => {
            drop(project.catalog);
            let loaders = installed
                .filter(|_| project.state == ActivityCompatibility::Matching)
                .ok_or_else(|| json!({
                    "code":"adapter-mismatch","message":"缺少匹配的加载器，可用 --from-project frozen 复算目录",
                    "loader":project.loader, "state":project.state,
                }))?;
            (loaders, project.loader, project.source)
        }
        Replay::Frozen => {
            drop(project.source);
            (
                Loaders::portable(),
                loaders::DEFAULT_ID.to_owned(),
                project.catalog,
            )
        }
    };
    evaluate(args, &loaders, &loader, input, Some(&project.revision))
}

fn evaluate(
    args: &Args,
    loaders: &Loaders,
    loader: &str,
    input: String,
    revision: Option<&str>,
) -> Result<(), Value> {
    let mode = if args.preview || args.freeze {
        Mode::Preview
    } else if args.column_generation {
        Mode::ColumnGeneration
    } else {
        Mode::Full(args.solver.as_deref())
    };
    let report = loaders
        .run(
            loader,
            input,
            Evaluation::new(mode)
                .allow_approximate(args.allow_approximate)
                .export(args.export.is_some())
                .expect_revision(revision),
        )
        .map_err(|e| json!(e))?;
    if args.freeze {
        let frozen = report.frozen_catalog().ok_or_else(
            || json!({"code":"export-unavailable","message":"冻结活动目录需要包含全部候选的预览"}),
        )?;
        return write_json(&frozen);
    }
    if let Some(Export::Native) = args.export {
        return match report.export() {
            Some(NativeExport::Ready { json, .. }) => write_document(json),
            Some(NativeExport::Unavailable { reason }) => {
                Err(json!({"code":"export-unavailable","message":reason}))
            }
            None => {
                Err(json!({"code":"export-unavailable","message":"该加载器未提供原生结果导出"}))
            }
        };
    }
    write_json(&report)
}

// Native source can have significant trailing whitespace, including no
// newline at all. Only the JSON reports use the line-oriented writer.
fn write_source(text: &str) -> Result<(), Value> {
    let mut out = io::stdout().lock();
    out.write_all(text.as_bytes())
        .and_then(|()| out.flush())
        .map_err(|e| json!({"code":"output-error","message":e.to_string()}))
}

fn write_document(json: &str) -> Result<(), Value> {
    writeln!(io::stdout().lock(), "{json}")
        .map_err(|e| json!({"code":"output-error", "message":e.to_string()}))
}
