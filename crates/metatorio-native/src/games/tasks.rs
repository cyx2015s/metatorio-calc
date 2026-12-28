//! One panel owns one isolated host. Only one command is outstanding, so
//! every change (even a late commit during cancellation) gets its receipt.
use super::{AppState, Arc, GameDocumentTicket, GamesPanel, PathBuf, SavedDocument};
use metatorio_shell::app::{self, Companion, GameDocumentEdit};
use tokio::sync::oneshot;

pub enum Prompt {
    Open,
    Companion(String),
    Save,
}

pub(super) type Picker = Arc<dyn Fn(Prompt) -> Option<PathBuf> + Send + Sync>;
const RUN: &str = "native-game-document";

pub(super) enum Command {
    Open {
        game: String,
        selection: String,
    },
    Query {
        capability: Option<String>,
        provider: Option<String>,
        input: String,
    },
    Edit(GameDocumentEdit),
    Prepare,
    Write(Arc<SavedDocument>),
    Close,
}

pub(super) enum Reply {
    Cancelled,
    Opened(String, GameDocumentTicket),
    Query(String),
    Edited(GameDocumentTicket),
    Prepared(Arc<SavedDocument>),
    Written(PathBuf),
    Closed,
}

async fn blocking<T: Send + 'static>(
    f: impl FnOnce() -> Result<T, String> + Send + 'static,
) -> Result<T, String> {
    tokio::task::spawn_blocking(f)
        .await
        .map_err(|e| e.to_string())?
}

fn name(path: &std::path::Path) -> String {
    path.file_name()
        .unwrap_or_default()
        .to_string_lossy()
        .into_owned()
}

impl Command {
    async fn execute(
        self,
        host: Arc<AppState>,
        pick: Picker,
        session: String,
    ) -> Result<Reply, String> {
        let id = RUN.to_owned();
        match self {
            Self::Open { game, selection } => {
                let picker = pick.clone();
                let source = blocking(move || {
                    let Some(path) = picker(Prompt::Open) else {
                        return Ok(None);
                    };
                    let text = std::fs::read_to_string(&path)
                        .map_err(|e| format!("无法读取 {}，{e}", path.display()))?;
                    Ok(Some((name(&path), text)))
                })
                .await?;
                let Some((file, text)) = source else {
                    return Ok(Reply::Cancelled);
                };
                let opened =
                    app::open_game_document(&host, id, game, text, selection, move |label| {
                        let Some(path) = pick(Prompt::Companion(label.into())) else {
                            return Ok(None);
                        };
                        Ok(Some(Companion {
                            name: name(&path),
                            bytes: std::fs::read(&path)
                                .map_err(|e| format!("无法读取 {}，{e}", path.display()))?,
                        }))
                    })
                    .await?;
                Ok(opened.map_or(Reply::Cancelled, |ticket| Reply::Opened(file, ticket)))
            }
            Self::Query {
                capability,
                provider,
                input,
            } => app::query_game_document(&host, id, session, capability, provider, input)
                .await
                .map(Reply::Query),
            Self::Edit(edit) => app::edit_game_document(&host, id, session, edit)
                .await
                .map(Reply::Edited),
            Self::Prepare => app::save_game_document(&host, id, session)
                .await
                .map(|saved| Reply::Prepared(Arc::new(saved))),
            Self::Write(saved) => {
                blocking(move || {
                    let Some(path) = pick(Prompt::Save) else {
                        return Ok(Reply::Cancelled);
                    };
                    crate::write_new(&path, &saved.document).map_err(|e| {
                        format!("另存失败，不会覆盖已有文件 {}。{e}", path.display())
                    })?;
                    Ok(Reply::Written(path))
                })
                .await
            }
            Self::Close => {
                blocking(move || {
                    app::close_game_document(&host, &session)?;
                    Ok(Reply::Closed)
                })
                .await
            }
        }
    }
}

pub(super) struct Task {
    reply: oneshot::Receiver<Result<Reply, String>>,
    cancellable: bool,
    stopping: bool,
}

impl GamesPanel {
    pub(super) fn start(&mut self, ctx: &egui::Context, command: Command) {
        if self.pending() {
            return;
        }
        let session = match (&command, &self.ticket) {
            (Command::Open { .. }, None) => String::new(),
            (Command::Open { .. }, _) | (_, None) => return,
            (_, Some(ticket)) => ticket.session.clone(),
        };
        let cancellable = matches!(
            command,
            Command::Open { .. } | Command::Query { .. } | Command::Edit(_) | Command::Prepare
        );
        if matches!(command, Command::Query { .. } | Command::Prepare) {
            self.answer = None;
            self.copy = None;
        }
        let (send, reply) = oneshot::channel();
        self.task = Some(Task {
            reply,
            cancellable,
            stopping: false,
        });
        self.error = None;
        self.message.clear();
        let (host, pick, ctx) = (self.host.clone(), self.pick.clone(), ctx.clone());
        self.workers.spawn(async move {
            let result = command.execute(host, pick, session).await;
            let _ = send.send(result);
            ctx.request_repaint();
        });
    }

    pub(super) fn progress(&mut self, ui: &mut egui::Ui) {
        let Some(task) = self.task.as_mut() else {
            return;
        };
        use oneshot::error::TryRecvError;
        let result = match task.reply.try_recv() {
            Ok(r) => r,
            Err(TryRecvError::Closed) => Err("游戏文档后台任务意外结束".into()),
            Err(TryRecvError::Empty) => {
                ui.horizontal(|ui| {
                    ui.spinner();
                    if task.cancellable && !task.stopping && ui.button("取消任务").clicked() {
                        task.stopping = true;
                    }
                    if task.stopping {
                        // A request may arrive before the worker registers RUN.
                        // Wait for the shell's decision before accepting new work.
                        if let Err(error) = app::cancel_analysis(&self.host, RUN) {
                            self.error = Some(error);
                        }
                        ui.label("已请求取消，等待回执…");
                    }
                });
                return;
            }
        };
        self.task = None;
        match result {
            Ok(reply) => self.receive(reply),
            Err(error) => self.error = Some(error),
        }
    }
}
