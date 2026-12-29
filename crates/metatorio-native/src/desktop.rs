//! Native window support for the standalone game registry and the full editor.
use crate::games::{GamesPanel, Prompt};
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

// Called by a blocking worker. Game readers receive the file contents,
// never permission to inspect or overwrite either path.
fn game_path(prompt: Prompt) -> Option<PathBuf> {
    let dialog = rfd::FileDialog::new();
    match prompt {
        Prompt::Open => dialog.set_title("打开游戏文档副本").pick_file(),
        Prompt::Companion(label) => dialog.set_title(format!("选择 {label}")).pick_file(),
        Prompt::Directory(label) => dialog.set_title(format!("选择 {label}")).pick_folder(),
        Prompt::Save => dialog
            .set_title("另存游戏文档 · 请选择新的文件名")
            .save_file(),
    }
}

struct GameWindow {
    panel: GamesPanel,
    close: CloseGuard,
}

impl eframe::App for GameWindow {
    fn update(&mut self, ctx: &egui::Context, _: &mut eframe::Frame) {
        egui::CentralPanel::default().show(ctx, |ui| self.panel.show(ui));
        self.close
            .check(ctx, self.panel.unsaved(), self.panel.pending());
    }
}

/// Display exactly the caller's installation. No workspace or additional
/// providers are discovered here.
pub fn run_games(title: &str, games: Games) -> Result<(), Box<dyn Error>> {
    let runtime = workers()?;
    let panel = GamesPanel::new(games, runtime.handle().clone(), game_path)?;
    eframe::run_native(
        title,
        options(),
        Box::new(move |cc| {
            crate::configure(&cc.egui_ctx);
            Ok(Box::new(GameWindow {
                panel,
                close: CloseGuard::default(),
            }))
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
