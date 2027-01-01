//! In-process shell adapter. Reuse the same application state, workers,
//! command execution, history and file queue as the WebView and MCP hosts.
use crate::{
    editor::{Editor, Intent, preview::Preview},
    project::{Scope, View},
    solution::ResultView,
};
use egui::Context;
use metatorio_activity_native::ProcessPanel;
use metatorio_factorio_host::{
    FactorioHost,
    app::{self, FactorioEditor},
};
use metatorio_runtime::{
    AppMessage, ApplicationAction, Diagnostic, EditGuard, HistoryFocus, MachineReview, MechanicId,
    ProjectId, Runtime, ScopedSolution, solve::WorkspaceId, state::read::ReadSnapshot,
};
use std::{
    path::PathBuf,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    time::Duration,
};

#[derive(Clone, Copy, PartialEq, Eq)]
enum Submission {
    Command,
    Row,
    Panel,
}

enum Event {
    Result(ResultView),
    Preview(Preview),
    Errors(Vec<Diagnostic>),
    Finished {
        workspace: WorkspaceId,
        source: Submission,
        created: Option<MechanicId>,
        opened: Option<ProjectId>,
        status: Result<(u64, bool, Option<HistoryFocus>), Diagnostic>,
    },
    Loaded(Result<String, String>),
    Opened {
        workspace: WorkspaceId,
        result: Result<app::ProjectFileOpen, String>,
    },
    Reviewed {
        serial: u64,
        review: Result<MachineReview, String>,
    },
}

struct NativeHost {
    state: FactorioEditor,
    temp: tempfile::TempDir,
    tx: mpsc::Sender<Event>,
    labels_changed: AtomicBool,
    ctx: Context,
}

impl NativeHost {
    fn notify(&self, event: Event) {
        if self.tx.send(event).is_ok() {
            self.ctx.request_repaint();
        }
    }
}

impl FactorioHost for NativeHost {
    fn state(&self) -> &FactorioEditor {
        &self.state
    }

    fn app_data_dir(&self) -> PathBuf {
        self.temp.path().to_owned()
    }

    fn publish_solution(&self, workspace: WorkspaceId, solution: &ScopedSolution) {
        self.notify(Event::Result(ResultView::new(workspace, solution)));
    }

    fn emit(&self, event: &str, payload: serde_json::Value) {
        match event {
            "command-error" => {
                let errors = serde_json::from_value(payload).unwrap_or_else(|e| {
                    vec![Diagnostic::new(
                        "command-error",
                        format!("无法读取命令诊断 · {e}"),
                    )]
                });
                self.notify(Event::Errors(errors));
            }
            "contexts-changed" => {
                // A locale can be installed without replacing the game store.
                self.labels_changed.store(true, Ordering::Release);
                self.ctx.request_repaint();
            }
            _ => {}
        }
    }
}

mod exchange;

#[derive(Clone)]
pub enum Dialog {
    OpenProject,
    LoadDump,
    OpenCopy,
    ExchangePorts,
    SaveAs { base: EditGuard },
}

pub struct Session {
    host: Arc<NativeHost>,
    rx: mpsc::Receiver<Event>,
    workers: tokio::runtime::Handle,
    pub editor: Editor,
    processes: Option<ProcessPanel>,
    exchange: exchange::Panel,
    pub show_processes: bool,
    view: View,
    pub(crate) opened: Option<ProjectId>,
    preview_running: bool,
    review_serial: u64,
    waiting: Vec<Event>,
}

impl Session {
    /// Embed an existing runtime without rediscovering (or overwriting)
    /// its providers. Use from_state for a fully configured desktop host.
    pub fn new(
        runtime: Runtime,
        ctx: &Context,
        workers: tokio::runtime::Handle,
    ) -> Result<Self, String> {
        Self::from_state(FactorioEditor::from_runtime(runtime)?, ctx, workers)
    }

