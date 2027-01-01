//! Only this view knows how to start a Factorio session or choose Factorio files.
use crate::{
    Projects,
    profiles::ProfilePanel,
    scenario,
    session::{Dialog, Session},
};
use metatorio_extensions::Distribution;
use metatorio_factorio_host::app::FactorioEditor;
use metatorio_runtime::Runtime;
use std::{
    error::Error,
    path::{Path, PathBuf},
};

#[derive(clap::Args)]
#[group(id = "factorio", multiple = true)]
pub struct Startup {
    /// 导入工程副本
    #[arg(long)]
    project: Option<PathBuf>,
    /// 使用指定的 Factorio data-raw-dump.json
    #[arg(long)]
    dump: Option<PathBuf>,
    /// 对照原始数据编辑规则或研究记录
    #[arg(long, requires = "dump", conflicts_with_all = ["context_id", "project", "rows"])]
    capture: Option<PathBuf>,
    /// 核对原型上下文编号或指定旧工程别名
    #[arg(long, requires = "dump")]
    context_id: Option<String>,
    /// 生成指定行数的冶炼测试工程
    #[arg(long, conflicts_with = "project")]
    rows: Option<usize>,
}

impl Startup {
    pub fn profile(&self, distribution: Distribution) -> Option<ProfilePanel> {
        Some(ProfilePanel::load(
            self.dump.clone()?,
            self.capture.clone()?,
            move || distribution.configured_profiles(),
        ))
    }
    pub fn open(self, distribution: Distribution) -> Result<FactorioEditor, Box<dyn Error>> {
        if self.rows.is_some_and(|n| n < 3) {
            return Err("--rows 至少为 3".into());
        }
        if self
            .context_id
            .as_ref()
            .is_some_and(|id| id.trim().is_empty())
        {
            return Err("上下文 ID 不能为空".into());
        }
        let editor = FactorioEditor::configured(distribution)?;
        // No arguments always opens the shared game chooser, even in a source checkout.
        if self.project.is_none() && self.dump.is_none() && self.rows.is_none() {
            return Ok(editor);
        }
        let demo = self.project.is_none();
        let editor = if demo {
            editor.with_workspace(Runtime::from_document(
                self.rows.map_or_else(scenario::demo, scenario::document),
            )?)?
        } else {
            editor
        };
        let dump = self
            .dump
            .or_else(|| {
                let sample = Path::new("assets/data-raw-dump.json");
                (Path::new("crates/metatorio-factorio-native/Cargo.toml").is_file()
                    && sample.is_file())
                .then(|| sample.to_owned())
            })
            .or_else(|| pick(&Dialog::LoadDump))
            .ok_or("未选择原型数据")?;
        Ok(editor.with_local_dump(&dump, self.context_id.as_deref(), self.project.as_deref())?)
    }
}

pub fn attach(
    editor: FactorioEditor,
    ctx: &egui::Context,
    workers: tokio::runtime::Handle,
) -> Result<Projects, String> {
    let mut session = Session::from_state(editor, ctx, workers)?;
    if let Some(scope) = session.first_scope() {
        session.send(scope.solve());
    }
    Ok(Projects::new(session, pick))
}

pub fn save_profile() -> Result<Option<PathBuf>, String> {
    Ok(rfd::FileDialog::new()
        .set_title("另存规则副本 · 请选择新文件名")
        .add_filter("Factorio 原型数据", &["json"])
        .set_file_name("profile-dump.json")
        .save_file())
}

fn pick(intent: &Dialog) -> Option<PathBuf> {
    let dialog = rfd::FileDialog::new();
    match intent {
        Dialog::ExchangePorts => dialog
            .set_title("载入单向交换端口")
            .add_filter("JSON", &["json"])
            .pick_file(),
        Dialog::OpenProject | Dialog::OpenCopy => dialog
            .set_title(if matches!(intent, Dialog::OpenCopy) {
                "导入工程副本"
            } else {
                "打开工程 · 可写文件将自动保存"
            })
            .add_filter("Metatorio", &["metatorio", "fpp", "json"])
            .pick_file(),
        Dialog::LoadDump => dialog
            .set_title("选择 Factorio 原型数据")
            .add_filter("JSON", &["json"])
            .pick_file(),
        Dialog::SaveAs { base } => dialog
            .set_title(format!(
                "另存项目 #{} · 后续编辑将自动保存到此文件",
                base.project.0
            ))
            .add_filter("Metatorio", &["metatorio"])
            .set_file_name("factory.metatorio")
            .save_file(),
    }
}
