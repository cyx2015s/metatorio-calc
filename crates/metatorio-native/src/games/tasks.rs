//! One panel owns one isolated host. Only one command is outstanding, so
//! every change (even a late commit during cancellation) gets its receipt.
use super::{Arc, Arguments, DocumentHost, GameDocumentTicket, GamesPanel, PathBuf, SavedDocument};
use metatorio_games::host::{self, GameDocumentEdit, GameQuery};
use tokio::sync::oneshot;

pub enum Prompt {
    Open,
    Companion(String),
    Directory(String),
    Save,
}

pub(super) type Picker = Arc<dyn Fn(Prompt) -> Option<PathBuf> + Send + Sync>;
const RUN: &str = "native-game-document";

pub(super) enum Command {
    Open {
        game: String,
        selection: String,
        example: bool,
        directory: bool,
    },
    Query {
        capability: Option<String>,
        provider: Option<String>,
        input: String,
        fields: bool,
    },
    Edit(GameDocumentEdit),
    Prepare,
    Write(Arc<SavedDocument>),
    Close,
}

pub(super) enum Reply {
    Cancelled,
    Opened(String, GameDocumentTicket),
    Query(GameQuery, Option<Arguments>),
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
        host: Arc<DocumentHost>,
        pick: Picker,
        session: String,
    ) -> Result<Reply, String> {
        let id = RUN.to_owned();
        match self {
            Self::Open {
                game,
                selection,
                example,
                directory,
            } => {
                let (file, text) = if example {
                    ("示例文档".into(), None)
                } else {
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
                    (file, Some(text))
                };
                let opened = host::open_local_game_document(
                    host.panel(),
                    id,
                    game,
                    text,
                    selection,
                    directory,
                    move |label| {
                        Ok(pick(if directory {
                            Prompt::Directory(label.into())
                        } else {
                            Prompt::Companion(label.into())
                        }))
                    },
                )
                .await?;
                Ok(opened.map_or(Reply::Cancelled, |ticket| Reply::Opened(file, ticket)))
            }
            Self::Query {
                capability,
                provider,
                input,
                fields,
            } => {
                let answer =
                    host::query_game_document(&host, id, session, capability, provider, input)
                        .await?;
                if !fields {
                    return Ok(Reply::Query(answer, None));
                }
                // Only the schema is interpreted, never the document or a
                // calculation result. Keep the exact reply for copying.
                blocking(move || {
                    let reply: serde_json::Value =
                        serde_json::from_str(&answer.raw).map_err(|e| e.to_string())?;
                    let form = Arguments::new(reply.get("result").ok_or("缺少编辑参数定义")?);
                    Ok(Reply::Query(answer, Some(form)))
                })
                .await
            }
            Self::Edit(edit) => host::edit_game_document(&host, id, session, edit)
                .await
                .map(Reply::Edited),
            Self::Prepare => host::save_game_document(&host, id, session)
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
                    host::close_game_document(&host, &session)?;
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
        // The toolbar precedes the form in layout order. A last-minute
        // keystroke must also guard the command queued earlier this frame.
        if self.draft()
            && !matches!(
                command,
                Command::Edit(GameDocumentEdit::Apply { .. }) | Command::Close
            )
        {
            self.error = Some("请先应用修改或放弃草稿".into());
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
        if matches!(command, Command::Query { .. }) {
            self.answer = None;
        }
        if matches!(command, Command::Query { .. } | Command::Prepare) {
            self.copy = None;
        }
        let (send, reply) = oneshot::channel();
        self.task = Some(Task {
            reply,
            cancellable,
            stopping: false,
        });
        self.error = None;
        if !matches!(command, Command::Query { fields: true, .. }) {
            self.message.clear();
        }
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
                        // Wait for the host's decision before accepting new work.
                        if let Err(error) = self.host.tasks().cancel(RUN) {
                            self.error = Some(error);
                        }
                        ui.label("已请求取消，等待回执…");
                    }
                });
                return;
            }
        };
        // A cancelled read can finish while waiting in the result channel.
        // Keep consuming all mutating receipts, especially committed edits.
        let stopping = task.stopping;
        self.task = None;
        match result {
            Ok(Reply::Query(..)) if stopping => self.message = "已取消任务".into(),
            Ok(reply) => {
                // The receipt publishes a new ticket even on Undo/Redo.
                // Drop the stale fields before asking for the new schema.
                let refresh = self.input.is_form()
                    && self.service().is_some_and(|s| s.is_editor())
                    && matches!(&reply, Reply::Edited(next)
                        if self.ticket.as_ref().is_some_and(|t| t.session != next.session));
                self.receive(reply);
                if refresh {
                    self.start(ui.ctx(), self.query("{}".into()));
                }
            }
            Err(error) => self.error = Some(error),
        }
    }
}