    /// Embed a private game/editor configuration without setting global
    /// environment variables or registering the adapters a second time.
    pub fn with_extensions(
        runtime: Runtime,
        ctx: &Context,
        workers: tokio::runtime::Handle,
        extensions: metatorio_factorio_host::extensions::Extensions,
    ) -> Result<Self, String> {
        Self::from_state(
            FactorioEditor::with_extensions(extensions)?.with_workspace(runtime)?,
            ctx,
            workers,
        )
    }

    /// Adopt the prepared workspace, including the exact installation that
    /// built its prototype catalogs. No providers are discovered here.
    pub fn from_state(
        state: FactorioEditor,
        ctx: &Context,
        workers: tokio::runtime::Handle,
    ) -> Result<Self, String> {
        let (view, editor) = state
            .try_read(|runtime| {
                let view = View::capture(runtime);
                let mut editor = Editor::default();
                for (project, _) in view.document.projects() {
                    for notice in runtime.state().import_notices(project) {
                        editor.report(notice.clone());
                    }
                }
                (view, editor)
            })?
            .ok_or("无法读取初始工程")?;
        let (tx, rx) = mpsc::channel();
        let host = Arc::new(NativeHost {
            state,
            temp: tempfile::tempdir().map_err(|e| e.to_string())?,
            tx,
            labels_changed: AtomicBool::new(false),
            ctx: ctx.clone(),
        });
        Ok(Self {
            host,
            rx,
            workers,
            editor,
            processes: None,
            exchange: exchange::Panel::default(),
            show_processes: false,
            view,
            opened: None,
            preview_running: false,
            review_serial: 0,
            waiting: vec![],
        })
    }

    pub(crate) fn workers(&self) -> tokio::runtime::Handle {
        self.workers.clone()
    }

    pub(crate) fn select_project(&mut self, id: ProjectId) -> bool {
        if self.editor.tab == Some(id) {
            return true;
        }
        if self.editor.blocked() || self.view.guard(id).is_none() {
            return false;
        }
        self.editor.tab = Some(id);
        self.show_processes = false;
        self.exchange.close();
        if let Some(scope) = self.view.first_in(id) {
            self.editor.select(scope);
        }
        true
    }

    pub fn host(&self) -> Arc<dyn FactorioHost> {
        self.host.clone()
    }
    pub fn pending(&self) -> usize {
        self.editor.running
            + usize::from(self.processes.as_ref().is_some_and(ProcessPanel::writing))
    }
    pub fn first_scope(&self) -> Option<Scope> {
        self.view.first_scope()
    }

    /// World snapshot used by the current frame, without taking the runtime lock.
    /// It may trail the latest commit while the runtime is busy. Clone to pin it
    /// across subsequent frames.
    pub fn snapshot(&self) -> &ReadSnapshot {
        &self.view.document
    }

    pub fn revision(&self) -> u64 {
        self.view.version.revision
    }
    pub fn preview_ready(&self) -> bool {
        self.editor
            .preview_request(&self.view)
            .is_some_and(|key| self.editor.preview.as_ref().is_some_and(|v| v.key == key))
    }
    pub fn unsaved(&self) -> bool {
        self.has_draft()
            || self
                .host
                .state
                .documents()
                .tabs()
                .map_or(true, |tabs| tabs.tabs.iter().any(|t| t.modified))
    }

    pub(crate) fn has_draft(&self) -> bool {
        self.editor.has_draft() || self.processes.as_ref().is_some_and(ProcessPanel::unsaved)
    }

    pub fn send(&mut self, message: AppMessage) {
        let base = match &message {
            AppMessage::History { .. } => None, // The receipt names a specific workspace cursor.
            _ => message
                .project()
                .and_then(|id| self.view.guard(id))
                .cloned(),
        };
        self.submit(message, base, Submission::Command);
    }

    fn review(&mut self, scope: Scope) {
        // A user can close and reopen the preview at the same revision.
        self.review_serial = self.review_serial.wrapping_add(1);
        let serial = self.review_serial;
        self.editor.running += 1;
        let native = self.host.clone();
        self.workers.spawn(async move {
            let review = app::machine_review(&native.state, scope.project, scope.target).await;
            native.notify(Event::Reviewed { serial, review });
        });
    }

