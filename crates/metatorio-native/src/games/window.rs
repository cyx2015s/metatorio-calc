//! One viewport and one document host. Inactive tabs only drain their own
//! receipts. A late answer never selects another tab or overwrites its draft.
use super::{Arc, Games, GamesPanel, Handle, PathBuf, Prompt};
use egui::{Context, ViewportCommand};
use metatorio_workspace::{GameDocumentTicket, TabStamp, WorkspaceExit, WorkspaceTabs};
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
#[cfg(feature = "workspace")]
use {
    crate::session::{Dialog, Session},
    metatorio_runtime::{AppMessage, ApplicationAction, CloseDecision, ProjectId},
};

#[derive(PartialEq)]
enum Page {
    Start,
    Document(String),
    #[cfg(feature = "workspace")]
    Project(ProjectId),
}

pub struct Window {
    launcher: GamesPanel,
    documents: HashMap<String, GamesPanel>,
    #[cfg(feature = "workspace")]
    projects: Option<Session>,
    #[cfg(feature = "workspace")]
    closing_project: Option<TabStamp>,
    page: Page,
    tabs: WorkspaceTabs,
    changed: Arc<AtomicBool>,
    error: Option<String>,
    closing: Option<Vec<TabStamp>>,
    exit: Option<WorkspaceExit>,
}

impl Window {
    pub fn new(
        ctx: &Context,
        games: Games,
        workers: Handle,
        pick: impl Fn(Prompt) -> Option<PathBuf> + Send + Sync + 'static,
    ) -> Result<Self, String> {
        Self::attach(ctx, GamesPanel::new(games, workers, pick)?)
    }

    #[cfg(feature = "workspace")]
    pub fn with_projects(
        ctx: &Context,
        session: Session,
        pick: impl Fn(Prompt) -> Option<PathBuf> + Send + Sync + 'static,
    ) -> Result<Self, String> {
        let host = session.host().state().documents().clone();
        let launcher = GamesPanel::on_host(host, session.workers(), Arc::new(pick))?;
        let mut window = Self::attach(ctx, launcher)?;
        window.projects = Some(session);
        if let Some(tab) = window.tabs.tabs.first() {
            window.select(window.page_for(tab));
        }
        Ok(window)
    }

    #[cfg(feature = "workspace")]
    pub fn solve_initial_project(&mut self) {
        if let Some(session) = &mut self.projects
            && let Some(scope) = session.first_scope()
        {
            session.send(scope.solve());
        }
    }

    fn attach(ctx: &Context, launcher: GamesPanel) -> Result<Self, String> {
        let changed = Arc::new(AtomicBool::new(false));
        let (flag, ctx) = (changed.clone(), ctx.clone());
        launcher.host.on_change(move |_| {
            flag.store(true, Ordering::Release);
            ctx.request_repaint();
        });
        let tabs = launcher.host.tabs()?;
        Ok(Self {
            launcher,
            documents: HashMap::new(),
            tabs,
            changed,
            page: Page::Start,
            #[cfg(feature = "workspace")]
            projects: None,
            #[cfg(feature = "workspace")]
            closing_project: None,
            error: None,
            closing: None,
            exit: None,
        })
    }

    fn page_for(&self, tab: &GameDocumentTicket) -> Page {
        #[cfg(feature = "workspace")]
        if self.projects.is_some() && tab.game == metatorio_runtime::factorio::ID {
            return Page::Project(ProjectId(tab.id.parse().expect("mounted project ID")));
        }
        Page::Document(tab.id.clone())
    }

    fn select(&mut self, page: Page) {
        #[cfg(feature = "workspace")]
        if let Page::Project(id) = page
            && !self.projects.as_mut().unwrap().select_project(id)
        {
            self.error = Some("请先处理当前项目的编辑，再切换项目。".into());
            return;
        }
        #[cfg(feature = "workspace")]
        if page != self.page {
            self.closing_project = None;
        }
        self.page = page;
    }

    fn poll(&mut self, ctx: &Context) {
        self.documents.retain(|_, view| {
            view.poll(ctx);
            view.ticket.is_some()
        });
        self.launcher.poll(ctx);
        if let Some(ticket) = &self.launcher.ticket {
            let id = ticket.id.clone();
            if self.page == Page::Start {
                self.page = Page::Document(id.clone());
            }
            // Keep the selection form on the launcher; only the new tab gets
            // the ticket, initial solve and any outstanding command.
            let form = &mut self.launcher;
            let mut next = GamesPanel::empty(
                form.host.clone(),
                form.workers.clone(),
                form.pick.clone(),
                form.games.clone(),
            );
            next.game = form.game;
            next.directory = form.directory;
            next.selection = std::mem::take(&mut form.selection);
            self.documents.insert(id, std::mem::replace(form, next));
        }
        #[cfg(feature = "workspace")]
        if let Some(projects) = &mut self.projects {
            if let Err(error) = projects.poll(ctx) {
                self.error = Some(error);
            }
            if let Some(id) = projects.opened.take()
                && self.page == Page::Start
            {
                self.select(Page::Project(id));
            }
        }
        if self.changed.swap(false, Ordering::AcqRel) {
            match self.launcher.host.tabs() {
                Ok(tabs) => {
                    if !tabs.tabs.iter().any(|t| self.page_for(t) == self.page) {
                        self.page = Page::Start;
                    }
                    self.tabs = tabs;
                }
                Err(_) => {
                    // A write currently owns a document. Keep the displayed
                    // stamps until we can read a complete set again.
                    self.changed.store(true, Ordering::Release);
                    ctx.request_repaint_after(std::time::Duration::from_millis(16));
                }
            }
        }
    }

