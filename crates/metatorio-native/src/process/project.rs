//! Opening a file only inspects it. The current workspace stays live until
//! the user selects a representation and that exact preview is reproduced.
use super::{Document, ProcessPanel, Transition, Update};
use egui::{Label, Ui};
use metatorio_shell::activities::{
    loaders::DEFAULT_ID,
    project::{self, ActivityCompatibility, ActivityRecovery},
};
use std::{
    io::Write,
    path::{Path, PathBuf},
    sync::Arc,
};

#[derive(Clone, Copy)]
pub(super) enum Choice {
    Native,
    Frozen,
}

#[derive(Default)]
pub(super) struct File {
    pub path: PathBuf,
    // A read-only replay must not replace the native text and adapter stamp
    // with those of the catalog loader when saved under a different name.
    frozen: Option<Arc<String>>,
}

pub(super) struct Review {
    path: PathBuf,
    raw: Arc<String>,
    data: Arc<ActivityRecovery>,
    confirm: Option<Choice>,
}

impl Review {
    pub fn adopt(self, choice: Choice) -> File {
        File {
            path: self.path,
            frozen: matches!(choice, Choice::Frozen).then_some(self.raw),
        }
    }
}

fn write_new(path: &Path, text: &str) -> std::io::Result<()> {
    let parent = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    let mut temp = tempfile::NamedTempFile::new_in(parent)?;
    temp.write_all(text.as_bytes())?;
    temp.as_file().sync_all()?;
    temp.persist_noclobber(path).map_err(|e| e.error)?;
    Ok(())
}

#[cfg(feature = "desktop")]
#[derive(Clone, Copy)]
pub(super) enum Dialog {
    Open,
    SaveAs,
}

impl ProcessPanel {
    /// Inspect even if the application's configured adapters failed to load.
    pub fn open_project_file(&mut self, path: PathBuf) {
        if self.job.is_some() || self.review.is_some() || self.confirm_import.is_some() {
            return;
        }
        let loaders = self.loaders.clone();
        self.work("正在检查产线工程", false, move || {
            let raw = std::fs::read_to_string(&path)
                .map_err(|e| format!("无法读取 {}，{e}", path.display()))?;
            let data = project::read(&raw, Some(&loaders))
                .map_err(|e| format!("无法打开 {}，{e}", path.display()))?;
            Ok(Update::Inspect(Box::new(Review {
                path,
                raw: Arc::new(raw),
                data: Arc::new(data),
                confirm: None,
            })))
        });
    }

    fn restore(&mut self, choice: Choice) {
        let Some(review) = self.review.as_ref() else {
            return;
        };
        let data = review.data.clone();
        let (id, editable) = match choice {
            Choice::Native => {
                if data.state != ActivityCompatibility::Matching {
                    self.error = Some("加载器版本不匹配，只能使用冻结目录。".into());
                    return;
                }
                let editable = self
                    .providers
                    .iter()
                    .any(|d| d.id == data.loader && d.editable);
                (data.loader.clone(), editable)
            }
            Choice::Frozen => (DEFAULT_ID.into(), false),
        };
        self.run("正在核对原有预览", move |loaders| {
            let source = match choice {
                Choice::Native => &data.source,
                Choice::Frozen => &data.catalog,
            };
            let doc = Document::read(
                &loaders,
                id,
                editable,
                Arc::new(source.clone()),
                vec![],
                Some(&data.revision),
            )?;
            Ok(Update::Preview(Box::new(doc), Transition::Restore(choice)))
        });
    }