    fn submit(&mut self, message: AppMessage, base: Option<EditGuard>, source: Submission) {
        let native = self.host.clone();
        let version = self.view.version;
        self.editor.running += 1;
        self.editor.submitting |= source != Submission::Command;
        self.workers.spawn(async move {
            let host: Arc<dyn FactorioHost> = native.clone();
            let receipt = match base {
                Some(base) => app::dispatch_edit(&host, Some(base), message).await,
                None => app::dispatch_at(&host, Some(version), message).await,
            };
            let created =
                receipt
                    .as_ref()
                    .ok()
                    .and_then(|r| match r.created.mechanics.as_slice() {
                        [id] => Some(*id),
                        _ => None,
                    });
            native.notify(Event::Finished {
                workspace: version.workspace_id(),
                source,
                created,
                opened: receipt
                    .as_ref()
                    .ok()
                    .and_then(|r| r.created.projects.first().copied()),
                status: receipt.map(|r| (r.revision, r.changed, r.history.focus)),
            });
        });
    }

    pub(crate) fn save_as(&self, project: ProjectId) -> Option<Dialog> {
        Some(Dialog::SaveAs {
            base: self.view.guard(project)?.clone(),
        })
    }

    pub fn complete_dialog(&mut self, dialog: Dialog, path: PathBuf) {
        match app::project_path_text(&path) {
            Err(error) => self.editor.report(error.to_string().into()),
            Ok(path) => match dialog {
                Dialog::ExchangePorts => {
                    self.exchange
                        .read(&self.workers, PathBuf::from(path), &self.host.ctx)
                }
                Dialog::LoadDump => {
                    let native = self.host.clone();
                    let host = self.host();
                    let path = path.to_owned();
                    self.editor.running += 1;
                    self.workers.spawn(async move {
                        let result = app::load_dump(&host, path)
                            .await
                            .map(|info| format!("已加载数据 · {}", info.name));
                        native.notify(Event::Loaded(result));
                    });
                }
                Dialog::OpenProject | Dialog::OpenCopy => {
                    let native = self.host.clone();
                    let host = self.host();
                    let workspace = self.view.version.workspace_id();
                    let path = path.to_owned();
                    self.editor.running += 1;
                    self.workers.spawn(async move {
                        let result = if matches!(dialog, Dialog::OpenProject) {
                            app::open_project_file(&host, path).await
                        } else {
                            app::import_project_copy(&host, path).await
                        };
                        native.notify(Event::Opened { workspace, result });
                    });
                }
                Dialog::SaveAs { base } => self.submit(
                    AppMessage::Application(ApplicationAction::SaveProjectAs {
                        project: base.project,
                        path: path.to_owned(),
                    }),
                    Some(base),
                    Submission::Command,
                ),
            },
        }
    }

