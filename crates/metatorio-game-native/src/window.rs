//! The window owns focus and interaction, never document contents.
use crate::{
    GamesPanel, History, Interaction, Picker, Prompt,
    controls::{Action, Bar},
};
use egui::{Context, Ui, ViewportCommand};
use metatorio_workspace::{
    DocumentHost, GameDocumentTicket, TabId, TabStamp, WorkspaceExit, WorkspaceTabs,
};
use std::{
    collections::BTreeMap,
    path::PathBuf,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
};
use tokio::runtime::Handle;
use tokio::sync::oneshot;

/// Mount one native view over a workspace editor. IDs and session tokens
/// are opaque to the window. Only the owner interprets an editing command.
pub trait Editor {
    fn host(&self) -> &Arc<DocumentHost>;
    fn pending(&self) -> bool;
    /// Consume background receipts even while hidden. Request focus only for a new document.
    fn poll(&mut self, ctx: &Context) -> Result<Option<TabId>, String>;
    fn launcher(&mut self, ui: &mut Ui);
    fn select(&mut self, _tab: &GameDocumentTicket) -> Result<(), String> {
        Ok(())
    }
    fn interaction(&self, tab: &GameDocumentTicket) -> Interaction;
    fn draw(&mut self, ctx: &Context, tab: &GameDocumentTicket);
    fn history(&mut self, ctx: &Context, tab: &GameDocumentTicket, action: History);
}

use crate::sheets::Sheets;
struct Views {
    mounted: BTreeMap<&'static str, Box<dyn Editor>>,
    sheets: Sheets,
}
impl Views {
    fn editor(&mut self, game: &str) -> &mut dyn Editor {
        match self.mounted.get_mut(game) {
            Some(e) => e.as_mut(),
            None => &mut self.sheets,
        }
    }
    fn iter_mut(&mut self) -> impl Iterator<Item = &mut (dyn Editor + 'static)> {
        let sheets =
            (!self.sheets.launcher.games.is_empty()).then_some(&mut self.sheets as &mut dyn Editor);
        self.mounted.values_mut().map(Box::as_mut).chain(sheets)
    }
}
pub struct Window {
    host: Arc<DocumentHost>,
    workers: Handle,
    pick: Picker,
    writing: Option<oneshot::Receiver<Result<(), String>>>,
    views: Views,
    selected: Option<TabId>,
    opening: Option<TabId>,
    tabs: WorkspaceTabs,
    bar: Bar,
    changed: Arc<AtomicBool>,
    _changes: metatorio_workspace::Subscription,
    error: Option<String>,
    closing: Option<Vec<TabStamp>>,
    exit: Option<WorkspaceExit>,
}

