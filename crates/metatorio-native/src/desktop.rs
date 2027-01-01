//! All document installations use the same native tab and window controller.
use crate::games::{Prompt, Window};
use metatorio_games::Games;
use std::{error::Error, path::PathBuf};

pub fn options() -> eframe::NativeOptions {
    eframe::NativeOptions {
        renderer: eframe::Renderer::Wgpu,
        viewport: egui::ViewportBuilder::default()
            .with_inner_size([1240., 790.])
            .with_min_inner_size([1024., 650.]),
        ..Default::default()
    }
}

pub fn workers() -> std::io::Result<tokio::runtime::Runtime> {
    tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
}

/// Call after rendering the current frame so a just-edited draft or a
/// newly started write is protected even during a window close request.
#[derive(Default)]
pub struct CloseGuard {
    closing: bool,
    confirmed: bool,
}

impl CloseGuard {
    pub fn check(&mut self, ctx: &egui::Context, unsaved: bool, pending: bool) {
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

// Paths remain in the desktop. Game readers receive only the file contents.
pub fn game_path(prompt: Prompt) -> Option<PathBuf> {
    let dialog = rfd::FileDialog::new();
    match prompt {
        #[cfg(feature = "workspace")]
        Prompt::Project(intent) => {
            use crate::session::Dialog;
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
        Prompt::Open => dialog.set_title("打开游戏文档").pick_file(),
        Prompt::Companion(label) => dialog.set_title(format!("选择 {label}")).pick_file(),
        Prompt::Directory(label) => dialog.set_title(format!("选择 {label}")).pick_folder(),
        Prompt::Save => dialog.set_title("游戏文档另存为").save_file(),
    }
}

impl eframe::App for Window {
    fn update(&mut self, ctx: &egui::Context, _: &mut eframe::Frame) {
        self.frame(ctx);
    }
}

/// Display exactly the caller's installation. No workspace or additional
/// providers are discovered here.
pub fn run_games(title: &str, games: Games) -> Result<(), Box<dyn Error>> {
    let runtime = workers()?;
    let workers = runtime.handle().clone();
    eframe::run_native(
        title,
        options(),
        Box::new(move |cc| {
            crate::configure(&cc.egui_ctx);
            Ok(Box::new(Window::new(
                &cc.egui_ctx,
                games,
                workers,
                game_path,
            )?))
        }),
    )?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui::{RawInput, ViewportCommand, ViewportEvent, ViewportId};

    #[test]
    fn a_draft_or_running_job_cancels_native_window_close() {
        for (unsaved, pending) in [(false, false), (true, false), (false, true), (true, true)] {
            let mut close = CloseGuard::default();
            let mut input = RawInput::default();
            input
                .viewports
                .get_mut(&ViewportId::ROOT)
                .unwrap()
                .events
                .push(ViewportEvent::Close);
            let out = egui::Context::default().run(input, |ctx| close.check(ctx, unsaved, pending));
            let commands = &out.viewport_output[&ViewportId::ROOT].commands;
            assert_eq!(
                commands
                    .iter()
                    .any(|c| matches!(c, ViewportCommand::CancelClose)),
                unsaved || pending
            );
            assert_eq!(close.closing, unsaved || pending);
        }
    }
}
