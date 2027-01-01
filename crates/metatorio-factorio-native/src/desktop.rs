//! Only this view knows how to start a Factorio session or choose Factorio files.
use crate::{
    Projects,
    profiles::ProfilePanel,
    scenario,
    session::{Dialog, Session},
};
use metatorio_extensions::Distribution;
use metatorio_factorio_host::app::{self, FactorioEditor};
use metatorio_runtime::Runtime;
use std::{
    error::Error,
    path::{Path, PathBuf},
    sync::Arc,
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
    pub async fn open(
        self,
        distribution: Distribution,
        data_dir: &Path,
    ) -> Result<Arc<FactorioEditor>, Box<dyn Error>> {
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
        let editor = match self.project {
            Some(project) => {
                let editor = match self.dump {
                    Some(path) => {
                        editor.start_from_dump(data_dir, &path, self.context_id.as_deref())?
                    }
                    None => editor.start(data_dir),
                };
                let path = app::project_path_text(&project)?.to_owned();
                app::import_project_copy(&editor, path, self.context_id.as_deref()).await?;
                editor
            }
            None if self.rows.is_none() && self.dump.is_none() => editor.start(data_dir),
            None => {
                let demo = self.rows.map_or_else(scenario::demo, scenario::document);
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
                editor
                    .with_workspace(Runtime::from_document(demo)?)?
                    .start_from_dump(data_dir, &dump, self.context_id.as_deref())?
            }
        };
        Ok(editor)
    }
}

pub fn attach(
    editor: Arc<FactorioEditor>,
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
