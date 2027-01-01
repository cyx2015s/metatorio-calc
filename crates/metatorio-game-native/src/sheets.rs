//! Default presentation for games with a document reader. The workspace
//! holds immutable revisions. Only form inputs and query results live here.
use crate::{Action, Command, Editor, GamesPanel, Interaction, Reply};
use egui::{Context, Ui};
use metatorio_workspace::{DocumentHost, GameDocumentEdit, GameDocumentTicket, TabId};
use std::{collections::HashMap, sync::Arc};

pub(super) struct Sheets {
    pub launcher: GamesPanel,
    // Ordinary documents receive publication IDs unique across the workspace.
    pub open: HashMap<String, GamesPanel>,
}

impl Sheets {
    /// Tabs can also close via another client of the same host. Never keep
    /// their forms, catalog textures or follow-up queries alive in this view.
    pub fn sync(&mut self, tabs: &metatorio_workspace::WorkspaceTabs) {
        self.open.retain(|_, panel| {
            let alive = panel.ticket.as_ref().is_some_and(|ticket| {
                tabs.tabs
                    .iter()
                    .any(|t| t.game == ticket.game && t.id == ticket.id)
            });
            if !alive && let Some(id) = panel.task.as_ref().and_then(|task| task.run.as_deref()) {
                let _ = panel.host.tasks().cancel(id);
            }
            alive
        });
    }
    fn panel(&self) -> GamesPanel {
        let form = &self.launcher;
        GamesPanel::empty(
            form.host.clone(),
            form.workers.clone(),
            form.pick.clone(),
            form.games.clone(),
        )
    }
}

impl Editor for Sheets {
    fn host(&self) -> &Arc<DocumentHost> {
        &self.launcher.host
    }
    fn pending(&self) -> bool {
        self.launcher.pending() || self.open.values().any(GamesPanel::pending)
    }
    fn poll(&mut self, ctx: &Context) -> Result<Option<TabId>, String> {
        self.open.retain(|_, view| {
            view.poll(ctx);
            view.ticket.is_some()
        });
        self.launcher.poll(ctx);
        let Some(ticket) = &self.launcher.ticket else {
            return Ok(None);
        };
        let key = TabId::from(ticket);
        // Move the pending live solve with its page. The picker keeps only the input selection.
        let mut next = self.panel();
        let form = &mut self.launcher;
        next.game = form.game;
        next.directory = form.directory;
        next.selection = std::mem::take(&mut form.selection);
        self.open
            .insert(key.id.clone(), std::mem::replace(form, next));
        Ok(Some(key))
    }
    fn launcher(&mut self, ui: &mut Ui) {
        self.launcher.draw(ui);
    }
    fn interaction(&self, tab: &GameDocumentTicket) -> Interaction {
        let Some(panel) = self.open.get(&tab.id) else {
            return Interaction {
                blocked: true,
                ..Default::default()
            };
        };
        Interaction {
            writable: panel.games[panel.game]
                .document
                .as_ref()
                .is_some_and(|doc| doc.writable),
            draft: panel.draft(),
            blocked: panel.pending()
                || panel
                    .ticket
                    .as_ref()
                    .is_none_or(|t| t.session != tab.session),
        }
    }
    fn draw(&mut self, ctx: &Context, tab: &GameDocumentTicket) {
        // The window can attach to a host with existing documents.
        if !self.open.contains_key(&tab.id) {
            let mut panel = self.panel();
            let Some(index) = panel.games.iter().position(|g| g.id == tab.game) else {
                return;
            };
            panel.game = index;
            self.open.insert(tab.id.clone(), panel);
        }
        let panel = self.open.get_mut(&tab.id).unwrap();
        egui::CentralPanel::default().show(ctx, |ui| {
            ui.push_id((&tab.game, &tab.id), |ui| {
                if !panel.pending()
                    && panel
                        .ticket
                        .as_ref()
                        .is_none_or(|t| t.session != tab.session)
                {
                    if panel.draft() {
                        ui.label("文档已在其他视图中修改。重新读取将放弃本页草稿。");
                        if !ui.button("放弃草稿并重读").clicked() {
                            return;
                        }
                    }
                    if let Some(next) = panel.receive(Reply::Opened(tab.clone(), None)) {
                        panel.start(ctx, next);
                    }
                }
                panel.draw(ui)
            });
        });
    }
    fn act(&mut self, ctx: &Context, tab: &GameDocumentTicket, action: Action) {
        let command = match action {
            Action::Undo => Command::Edit(GameDocumentEdit::Undo {}),
            Action::Redo => Command::Edit(GameDocumentEdit::Redo {}),
            Action::Save => Command::Save,
            Action::SaveAs => Command::SaveAs,
            Action::Close => Command::Close,
        };
        if let Some(panel) = self.open.get_mut(&tab.id) {
            panel.start(ctx, command);
        }
    }
}
