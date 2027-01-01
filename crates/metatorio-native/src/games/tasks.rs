//! One command per tab. The worker always returns a receipt, even for a
//! committed mutation whose cancellation arrived too late.
use super::{Arc, Arguments, DocumentHost, GameDocumentTicket, GamesPanel, PathBuf, SavedDocument};
use metatorio_games::{GameQuery, SelectionChoice};
use metatorio_workspace::{self as host, DocumentSource, GameDocumentEdit};
use tokio::sync::oneshot;

pub enum Prompt {
    #[cfg(feature = "workspace")]
    Project(crate::session::Dialog),
    Open,
    Companion(String),
    Directory(String),
    Save,
}

pub(super) type Picker = Arc<dyn Fn(Prompt) -> Option<PathBuf> + Send + Sync>;

// None asks the reader for the available scopes. Such a read is a separate
// cancellable task, even if the file contains just one selectable scope.
pub(super) enum OpenInput {
    Pick {
        example: bool,
        selection: Option<String>,
    },
    Selected {
        document: DocumentSource<PathBuf>,
        choice: SelectionChoice,
    },
}

pub(super) struct Menu {
    pub document: DocumentSource<PathBuf>,
    pub choices: Vec<SelectionChoice>,
    pub selected: Option<usize>,
}

impl Menu {
    pub(super) fn choose(mut self, index: usize) -> OpenInput {
        OpenInput::Selected {
            document: self.document,
            choice: self.choices.swap_remove(index),
        }
    }
}

pub(super) enum Command {
    Open {
        game: String,
        input: OpenInput,
        directory: bool,
    },
    Query {
        capability: Option<String>,
        provider: Option<String>,
        input: String,
        fields: bool,
    },
    Edit(GameDocumentEdit),
    Preview,
    Save,
    SaveAs,
    Close,
}

pub(super) enum Reply {
    Cancelled,
    Menu(Menu),
    Opened(GameDocumentTicket, Option<String>),
    Query(GameQuery, Option<Arguments>),
    Edited(GameDocumentTicket),
    Preview(SavedDocument),
    Saved(GameDocumentTicket),
    Closed,
}

async fn blocking<T: Send + 'static>(
    f: impl FnOnce() -> Result<T, String> + Send + 'static,
) -> Result<T, String> {
    tokio::task::spawn_blocking(f)
        .await
        .map_err(|e| e.to_string())?
}

impl Command {
    async fn execute(
        self,
        host: Arc<DocumentHost>,
        pick: Picker,
        session: String,
        id: String,
    ) -> Result<Reply, String> {
        match self {
            Self::Open {
                game,
                input,
                directory,
            } => {
                let (source, selection, label) = match input {
                    OpenInput::Pick { example, selection } => {
                        let file = if example {
                            None
                        } else {
                            let picker = pick.clone();
                            let Some(file) = blocking(move || Ok(picker(Prompt::Open))).await?
                            else {
                                return Ok(Reply::Cancelled);
                            };
                            Some(file)
                        };
                        let source = |version| match &file {
                            Some(file) => DocumentSource::File {
                                file: file.clone(),
                                version,
                            },
                            None => DocumentSource::Starter,
                        };
                        let Some(selection) = selection else {
                            let menu = host::game_document_menu(
                                &host,
                                id,
                                game,
                                source(host::FileRead::Latest),
                            )
                            .await?;
                            return Ok(Reply::Menu(Menu {
                                document: source(menu.version),
                                choices: menu.choices,
                                selected: None,
                            }));
                        };
                        (source(host::FileRead::Latest), selection, None)
                    }
                    OpenInput::Selected { document, choice } => {
                        (document, choice.selection, Some(choice.label))
                    }
                };
                let opened = host::open_local_game_document(
                    &host,
                    id,
                    game,
                    source,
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
                Ok(opened.map_or(Reply::Cancelled, |ticket| Reply::Opened(ticket, label)))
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
            Self::Preview => host::save_game_document(&host, id, session)
                .await
                .map(Reply::Preview),
            Self::Save => host::persist_game_document(&host, session, None)
                .await
                .map(Reply::Saved),
            Self::SaveAs => {
                // None is a request to overwrite the bound file, never a
                // picker cancellation. Only forward an explicit selection.
                let Some(path) = blocking(move || Ok(pick(Prompt::Save))).await? else {
                    return Ok(Reply::Cancelled);
                };
                host::persist_game_document(&host, session, Some(path))
                    .await
                    .map(Reply::Saved)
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
    run: Option<String>,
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
            Command::Open { .. } | Command::Query { .. } | Command::Edit(_) | Command::Preview
        );
        if matches!(command, Command::Query { .. }) {
            self.answer = None;
        }
        if matches!(command, Command::Query { .. } | Command::Preview) {
            self.copy = None;
        }
        let (send, reply) = oneshot::channel();
        // Each document revision has its own session. Only the launcher can open.
        let id = format!("native-game-document:{session}");
        self.task = Some(Task {
            reply,
            run: cancellable.then(|| id.clone()),
            stopping: false,
        });
        self.error = None;
        if !matches!(command, Command::Query { fields: true, .. })
            && !(self.worksheet() && matches!(command, Command::Query { .. }))
        {
            self.message.clear();
        }
        let (host, pick, ctx) = (self.host.clone(), self.pick.clone(), ctx.clone());
        self.workers.spawn(async move {
            let result = command.execute(host, pick, session, id).await;
            let _ = send.send(result);
            ctx.request_repaint();
        });
    }

    pub(super) fn progress(&mut self, ui: &mut egui::Ui) {
        let Some(task) = self.task.as_mut() else {
            return;
        };
        ui.horizontal(|ui| {
            ui.spinner();
            if task.run.is_some() && !task.stopping && ui.button("取消任务").clicked() {
                task.stopping = true;
                ui.ctx().request_repaint();
            }
            if task.stopping {
                ui.label("已请求取消，等待回执…");
            }
        });
    }

    pub(super) fn poll(&mut self, ctx: &egui::Context) {
        let Some(task) = self.task.as_mut() else {
            return;
        };
        use oneshot::error::TryRecvError;
        let result = match task.reply.try_recv() {
            Ok(r) => r,
            Err(TryRecvError::Closed) => Err("游戏文档后台任务意外结束".into()),
            Err(TryRecvError::Empty) => {
                // A request may precede registration. Keep polling even off-screen.
                if task.stopping
                    && let Some(id) = &task.run
                {
                    if let Err(error) = self.host.tasks().cancel(id) {
                        self.error = Some(error);
                    }
                    ctx.request_repaint_after(std::time::Duration::from_millis(30));
                }
                return;
            }
        };
        // A cancelled read can finish while waiting in the result channel.
        // Keep consuming all mutating receipts, especially committed edits.
        let stopping = task.stopping;
        self.task = None;
        match result {
            Ok(Reply::Menu(_) | Reply::Query(..) | Reply::Preview(_)) if stopping => {
                self.message = "已取消任务".into()
            }
            Ok(reply) => {
                // Commit the new history ticket before reading controls. A
                // failed live solve must still leave that ticket editable.
                if let Some(next) = self.receive(reply) {
                    self.start(ctx, next);
                }
            }
            Err(error) => self.error = Some(error),
        }
    }
}
