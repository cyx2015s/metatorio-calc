use clap::Parser;
use metatorio_native::{
    configure,
    games::{GamesPanel, Prompt},
    process::ProcessPanel,
    profiles::ProfilePanel,
    scenario,
    session::{Dialog, Session},
};
use metatorio_runtime::Runtime;
use metatorio_shell::app::AppState;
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
    /// Factorio data-raw-dump.json (repository fixture or file picker if omitted)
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
    /// Open native game documents using the installed games and providers only
    #[arg(long, conflicts_with_all = ["project", "dump", "rows", "processes", "capture", "context_id"])]
    games: bool,
    /// Use the repeated-furnace benchmark instead of the short demo
    #[arg(long, conflicts_with = "project")]
    rows: Option<usize>,
}

enum Workspace {
    Games(Box<GamesPanel>),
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
            Workspace::Games(panel) => {
                egui::CentralPanel::default().show(ctx, |ui| panel.show(ui));
                (panel.unsaved(), panel.pending())
            }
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

// All game dialogs and file I/O run on blocking workers. No path is passed
// to the game reader or its providers.
fn game_path(prompt: Prompt) -> Option<PathBuf> {
    let dialog = rfd::FileDialog::new();
    match prompt {
        Prompt::Open => dialog.set_title("打开游戏文档副本").pick_file(),
        Prompt::Companion(label) => dialog.set_title(format!("选择 {label}")).pick_file(),
        Prompt::Save => dialog
            .set_title("另存游戏文档 · 请选择新的文件名")
            .save_file(),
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

// Only use a local checkout. A packaged binary must never consult its builder's paths.
fn repository_dump(cwd: Option<&Path>, exe: Option<&Path>) -> Option<PathBuf> {
    let fixture = |root: &Path| {
        let path = root.join("assets/data-raw-dump.json");
        (root.join("crates/metatorio-native/Cargo.toml").is_file() && path.is_file())
            .then_some(path)
    };
    cwd.and_then(fixture).or_else(|| {
        let profile = exe?.parent()?;
        let target = profile.parent()?;
        if !matches!(profile.file_name()?.to_str()?, "debug" | "release")
            || target.file_name()? != "target"
        {
            return None;
        }
        fixture(target.parent()?)
    })
}

fn load_project(
    options: Options,
    sample: impl FnOnce() -> Option<PathBuf>,
    pick: impl FnOnce() -> Option<PathBuf>,
) -> Result<Option<AppState>, Box<dyn Error>> {
    if options.rows.is_some_and(|n| n < 3) {
        return Err("--rows 至少为 3".into());
    }
    let dump = options.dump.or_else(sample);
    // A manually chosen catalog may not support the demo recipes. Allow the
    // user to import their own project in the existing empty editor instead.
    let demo = options.project.is_none() && (dump.is_some() || options.rows.is_some());
    let Some(dump) = dump.or_else(pick) else {
        return Ok(None);
    };
    if options
        .context_id
        .as_ref()
        .is_some_and(|id| id.trim().is_empty())
    {
        return Err("上下文 ID 不能为空".into());
    }
    let runtime = if demo {
        Runtime::from_document(options.rows.map_or_else(scenario::demo, scenario::document))?
    } else {
        Runtime::new()
    };
    Ok(Some(
        AppState::default()
            .with_workspace(runtime)?
            .with_local_dump(
                &dump,
                options.context_id.as_deref(),
                options.project.as_deref(),
            )?,
    ))
}

fn main() -> Result<(), Box<dyn Error>> {
    let options = Options::parse();
    let games = options.games;
    let profile = options.dump.clone().zip(options.capture.clone());
    let projects = if games || options.processes || profile.is_some() {
        None
    } else {
        let Some(state) = load_project(
            options,
            || {
                repository_dump(
                    std::env::current_dir().ok().as_deref(),
                    std::env::current_exe().ok().as_deref(),
                )
            },
            || {
                rfd::FileDialog::new()
                    .set_title("选择 Factorio 原型数据 data-raw-dump.json · 取消退出")
                    .add_filter("JSON", &["json"])
                    .pick_file()
            },
        )?
        else {
            return Ok(());
        };
        Some(state)
    };
    let workers = (games || projects.is_some())
        .then(|| {
            tokio::runtime::Builder::new_multi_thread()
                .worker_threads(2)
                .enable_all()
                .build()
        })
        .transpose()?;
    let games_panel = if games {
        Some(GamesPanel::new(
            metatorio_shell::extensions::Extensions::configured_games()?,
            workers.as_ref().unwrap().handle().clone(),
            game_path,
        )?)
    } else {
        None
    };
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
            let workspace = if let Some(games) = games_panel {
                Workspace::Games(Box::new(games))
            } else if let Some((dump, capture)) = profile {
                Workspace::Profiles(Box::new(ProfilePanel::open(dump, capture)))
            } else if let Some((state, handle)) = project_host {
                let mut session = Session::from_state(state, &cc.egui_ctx, handle)?;
                if let Some(first) = session.first_scope() {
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn game_documents_do_not_accept_workspace_arguments() {
        let games = ["native", "--games"];
        assert!(Options::try_parse_from(games).unwrap().games);
        for other in ["--processes", "--project=file", "--dump=raw", "--rows=10"] {
            assert!(Options::try_parse_from(games.into_iter().chain([other])).is_err());
        }
    }

    #[test]
    fn a_packaged_executable_does_not_search_its_build_tree() {
        let root = tempfile::tempdir().unwrap();
        let repo = root.path();
        let dump = repo.join("assets/data-raw-dump.json");
        std::fs::create_dir(repo.join("assets")).unwrap();
        std::fs::write(&dump, "{}").unwrap();
        let packaged = repo.join("target/py-turd/metatorio-native.exe");
        assert_eq!(repository_dump(Some(repo), Some(&packaged)), None);
        std::fs::create_dir_all(repo.join("crates/metatorio-native")).unwrap();
        std::fs::write(repo.join("crates/metatorio-native/Cargo.toml"), "").unwrap();
        assert_eq!(repository_dump(Some(repo), None).as_ref(), Some(&dump));
        for profile in ["debug", "release"] {
            let exe = repo
                .join("target")
                .join(profile)
                .join("metatorio-native.exe");
            assert_eq!(repository_dump(None, Some(&exe)).as_ref(), Some(&dump));
        }
        assert_eq!(repository_dump(packaged.parent(), Some(&packaged)), None);
    }

    #[test]
    fn selecting_dump_opens_empty_editor_or_requested_project_without_demo_rows() {
        let temp = tempfile::tempdir().unwrap();
        let raw = include_bytes!("../../../example/extensions/line-exchange/dump.json");
        let dump = temp.path().join("dump.json");
        let project = temp.path().join("factory.metatorio");
        std::fs::write(&dump, raw).unwrap();
        std::fs::write(
            &project,
            include_bytes!("../../../example/extensions/line-exchange/factory.metatorio"),
        )
        .unwrap();

        let options = || Options::parse_from(["native"]);
        let pick = || Some(dump.clone());
        let never = || -> Option<PathBuf> { panic!("unexpected fallback") };
        assert!(load_project(options(), || None, || None).unwrap().is_none());
        let empty = load_project(options(), || None, pick).unwrap().unwrap();
        let id = metatorio_shell::profiles::context_id(raw);
        empty
            .try_read(|r| {
                assert_eq!(r.active_context(), Some(id.as_str()));
                assert_eq!(r.state().project_rows().len(), 0);
            })
            .unwrap()
            .unwrap();

        let imported = load_project(
            Options {
                project: Some(project),
                ..options()
            },
            || None,
            pick,
        )
        .unwrap()
        .unwrap();
        imported
            .try_read(|r| {
                assert_eq!(r.state().project_rows().len(), 1);
                assert_eq!(
                    r.state().project_rows().next().unwrap().name(),
                    "铁板联合生产"
                );
            })
            .unwrap()
            .unwrap();
        let example = load_project(options(), pick, never).unwrap().unwrap();
        assert_eq!(
            example
                .try_read(|r| r.state().project_rows().len())
                .unwrap(),
            Some(1)
        );
        let invalid = Options {
            dump: Some(temp.path().join("missing.json")),
            ..options()
        };
        assert!(load_project(invalid, never, never).is_err());
    }
}