    /// Only a successfully published new file marks the current history entry
    /// clean. There is no automatic save binding to a .mactivity path.
    pub fn save_project_as(&mut self, mut path: PathBuf) {
        let Some(doc) = self.ready() else { return };
        if doc.changed() {
            self.error = Some("请先应用或还原参数，再另存产线工程。".into());
            return;
        }
        if path.extension().is_none() {
            path.set_extension("mactivity");
        } else if !path
            .extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case("mactivity"))
        {
            self.error = Some(format!(
                "请选择 .mactivity 文件名，当前路径为 {}",
                path.display()
            ));
            return;
        }
        let loader = doc.loader.clone();
        let source = doc.text.clone();
        let revision = doc.preview.revision().to_owned();
        let frozen = self.file.as_ref().and_then(|f| f.frozen.clone());
        let loaders = self.loaders.clone();
        self.work("正在另存产线工程", true, move || {
            let raw = match frozen {
                Some(text) => text,
                None => Arc::new(
                    project::pack(&loaders, &loader, &source, Some(&revision))
                        .map_err(|e| format!("无法打包 {}，{e}", path.display()))?,
                ),
            };
            write_new(&path, &raw)
                .map_err(|e| format!("另存失败，不会覆盖已有文件 {}。{e}", path.display()))?;
            Ok(Update::Saved(path))
        });
    }

    #[cfg(feature = "desktop")]
    fn pick(&mut self, dialog: Dialog) {
        // Keep a save request pending across navigation, including the gap
        // between the system dialog closing and the main loop reading its path.
        let saving = matches!(dialog, Dialog::SaveAs);
        self.work("请选择 .mactivity 文件", saving, move || {
            let rt = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .map_err(|e| e.to_string())?;
            let file = rt.block_on(async {
                let picker = rfd::AsyncFileDialog::new().add_filter("产线工程", &["mactivity"]);
                match dialog {
                    Dialog::Open => picker.set_title("打开产线工程").pick_file().await,
                    Dialog::SaveAs => {
                        picker
                            .set_title("另存产线工程 · 请选用新文件名")
                            .set_file_name("line.mactivity")
                            .save_file()
                            .await
                    }
                }
            });
            Ok(Update::Picked(dialog, file.map(|f| f.path().to_owned())))
        });
    }

    pub(super) fn project_bar(&mut self, ui: &mut Ui) {
        if !cfg!(feature = "desktop") && self.file.is_none() {
            return;
        }
        ui.horizontal_wrapped(|ui| {
            #[cfg(feature = "desktop")]
            {
                if ui
                    .button("打开产线工程…")
                    .on_hover_text("检查 .mactivity 文件，选择恢复方式")
                    .clicked()
                {
                    self.pick(Dialog::Open);
                }
                if ui
                    .add_enabled(
                        self.ready().is_some_and(|doc| !doc.changed()),
                        egui::Button::new("另存产线工程…"),
                    )
                    .on_hover_text("保存原生文档和冻结目录。只写新文件，不自动保存。")
                    .clicked()
                {
                    self.pick(Dialog::SaveAs);
                }
            }
            if self.import.is_none()
                && let Some(file) = &self.file
            {
                ui.weak(if file.frozen.is_some() {
                    "只读冻结目录 · 另存保留原包"
                } else if self.edited_copy() {
                    "有未保存修改"
                } else {
                    "已保存"
                });
                let path = file.path.display().to_string();
                ui.add(Label::new(&path).truncate()).on_hover_text(path);
            }
        });
    }

    pub(super) fn review_view(&mut self, ui: &mut Ui) {
        let dirty = self.unsaved();
        let Some(review) = self.review.as_mut() else {
            return;
        };
        let data = &review.data;
        ui.heading("打开产线工程");
        ui.label(review.path.display().to_string());
        ui.label(format!(
            "加载器 {} · 模型版本 {}",
            data.loader, data.revision
        ));
        if let Some(stamp) = &data.adapter_revision {
            ui.weak(format!("保存时的加载器指纹 {stamp}"));
        }
        ui.label(match data.state {
            ActivityCompatibility::Matching => {
                "加载器版本匹配。恢复原生工程会运行当前加载器，并核对预览。"
            }
            ActivityCompatibility::Missing => "未安装对应加载器。可复制原文或按冻结目录复算。",
            ActivityCompatibility::Changed => "加载器版本已变化。为保留原有含义，已停用原生编辑。",
            ActivityCompatibility::Unpinned => "缺少可核对的加载器版本。仅提供原文和冻结目录。",
        });
        ui.weak("检查文件时不执行原生加载器。冻结目录保留全部候选和假设，不含原生表单和专属导出。");
        let mut request = None;
        let mut back = false;
        ui.horizontal_wrapped(|ui| {
            if data.state == ActivityCompatibility::Matching && ui.button("恢复原生工程").clicked()
            {
                request = Some(Choice::Native);
            }
            if ui.button("按冻结目录打开").clicked() {
                request = Some(Choice::Frozen);
            }
            if ui.button("复制原文").clicked() {
                ui.ctx().copy_text(data.source.clone());
            }
            back = ui.button("返回试算台").clicked();
        });
        if back {
            self.review = None;
            self.error = None;
            return;
        }
        if dirty && request.is_some() {
            review.confirm = request.take();
        }
        if review.confirm.is_some() {
            let modal = egui::Modal::new(ui.id().with("replace-activity")).show(ui.ctx(), |ui| {
                ui.label("校验通过后会替换未保存的副本、草稿和历史。");
                ui.horizontal(|ui| {
                    (
                        ui.button("继续编辑").clicked(),
                        ui.button("确认替换").clicked(),
                    )
                })
                .inner
            });
            if modal.inner.0 || modal.should_close() {
                review.confirm = None;
            } else if modal.inner.1 {
                request = review.confirm.take();
            }
        }
        if let Some(choice) = request {
            self.restore(choice);
        }
    }
}