    pub fn pending(&self) -> bool {
        #[cfg(feature = "workspace")]
        if self.projects.as_ref().is_some_and(|s| s.pending() > 0) {
            return true;
        }
        self.launcher.pending() || self.documents.values().any(GamesPanel::pending)
    }

    fn page_draft(&self, page: &Page) -> bool {
        match page {
            Page::Document(id) => self.documents.get(id).is_some_and(GamesPanel::draft),
            #[cfg(feature = "workspace")]
            Page::Project(id) => self
                .projects
                .as_ref()
                .is_some_and(|s| s.editor.tab == Some(*id) && s.has_draft()),
            Page::Start => false,
        }
    }

    pub fn unsaved(&self) -> bool {
        #[cfg(feature = "workspace")]
        if self.projects.as_ref().is_some_and(Session::has_draft) {
            return true;
        }
        self.tabs.tabs.iter().any(|t| t.modified) || self.documents.values().any(GamesPanel::draft)
    }

    pub fn frame(&mut self, ctx: &Context) {
        if self.exit.is_some() {
            return;
        }
        self.poll(ctx);
        let mut selected = None;
        egui::TopBottomPanel::top("workspace-tabs").show(ctx, |ui| {
            egui::ScrollArea::horizontal().show(ui, |ui| {
                ui.horizontal(|ui| {
                    if ui
                        .selectable_label(self.page == Page::Start, "＋ 打开")
                        .clicked()
                    {
                        selected = Some(Page::Start);
                    }
                    for tab in &self.tabs.tabs {
                        let page = self.page_for(tab);
                        let draft = self.page_draft(&page);
                        let mark = if tab.modified || draft { " *" } else { "" };
                        let label = format!("{} · {}{}", tab.game, tab.title, mark);
                        if ui
                            .push_id((&tab.game, &tab.id), |ui| {
                                ui.selectable_label(page == self.page, label).clicked()
                            })
                            .inner
                        {
                            selected = Some(page);
                        }
                    }
                });
            });
            if let Some(message) = &self.error {
                if ui
                    .horizontal(|ui| {
                        ui.colored_label(ui.visuals().warn_fg_color, message);
                        ui.button("知道了").clicked()
                    })
                    .inner
                {
                    self.error = None;
                }
            }
        });
        match &self.page {
            Page::Start => {
                #[cfg(feature = "workspace")]
                if let Some(s) = &mut self.projects {
                    s.editor.status(ctx);
                }
                egui::CentralPanel::default().show(ctx, |ui| {
                    #[cfg(feature = "workspace")]
                    if let Some(s) = &mut self.projects {
                        ui.heading("Factorio 工程");
                        ui.add_enabled_ui(!s.editor.blocked() && s.pending() == 0, |ui| {
                            ui.horizontal_wrapped(|ui| {
                                if ui.button("载入原型数据…").clicked() {
                                    Self::dialog(&self.launcher, s, Dialog::LoadDump);
                                }
                                if ui.button("新建工程").clicked() {
                                    s.send(AppMessage::Application(
                                        ApplicationAction::NewProject {
                                            name: "新工程".into(),
                                        },
                                    ));
                                }
                                if ui.button("打开工程…").clicked() {
                                    Self::dialog(&self.launcher, s, Dialog::OpenProject);
                                }
                                if ui.button("导入工程副本…").clicked() {
                                    Self::dialog(&self.launcher, s, Dialog::OpenCopy);
                                }
                            });
                        });
                        if s.pending() != 0 {
                            ui.spinner();
                        }
                        ui.weak("打开可写工程后自动保存。导入副本不会写回原文件。");
                        ui.separator();
                    }
                    if !self.launcher.games.is_empty() {
                        self.launcher.draw(ui);
                    }
                });
            }
            Page::Document(id) => {
                egui::CentralPanel::default().show(ctx, |ui| {
                    if let Some(panel) = self.documents.get_mut(id) {
                        ui.push_id(id, |ui| panel.draw(ui));
                    } else {
                        ui.spinner();
                    }
                });
            }
            #[cfg(feature = "workspace")]
            Page::Project(project) => self.project(ctx, *project),
        }
        // Render the previously focused form before changing pages so a
        // final text input in the same frame is retained in that tab.
        if let Some(page) = selected {
            self.select(page);
            ctx.request_repaint();
        }
        self.check_exit(ctx);
    }

    #[cfg(feature = "workspace")]
    fn dialog(launcher: &GamesPanel, session: &mut Session, dialog: Dialog) {
        if let Some(path) = (launcher.pick)(Prompt::Project(dialog.clone())) {
            session.complete_dialog(dialog, path);
        }
    }

