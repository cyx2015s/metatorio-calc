//! Native Factorio commands and dialogs. Tab state comes from the
//! workspace ticket, including undo availability and save conflicts.
use crate::session::{Dialog, Session};
use egui::{Context, Ui};
use metatorio_game_native::{Action, Editor, Interaction};
use metatorio_runtime::{
    AppMessage, ApplicationAction, CloseDecision, HistoryAction, ProjectId, factorio,
};
use metatorio_workspace::{DocumentHost, GameDocumentTicket, TabId};
use std::{path::PathBuf, sync::Arc};

type Picker = Box<dyn Fn(&Dialog) -> Option<PathBuf>>;

pub struct Projects {
    session: Session,
    pick: Picker,
}
impl Projects {
    pub fn new(session: Session, pick: impl Fn(&Dialog) -> Option<PathBuf> + 'static) -> Self {
        Self {
            session,
            pick: Box::new(pick),
        }
    }
    pub fn mount(self) -> (&'static str, Box<dyn Editor>) {
        (factorio::ID, Box::new(self))
    }
    fn dialog(&mut self, dialog: Dialog) {
        if let Some(path) = (self.pick)(&dialog) {
            self.session.complete_dialog(dialog, path);
        }
    }
}

fn project(tab: &GameDocumentTicket) -> Option<ProjectId> {
    tab.id.parse().ok().map(ProjectId)
}

impl Editor for Projects {
    fn host(&self) -> &Arc<DocumentHost> {
        self.session.documents()
    }
    fn pending(&self) -> bool {
        self.session.pending() != 0
    }

    fn poll(&mut self, ctx: &Context) -> Result<Option<TabId>, String> {
        self.session.poll(ctx)?;
        Ok(self.session.opened.take().map(|project| TabId {
            game: factorio::ID.into(),
            id: project.0.to_string(),
        }))
    }

    fn launcher(&mut self, ui: &mut Ui) {
        ui.heading("Factorio 工程");
        ui.add_enabled_ui(!self.session.editor.blocked() && !self.pending(), |ui| {
            ui.horizontal_wrapped(|ui| {
                if ui.button("载入原型数据…").clicked() {
                    self.dialog(Dialog::LoadDump);
                }
                if ui.button("新建工程").clicked() {
                    self.session
                        .send(AppMessage::Application(ApplicationAction::NewProject {
                            name: "新工程".into(),
                        }));
                }
                if ui.button("打开工程…").clicked() {
                    self.dialog(Dialog::OpenProject);
                }
                if ui.button("导入工程副本…").clicked() {
                    self.dialog(Dialog::OpenCopy);
                }
            });
        });
        if self.pending() {
            ui.spinner();
        }
        ui.weak("打开可写工程后自动保存。导入副本不会写回原文件。");
        self.session.editor.notices(ui);
    }

    fn select(&mut self, tab: &GameDocumentTicket) -> Result<(), String> {
        let id = project(tab).ok_or("无效的 Factorio 工程编号")?;
        if !self.session.select_project(id) {
            return Err("请先处理当前项目的编辑，再切换项目。".into());
        }
        Ok(())
    }

    fn interaction(&self, tab: &GameDocumentTicket) -> Interaction {
        let current = self.session.editor.tab == project(tab);
        Interaction {
            writable: true,
            draft: current && self.session.has_draft(),
            blocked: !current
                || self.session.show_processes
                || self.session.editor.blocked()
                || self.pending(),
        }
    }

    fn draw(&mut self, ctx: &Context, _tab: &GameDocumentTicket) {
        if let Some(dialog) = self.session.draw(ctx) {
            self.dialog(dialog);
        }
    }

    fn act(&mut self, _: &Context, tab: &GameDocumentTicket, action: Action) {
        let Some(project) = project(tab) else { return };
        let message = match action {
            Action::Undo | Action::Redo => AppMessage::History {
                project: Some(project),
                action: if matches!(action, Action::Undo) {
                    HistoryAction::Undo
                } else {
                    HistoryAction::Redo
                },
            },
            Action::Close => AppMessage::Application(ApplicationAction::CloseProject {
                project,
                decision: CloseDecision::Discard,
            }),
            Action::Save => AppMessage::Application(ApplicationAction::SaveProject { project }),
            Action::SaveAs => {
                if let Some(dialog) = self.session.save_as(project) {
                    self.dialog(dialog);
                }
                return;
            }
        };
        self.session.send(message);
    }
}
