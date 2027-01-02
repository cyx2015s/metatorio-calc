//! One command surface per document, regardless of the owning editor.
use egui::{Button, Context, Key};
use metatorio_workspace::{GameDocumentTicket, TabStamp};

#[derive(Clone, Copy)]
pub enum History {
    Undo,
    Redo,
}

#[derive(Clone, Copy)]
pub(super) enum Action {
    History(History),
    Save { choose: bool, close: bool },
    Discard,
}

/// Per-frame interaction state. File and history authority remain in the ticket.
#[derive(Default)]
pub struct Interaction {
    pub writable: bool,
    pub draft: bool,
    /// Editing a modal panel or waiting for an acknowledgement.
    pub blocked: bool,
}

#[derive(Default)]
pub(crate) struct Bar {
    closing: Option<TabStamp>,
}

impl Bar {
    pub fn show(
        &mut self,
        ctx: &Context,
        ticket: &GameDocumentTicket,
        state: Interaction,
    ) -> Option<Action> {
        let mut action = None;
        let ready = !state.blocked && !state.draft && self.closing.is_none();
        egui::TopBottomPanel::top("document-actions").show(ctx, |ui| {
            let keys = ready
                && !ctx.wants_keyboard_input()
                && ui.memory(|m| m.top_modal_layer().is_none());
            let shortcut = |key, shift| {
                keys && ctx.input(|i| {
                    i.modifiers.command && i.modifiers.shift == shift && i.key_pressed(key)
                })
            };
            ui.horizontal_wrapped(|ui| {
                let mut button = |label, enabled, key, request| {
                    if (ui
                        .add_enabled(ready && enabled, Button::new(label))
                        .clicked()
                        || key)
                        && ready
                        && enabled
                    {
                        action = Some(request);
                    }
                };
                button(
                    "撤销",
                    ticket.undo.is_some(),
                    shortcut(Key::Z, false),
                    Action::History(History::Undo),
                );
                button(
                    "重做",
                    ticket.redo.is_some(),
                    shortcut(Key::Z, true) || shortcut(Key::Y, false),
                    Action::History(History::Redo),
                );
                let writable = ticket
                    .file
                    .as_ref()
                    .filter(|f| !f.protected && state.writable);
                if let Some(file) = writable {
                    button(
                        if file.error.is_some() {
                            "重试保存"
                        } else {
                            "保存"
                        },
                        true,
                        shortcut(Key::S, false),
                        Action::Save {
                            choose: false,
                            close: false,
                        },
                    );
                }
                if state.writable {
                    button(
                        "另存为…",
                        true,
                        shortcut(Key::S, true) || (writable.is_none() && shortcut(Key::S, false)),
                        Action::Save {
                            choose: true,
                            close: false,
                        },
                    );
                }
                if ui
                    .add_enabled(!state.blocked, Button::new("关闭文档"))
                    .clicked()
                {
                    if ticket.modified || state.draft {
                        self.closing = Some(ticket.into());
                    } else {
                        action = Some(Action::Discard);
                    }
                }
                if let Some(file) = &ticket.file {
                    ui.label(&file.name);
                    if let Some(selection) = &file.selection {
                        ui.menu_button("文件读取范围", |ui| selection_view(ui, selection));
                    }
                    if state.writable {
                        if file.protected {
                            ui.weak("原件受保护，请另存为新文件");
                        } else if file.error.is_none() {
                            ui.weak("自动保存已开启");
                        }
                    }
                }
                if !state.writable {
                    ui.weak("只读");
                }
                if ticket.modified {
                    ui.colored_label(ui.visuals().warn_fg_color, "未保存");
                }
                if state.draft {
                    ui.weak("有未应用的草稿");
                }
            });
            if let Some(error) = ticket.file.as_ref().and_then(|file| file.error.as_deref()) {
                ui.colored_label(ui.visuals().error_fg_color, error);
            }
        });
        if let Some(stamp) = &self.closing {
            let stale = *stamp != TabStamp::from(ticket);
            let modal = egui::Modal::new(egui::Id::new("discard")).show(ctx, |ui| {
                ui.heading("关闭文档");
                if stale {
                    ui.label("文档或保存状态已改变，请重新确认关闭。");
                } else {
                    if state.writable
                        && !state.draft
                        && ui
                            .add_enabled(!state.blocked, Button::new("保存并关闭"))
                            .clicked()
                    {
                        action = Some(Action::Save {
                            choose: ticket.file.as_ref().is_none_or(|file| file.protected),
                            close: true,
                        });
                    }
                    ui.label("放弃修改会丢弃未保存的编辑和草稿，保留已保存的文件。");
                    if ui
                        .add_enabled(!state.blocked, Button::new("放弃修改并关闭"))
                        .clicked()
                    {
                        action = Some(Action::Discard);
                    }
                }
                ui.button("继续编辑").clicked()
            });
            if modal.should_close() || modal.inner || action.is_some() {
                self.closing = None;
            }
        }
        action
    }
}

pub(super) fn selection_view(ui: &mut egui::Ui, selection: &str) {
    ui.code(selection);
    if ui.button("复制读取范围").clicked() {
        ui.ctx().copy_text(selection.to_owned());
    }
}