    #[cfg(feature = "workspace")]
    fn project(&mut self, ctx: &Context, project: ProjectId) {
        let ticket = self
            .tabs
            .tabs
            .iter()
            .find(|t| self.page_for(t) == self.page);
        let s = self.projects.as_mut().unwrap();
        let mut save = false;
        let mut save_as = false;
        let mut close = false;
        if let Some(ticket) = ticket {
            egui::TopBottomPanel::top("project-file").show(ctx, |ui| {
                ui.horizontal_wrapped(|ui| {
                    let ready = !s.show_processes && !s.editor.blocked() && s.pending() == 0;
                    if let Some(file) = &ticket.file {
                        ui.label(&file.name);
                        if file.protected {
                            ui.weak("原件受保护，请另存为新文件");
                        } else {
                            save = ui.add_enabled(ready, egui::Button::new("保存")).clicked();
                        }
                        if let Some(message) = &file.error {
                            ui.colored_label(ui.visuals().warn_fg_color, message);
                        }
                    }
                    save_as = ui
                        .add_enabled(
                            ready,
                            egui::Button::new(format!("另存项目 #{}…", project.0)),
                        )
                        .clicked();
                    if ui
                        .add_enabled(ready, egui::Button::new("关闭项目"))
                        .clicked()
                    {
                        close = !ticket.modified;
                        if !close {
                            self.closing_project = Some(ticket.into());
                        }
                    }
                });
            });
            if let Some(stamp) = &self.closing_project {
                if TabStamp::from(ticket) != *stamp {
                    self.error = Some("项目或保存状态已改变，请重新确认关闭。".into());
                    self.closing_project = None;
                } else {
                    let response =
                        egui::Modal::new(egui::Id::new("close-project")).show(ctx, |ui| {
                            ui.heading("关闭项目");
                            ui.label("未保存的更改将丢失。");
                            close = ui.button("放弃修改并关闭").clicked();
                            ui.button("继续编辑").clicked()
                        });
                    if close || response.inner || response.should_close() {
                        self.closing_project = None;
                    }
                }
            }
        }
        // A click can blur the current input. Only commit the file action
        // after the editor has seen the final keystroke of the same frame.
        if let Some(dialog) = s.draw(ctx) {
            Self::dialog(&self.launcher, s, dialog);
        } else if !s.editor.blocked() && s.pending() == 0 {
            if close {
                s.send(AppMessage::Application(ApplicationAction::CloseProject {
                    project,
                    decision: CloseDecision::Discard,
                }));
            } else if save {
                s.send(AppMessage::Application(ApplicationAction::SaveProject {
                    project,
                }));
            } else if save_as && let Some(dialog) = s.save_as(project) {
                Self::dialog(&self.launcher, s, dialog);
            }
        }
    }

    fn check_exit(&mut self, ctx: &Context) {
        let requested = ctx.input(|i| i.viewport().close_requested());
        if !requested && self.closing.is_none() {
            return;
        }
        let pending = self.pending();
        let unsaved = self.unsaved();
        let mut exit = self.closing.is_none() && !pending && !unsaved;
        if !exit {
            self.closing.get_or_insert_with(|| self.tabs.stamps());
            let modal = egui::Modal::new(egui::Id::new("exit")).show(ctx, |ui| {
                ui.heading("退出原生编辑器");
                for tab in &self.tabs.tabs {
                    let page = self.page_for(tab);
                    let draft = self.page_draft(&page);
                    if tab.modified || draft {
                        let mark = if draft && !tab.modified {
                            "（未应用的草稿）"
                        } else {
                            ""
                        };
                        ui.label(format!("{} · {}{}", tab.game, tab.title, mark));
                    }
                }
                #[cfg(feature = "workspace")]
                if self.projects.as_ref().is_some_and(Session::has_draft)
                    && !self
                        .tabs
                        .tabs
                        .iter()
                        .any(|t| matches!(self.page_for(t), Page::Project(id) if self.projects.as_ref().is_some_and(|s| s.editor.tab == Some(id))))
                {
                    ui.label("独立试算台（未应用的草稿）");
                }
                if pending {
                    ui.label("正在处理后台任务，请等待回执。");
                } else {
                    exit = ui
                        .button(if unsaved {
                            "退出并放弃未保存的更改"
                        } else {
                            "退出"
                        })
                        .clicked();
                }
                ui.button("返回编辑").clicked()
            });
            if modal.should_close() || modal.inner {
                self.closing = None;
            }
        }
        if exit {
            let stamps = self.closing.take().unwrap_or_else(|| self.tabs.stamps());
            match self.launcher.host.prepare_exit(&stamps) {
                Ok(guard) => {
                    self.exit = Some(guard);
                    if !requested {
                        ctx.send_viewport_cmd(ViewportCommand::Close);
                    }
                    return;
                }
                Err(e) => {
                    self.error = Some(e);
                    self.changed.store(true, Ordering::Release);
                    ctx.request_repaint();
                }
            }
        }
        if requested {
            ctx.send_viewport_cmd(ViewportCommand::CancelClose);
        }
    }
}