    fn drain(&mut self) {
        let state = &self.view;
        for event in self.waiting.drain(..) {
            match event {
                Event::Result(r) => self.editor.present(r, state),
                Event::Reviewed { serial, review } => {
                    self.editor.running -= 1;
                    if serial == self.review_serial {
                        self.editor.reviewed(review);
                    }
                }
                Event::Preview(preview) => {
                    self.preview_running = false;
                    if self.editor.preview_request(state) == Some(preview.key) {
                        self.editor.preview = Some(preview);
                    }
                }
                Event::Errors(errors) => {
                    for e in errors {
                        self.editor.report(e);
                    }
                }
                Event::Finished {
                    workspace,
                    source,
                    created,
                    opened,
                    status,
                } => {
                    self.editor.running -= 1;
                    // A successful edit in a retired workspace must not release
                    // the draft or move the history focus in the new one.
                    let current = workspace == state.version.workspace_id();
                    if current && opened.is_some() {
                        self.opened = opened;
                    }
                    if source != Submission::Command {
                        self.editor.submitting = false;
                        if current && source == Submission::Panel {
                            self.editor.adjusted(
                                state,
                                status.as_ref().map(|&(rev, changed, _)| (rev, changed)),
                                created,
                            );
                        } else if current && status.is_ok() {
                            self.editor.accepted();
                        }
                    }
                    match status {
                        Err(e) => self.editor.report(e),
                        Ok((revision, _, Some(focus)))
                            if current && revision == state.version.revision =>
                        {
                            self.editor.follow(focus, state)
                        }
                        _ => {}
                    }
                }
                Event::Loaded(result) => {
                    self.editor.running -= 1;
                    self.editor
                        .report(result.unwrap_or_else(|error| error).into());
                }
                Event::Opened { workspace, result } => {
                    self.editor.running -= 1;
                    match result {
                        Ok(_) if workspace != state.version.workspace_id() => continue,
                        Ok(opened) => {
                            for notice in opened.notices {
                                self.editor.report(notice);
                            }
                            self.opened = opened.projects.first().copied();
                            if self.editor.tab.is_some() {
                                continue;
                            }
                            let imported =
                                opened.projects.iter().find_map(|&id| state.first_in(id));
                            match imported {
                                Some(scope) if !self.editor.has_draft() => {
                                    self.editor.select(scope)
                                }
                                Some(_) => self.editor.report(
                                    "已导入副本。请先处理当前草稿，再切换项目。"
                                        .to_owned()
                                        .into(),
                                ),
                                None => self.editor.report(
                                    "导入的项目没有可编辑的工厂，当前选择未变。"
                                        .to_owned()
                                        .into(),
                                ),
                            }
                        }
                        Err(e) => self.editor.report(e.into()),
                    }
                }
            }
        }
    }

    pub fn frame(&mut self, ctx: &Context) -> Option<Dialog> {
        if let Err(error) = self.poll(ctx) {
            egui::CentralPanel::default().show(ctx, |ui| {
                ui.label(error);
            });
            return None;
        }
        self.draw(ctx)
    }

    pub(crate) fn poll(&mut self, ctx: &Context) -> Result<(), String> {
        // A user can return to the production project during an independent
        // activity file write. Drain its receipt so closing can finish.
        if let Some(panel) = &mut self.processes
            && panel.writing()
        {
            panel.poll(ctx);
            if panel.writing() {
                ctx.request_repaint_after(Duration::from_millis(16));
            }
        }
        let host = self.host.clone();
        if host.labels_changed.swap(false, Ordering::AcqRel) {
            self.view.discard_labels();
            self.editor.icons = None;
        }
        self.waiting.extend(self.rx.try_iter());
        let available = host.state.try_read(|runtime| {
            (self.view.version != runtime.input_version()).then(|| View::capture(runtime))
        });
        match available {
            Ok(Some(next)) => {
                // Dropping the previous view can release the last references
                // to old component pages or game data. Keep it off the lock.
                if let Some(mut view) = next {
                    view.retain_labels(&mut self.view);
                    if self.show_processes {
                        // The editor won't render this frame, but its published
                        // readings are still accessible through Editor::cost.
                        self.editor.retain_results(&view);
                    }
                    if self
                        .editor
                        .tab
                        .is_some_and(|project| view.guard(project).is_none())
                    {
                        self.editor.icons = None;
                    }
                    self.view = view;
                }
                self.drain();
            }
            Ok(None) => ctx.request_repaint_after(Duration::from_millis(8)),
            Err(e) => return Err(e),
        }
        Ok(())
    }

