use clap::Parser;
use metatorio_native::{
    configure,
    process::ProcessPanel,
    profiles::ProfilePanel,
    project::Scope,
    scenario,
    session::{Dialog, Session},
};
use metatorio_runtime::Runtime;
use metatorio_shell::app::load_context_dump;
use std::{
    error::Error,
    path::{Path, PathBuf},
};

#[derive(Parser)]
#[command(about = "Metatorio 原生实验编辑器。仅导入副本，另存后才绑定自动保存路径。")]
struct Options {
    /// Open a detached copy instead of the example
    #[arg(long)]
    project: Option<PathBuf>,
    /// Factorio data-raw-dump.json (defaults to the repository fixture)
    #[arg(long)]
    dump: Option<PathBuf>,
    /// Review a force capture or replayable rules against the original --dump
    #[arg(long, requires = "dump", conflicts_with_all = ["context_id", "project", "processes", "rows"])]
    capture: Option<PathBuf>,
    /// Check the dump's content ID, or use an explicit legacy alias
    #[arg(long, requires = "dump")]
    context_id: Option<String>,
    /// Run the independent workbench without loading any Factorio data
    #[arg(long, conflicts_with_all = ["project", "dump", "rows"])]
    processes: bool,
    /// Use the repeated-furnace benchmark instead of the short demo
    #[arg(long, conflicts_with = "project")]
    rows: Option<usize>,
}

enum Workspace {
    Projects(Box<Session>),
    Processes(Box<ProcessPanel>),
    Profiles(Box<ProfilePanel>),
}

struct Desktop {
    workspace: Workspace,
    closing: bool,
    confirmed: bool,
}

impl eframe::App for Desktop {
    fn update(&mut self, ctx: &egui::Context, _: &mut eframe::Frame) {
        let (unsaved, pending) = match &mut self.workspace {
            Workspace::Profiles(panel) => {
                egui::CentralPanel::default().show(ctx, |ui| panel.show(ui, choose_profile_path));
                (panel.unsaved(), panel.pending())
            }
            Workspace::Processes(panel) => {
                egui::CentralPanel::default().show(ctx, |ui| panel.show(ui));
                (panel.unsaved(), panel.writing())
            }
            Workspace::Projects(session) => {
                if let Some(intent) = session.frame(ctx) {
                    let path = match &intent {
                        Dialog::ExchangePorts => rfd::FileDialog::new()
                            .set_title("载入单向交换端口")
                            .add_filter("JSON", &["json"])
                            .pick_file(),
                        Dialog::OpenCopy => rfd::FileDialog::new()
                            .set_title("导入工程副本")
                            .add_filter("Metatorio", &["metatorio", "fpp", "json"])
                            .pick_file(),
                        Dialog::SaveAs { base } => rfd::FileDialog::new()
                            .set_title(format!(
                                "另存项目 #{} · 后续编辑将自动保存到此文件",
                                base.project.0
                            ))
                            .add_filter("Metatorio", &["metatorio"])
                            .set_file_name("factory.metatorio")
                            .save_file(),
                    };
                    if let Some(path) = path {
                        session.complete_dialog(intent, path);
                    }
                }
                (session.unsaved(), session.pending() > 0)
            }
        };
        if ctx.input(|i| i.viewport().close_requested()) && !self.confirmed && (unsaved || pending)
        {
            ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
            self.closing = true;
        }
        if self.closing {
            egui::Modal::new(egui::Id::new("exit")).show(ctx, |ui| {
                ui.heading("退出原生编辑器");
                if pending {
                    ui.label("正在处理后台任务，请等待写入完成。");
                } else if ui
                    .button(if unsaved {
                        "退出并放弃未保存的更改"
                    } else {
                        "退出"
                    })
                    .clicked()
                {
                    self.confirmed = true;
                    ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                }
                if ui.button("返回编辑").clicked() {
                    self.closing = false;
                }
            });
        }
    }
}

// Invoked on the profile worker, never in an egui frame.
fn choose_profile_path() -> Result<Option<PathBuf>, String> {
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|e| e.to_string())?;
    Ok(rt.block_on(async {
        rfd::AsyncFileDialog::new()
            .set_title("另存规则副本 · 请选择新文件名")
            .add_filter("Factorio 原型数据", &["json"])
            .set_file_name("profile-dump.json")
            .save_file()
            .await
            .map(|file| file.path().to_owned())
    }))
}

fn load_project(options: Options) -> Result<Runtime, Box<dyn Error>> {
    if options.rows.is_some_and(|n| n < 3) {
        return Err("--rows 至少为 3".into());
    }
    let mut runtime = if options.project.is_some() {
        Runtime::new()
    } else {
        Runtime::from_document(options.rows.map_or_else(scenario::demo, scenario::document))?
    };
    let dump = options.dump.unwrap_or_else(|| {
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../assets/data-raw-dump.json")
    });
    if options
        .context_id
        .as_ref()
        .is_some_and(|id| id.trim().is_empty())
    {
        return Err("上下文 ID 不能为空".into());
    }
    let (id, store) = load_context_dump(&dump, options.context_id.as_deref())
        .map_err(|e| format!("{} · {e}", dump.display()))?;
    runtime.install_context(id.clone(), store);
    runtime.set_active_context(Some(id));
    if let Some(path) = options.project {
        runtime.load_document_file(path)?;
    }
    Ok(runtime)
}

fn main() -> Result<(), Box<dyn Error>> {
    let options = Options::parse();
    let profile = options.dump.clone().zip(options.capture.clone());
    let projects = if options.processes || profile.is_some() {
        None
    } else {
        Some(load_project(options)?)
    };
    let workers = projects
        .as_ref()
        .map(|_| {
            tokio::runtime::Builder::new_multi_thread()
                .worker_threads(2)
                .enable_all()
                .build()
        })
        .transpose()?;
    let project_host = projects.zip(workers.as_ref().map(|w| w.handle().clone()));
    let config = eframe::NativeOptions {
        renderer: eframe::Renderer::Wgpu,
        viewport: egui::ViewportBuilder::default()
            .with_inner_size([1240., 790.])
            .with_min_inner_size([1024., 650.]),
        ..Default::default()
    };
    eframe::run_native(
        "Metatorio · 原生实验编辑器",
        config,
        Box::new(move |cc| {
            configure(&cc.egui_ctx);
            let workspace = if let Some((dump, capture)) = profile {
                Workspace::Profiles(Box::new(ProfilePanel::open(dump, capture)))
            } else if let Some((runtime, handle)) = project_host {
                let first = runtime
                    .state
                    .document()
                    .projects
                    .iter()
                    .find_map(Scope::first);
                let mut session = Session::new(runtime, &cc.egui_ctx, handle)?;
                if let Some(first) = first {
                    session.send(first.solve());
                }
                Workspace::Projects(Box::new(session))
            } else {
                Workspace::Processes(Box::default())
            };
            Ok(Box::new(Desktop {
                workspace,
                closing: false,
                confirmed: false,
            }))
        }),
    )?;
    Ok(())
}
