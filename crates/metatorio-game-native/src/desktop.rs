//! All document installations use the same native tab and window controller.
use crate::Editor;
use crate::{Prompt, Window};
use metatorio_workspace::DocumentHost;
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
struct CloseGuard {
    closing: bool,
    confirmed: bool,
}

impl CloseGuard {
    fn check(&mut self, ctx: &egui::Context, unsaved: bool, pending: bool) {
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
        Prompt::Open => dialog.set_title("打开游戏文档").pick_file(),
        Prompt::Companion(label) => dialog.set_title(format!("选择 {label}")).pick_file(),
        Prompt::Directory(label) => dialog.set_title(format!("选择 {label}")).pick_folder(),
        Prompt::Save(_) => dialog.set_title("游戏文档另存为").save_file(),
    }
}

impl eframe::App for Window {
    fn update(&mut self, ctx: &egui::Context, _: &mut eframe::Frame) {
        self.frame(ctx);
    }
}

pub fn run(
    title: &str,
    runtime: tokio::runtime::Runtime,
    host: std::sync::Arc<DocumentHost>,
    views: impl FnOnce(
        &egui::Context,
        tokio::runtime::Handle,
    ) -> Result<Vec<(&'static str, Box<dyn Editor>)>, String>
    + 'static,
) -> Result<(), Box<dyn Error>> {
    let handle = runtime.handle().clone();
    eframe::run_native(
        title,
        options(),
        Box::new(move |cc| {
            let ctx = &cc.egui_ctx;
            crate::configure(ctx);
            let editors = views(ctx, handle.clone())?;
            Ok(Box::new(Window::new(
                ctx, host, handle, game_path, editors,
            )?))
        }),
    )?;
    Ok(())
}

/// Standalone tools export copies. They have no editable workspace binding.
pub fn run_tool(
    title: &str,
    show: impl FnMut(&mut egui::Ui) -> (bool, bool) + 'static,
) -> Result<(), Box<dyn Error>> {
    struct Tool<F> {
        show: F,
        close: CloseGuard,
    }
    impl<F: FnMut(&mut egui::Ui) -> (bool, bool)> eframe::App for Tool<F> {
        fn update(&mut self, ctx: &egui::Context, _: &mut eframe::Frame) {
            let (unsaved, pending) = egui::CentralPanel::default()
                .show(ctx, &mut self.show)
                .inner;
            self.close.check(ctx, unsaved, pending);
        }
    }
    eframe::run_native(
        title,
        options(),
        Box::new(move |cc| {
            crate::configure(&cc.egui_ctx);
            Ok(Box::new(Tool {
                show,
                close: Default::default(),
            }))
        }),
    )?;
    Ok(())
}