impl Window {
    pub fn new(
        ctx: &Context,
        host: Arc<DocumentHost>,
        workers: Handle,
        pick: impl Fn(Prompt) -> Option<PathBuf> + Send + Sync + 'static,
        views: impl IntoIterator<Item = (&'static str, Box<dyn Editor>)>,
    ) -> Result<Self, String> {
        let tabs = host.tabs()?;
        let mut mounted = BTreeMap::new();
        for (game, view) in views {
            if !host.mounted(game) || mounted.contains_key(game) {
                return Err(format!("{game} 的编辑器未挂载或已有原生视图"));
            }
            if !host.same_instance(view.host()) {
                return Err(format!("{game} 的原生视图与窗口使用了不同的工作区"));
            }
            mounted.insert(game, view);
        }
        if let Some(missing) = tabs
            .editors
            .iter()
            .find(|id| !mounted.contains_key(id.as_str()))
        {
            return Err(format!("{missing} 缺少原生视图"));
        }
        let pick: Picker = Arc::new(pick);
        let launcher = GamesPanel::on_host(host.clone(), workers.clone(), pick.clone())?;
        let views = Views {
            mounted,
            sheets: Sheets {
                launcher,
                open: Default::default(),
            },
        };
        let changed = Arc::new(AtomicBool::new(true));
        let (flag, repaint) = (changed.clone(), ctx.clone());
        let changes = host.changes.listen(move |_| {
            flag.store(true, Ordering::Release);
            repaint.request_repaint();
        });
        let opening = tabs.tabs.first().map(TabId::from);
        Ok(Self {
            host,
            workers,
            pick,
            writing: None,
            views,
            selected: None,
            opening,
            tabs,
            bar: Bar::default(),
            changed,
            _changes: changes,
            error: None,
            closing: None,
            exit: None,
        })
    }

    fn select(&mut self, next: Option<TabId>) {
        if let Some(id) = &next {
            let Some(ticket) = self.tabs.get(id) else {
                return;
            };
            if let Err(err) = self.views.editor(&ticket.game).select(ticket) {
                self.error = Some(err);
                return;
            }
        }
        self.selected = next;
        self.bar = Bar::default();
    }

    fn poll(&mut self, ctx: &Context) {
        if let Some(job) = &mut self.writing {
            match job.try_recv() {
                Err(oneshot::error::TryRecvError::Empty) => {}
                result => {
                    self.writing = None;
                    self.error = result
                        .unwrap_or_else(|_| Err("文档写入任务异常结束".into()))
                        .err();
                    self.changed.store(true, Ordering::Release);
                }
            }
        }
        for editor in self.views.iter_mut() {
            match editor.poll(ctx) {
                Ok(Some(key)) if self.selected.is_none() => {
                    self.opening = Some(key);
                    self.changed.store(true, Ordering::Release);
                }
                Err(e) => self.error = Some(e),
                _ => {}
            }
        }
        if self.changed.swap(false, Ordering::AcqRel) {
            match self.host.tabs() {
                Ok(tabs) => {
                    self.views.sheets.sync(&tabs);
                    if self
                        .selected
                        .as_ref()
                        .is_some_and(|id| tabs.get(id).is_none())
                    {
                        self.select(None);
                    }
                    self.tabs = tabs;
                    if let Some(next) = self.opening.take() {
                        self.select(Some(next));
                    }
                }
                Err(_) => {
                    self.changed.store(true, Ordering::Release);
                    ctx.request_repaint_after(std::time::Duration::from_millis(16));
                }
            }
        }
    }

    pub fn pending(&self) -> bool {
        self.writing.is_some()
            || self.views.mounted.values().any(|e| e.pending())
            || self.views.sheets.pending()
    }

    fn draft(&self, tab: &GameDocumentTicket) -> bool {
        self.views
            .mounted
            .get(tab.game.as_str())
            .map_or(&self.views.sheets as &dyn Editor, Box::as_ref)
            .interaction(tab)
            .draft
    }

    pub fn unsaved(&self) -> bool {
        self.tabs
            .tabs
            .iter()
            .any(|tab| tab.modified || self.draft(tab))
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
                        .selectable_label(self.selected.is_none(), "＋ 打开")
                        .clicked()
                    {
                        selected = Some(None);
                    }
                    for tab in &self.tabs.tabs {
                        let active = self.selected.as_ref().is_some_and(|id| id.matches(tab));
                        let mark = if tab.modified || self.draft(tab) {
                            " *"
                        } else {
                            ""
                        };
                        let label = format!("{} · {}{}", tab.game, tab.title, mark);
                        if ui
                            .push_id((&tab.game, &tab.id), |ui| {
                                ui.selectable_label(active, label).clicked()
                            })
                            .inner
                        {
                            selected = Some(Some(TabId::from(tab)));
                        }
                    }
                });
            });
            if let Some(message) = &self.error
                && ui
                    .horizontal(|ui| {
                        ui.colored_label(ui.visuals().warn_fg_color, message);
                        ui.button("知道了").clicked()
                    })
                    .inner
            {
                self.error = None;
            }
        });
        if let Some(tab) = self.selected.as_ref().and_then(|id| self.tabs.get(id)) {
            let editor = self.views.editor(&tab.game);
            let mut before = editor.interaction(tab);
            before.blocked |= self.writing.is_some();
            let draft = before.draft;
            let action = self.bar.show(ctx, tab, before);
            editor.draw(ctx, tab);
            // Text input and a command can arrive on the same frame.
            if let Some(action) = action {
                let after = editor.interaction(tab);
                if !after.blocked && (!after.draft || draft && matches!(action, Action::Discard)) {
                    match action {
                        Action::History(history) => editor.history(ctx, tab, history),
                        Action::Save { choose, close } => {
                            self.writing = Some(submit(
                                &self.workers,
                                ctx,
                                save(
                                    self.host.clone(),
                                    tab.stamp(),
                                    self.pick.clone(),
                                    choose,
                                    close,
                                ),
                            ))
                        }
                        Action::Discard => {
                            let (host, stamp) = (self.host.clone(), tab.stamp());
                            self.writing = Some(submit(&self.workers, ctx, async move {
                                tokio::task::spawn_blocking(move || host.close_tab(&stamp))
                                    .await
                                    .map_err(|e| e.to_string())?
                            }));
                        }
                    }
                }
            }
        } else {
            egui::CentralPanel::default().show(ctx, |ui| {
                for (i, editor) in self.views.iter_mut().enumerate() {
                    if i != 0 {
                        ui.separator();
                    }
                    ui.push_id(i, |ui| editor.launcher(ui));
                }
            });
        }
        if let Some(page) = selected {
            self.opening = None;
            self.select(page);
            ctx.request_repaint();
        }
        self.check_exit(ctx);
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
                    let draft = self.draft(tab);
                    if tab.modified || draft {
                        let mark = if draft && !tab.modified {
                            "（未应用的草稿）"
                        } else {
                            ""
                        };
                        ui.label(format!("{} · {}{}", tab.game, tab.title, mark));
                    }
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
            match self.host.prepare_exit(&stamps) {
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

fn submit(
    workers: &Handle,
    ctx: &Context,
    work: impl Future<Output = Result<(), String>> + Send + 'static,
) -> oneshot::Receiver<Result<(), String>> {
    let ctx = ctx.clone();
    let (sender, receiver) = oneshot::channel();
    workers.spawn(async move {
        let _ = sender.send(work.await);
        ctx.request_repaint();
    });
    receiver
}

async fn save(
    host: Arc<DocumentHost>,
    expected: TabStamp,
    pick: Picker,
    choose: bool,
    close: bool,
) -> Result<(), String> {
    let path = if choose {
        let tab = TabId {
            game: expected.game.clone(),
            id: expected.id.clone(),
        };
        let Some(file) = tokio::task::spawn_blocking(move || pick(Prompt::Save(tab)))
            .await
            .map_err(|e| e.to_string())?
        else {
            return Ok(());
        };
        Some(file)
    } else {
        None
    };
    host.persist_tab(expected, path, close).await.map(drop)
}

#[cfg(test)]
#[path = "tests.rs"]
mod tests;