    pub(crate) fn draw(&mut self, ctx: &Context) -> Option<Dialog> {
        let host = self.host.clone();
        if self.show_processes {
            let panel = self.processes.get_or_insert_with(|| {
                ProcessPanel::from_providers(host.state.activities().activity_providers().cloned())
            });
            let scope = self.editor.current();
            egui::TopBottomPanel::top("back").show(ctx, |ui| {
                ui.horizontal(|ui| {
                    if ui.button("返回生产工程").clicked() {
                        self.show_processes = false;
                        self.exchange.close();
                    }
                    if panel.exchange_source().is_some() {
                        ui.toggle_value(&mut self.exchange.open, "工厂联合试算");
                    }
                    ui.weak("试算台使用独立的文件与历史。");
                });
            });
            egui::CentralPanel::default().show(ctx, |ui| panel.show(ui));
            if self
                .exchange
                .show(ctx, &self.view, scope, panel, host, &self.workers)
            {
                return Some(Dialog::ExchangePorts);
            }
            return None;
        }
        let catalog = self.editor.tab.and_then(|p| self.view.catalog_id(p));
        if self.editor.icons.as_ref().map(crate::assets::Icons::scope) != catalog {
            self.editor.icons = catalog.map(|id| {
                crate::assets::Icons::new(
                    host.state.documents(),
                    &self.workers,
                    metatorio_runtime::factorio::ID,
                    id,
                )
            });
        }
        let intent = self.editor.show(ctx, &self.view);
        if let Some(project) = self.editor.search_project()
            && let Some(load) = self.view.request_labels(project)
        {
            let host = self.host.clone();
            self.workers.spawn_blocking(move || {
                load(&host.state);
                host.ctx.request_repaint();
            });
        }
        // At most one expansion in flight. Coalesce rapid selections to
        // the latest row rather than queueing a BFS for every click.
        if !self.preview_running
            && !self.preview_ready()
            && let Some(request) = self.editor.preview_request(&self.view)
        {
            self.preview_running = true;
            let service = self.host();
            self.workers.spawn(async move {
                host.notify(Event::Preview(request.read(&service).await));
            });
        }
        match intent? {
            Intent::Send(message) => self.send(message),
            Intent::Apply { message, base } => self.submit(message, Some(base), Submission::Row),
            Intent::Adjust { message, base } => self.submit(message, Some(base), Submission::Panel),
            Intent::Review(scope) => self.review(scope),
            Intent::ShowProcesses => self.show_processes = true,
        }
        ctx.request_repaint();
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::scenario;
    use metatorio_runtime::{FactoryId, ProjectId, RuntimeState};

    #[test]
    fn late_history_receipts_cannot_focus_the_same_id_in_a_new_workspace() {
        let mut runtime = Runtime::from_document(scenario::demo()).unwrap();
        let edit = scenario::cycle(7, 0)[0].1.clone();
        runtime.dispatch(edit.clone()).unwrap();
        let old = runtime.workspace_id();
        let first = runtime.undo().unwrap();
        runtime
            .replace_workspace(RuntimeState::new(scenario::demo()).unwrap())
            .unwrap();
        runtime.dispatch(edit).unwrap();
        let ctx = Context::default();
        let workers = tokio::runtime::Builder::new_current_thread()
            .enable_time()
            .build()
            .unwrap();
        let mut session = Session::new(runtime, &ctx, workers.handle().clone()).unwrap();
        let current = session.view.version.workspace_id();
        let second = workers
            .block_on(app::dispatch_at(
                &session.host(),
                Some(session.view.version),
                AppMessage::History {
                    project: None,
                    action: metatorio_runtime::HistoryAction::Undo,
                },
            ))
            .unwrap();
        assert_eq!(first.revision, second.revision);
        session.view = session.host.state.try_read(View::capture).unwrap().unwrap();
        assert_ne!(old, current);
        let factory = Scope::new(ProjectId(1), FactoryId(2));
        let remote = Scope::new(ProjectId(1), FactoryId(21));
        session.editor.select(remote);
        for (workspace, receipt, expected) in [(old, first, remote), (current, second, factory)] {
            session.editor.running += 1;
            session.waiting.push(Event::Finished {
                workspace,
                source: Submission::Command,
                created: None,
                opened: None,
                status: Ok((receipt.revision, receipt.changed, receipt.history.focus)),
            });
            session.drain();
            assert_eq!(session.pending(), 0);
            assert_eq!(session.editor.current(), Some(expected));
        }
    }
}
