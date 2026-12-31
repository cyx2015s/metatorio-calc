//! Independent editable documents and cancellable tasks. A single-document
//! panel replaces its previous file on success. Each new tab instead owns
//! its history until explicitly closed, including while another tab opens.
pub mod files;
use metatorio_games::{Games, SavedDocument, Session, Source};
use metatorio_tasks::{CancellationToken, Tasks};
use std::{
    collections::{HashMap, VecDeque},
    sync::{Arc, Mutex, MutexGuard, Weak},
};

pub struct DocumentHost {
    games: Result<Games, String>,
    tasks: Tasks,
    documents: Mutex<Documents>,
    files: files::FileQueue,
}

#[derive(Default)]
struct Documents {
    panel: Option<OpenGame>,
    tabs: Vec<OpenGame>,
    // Failed and abandoned opens leave only a cancelled flag. Signal this
    // exact call, never a later user of a recycled task ID.
    opening: Option<CancellationToken>,
}

impl Documents {
    fn current(&mut self, ticket: &str) -> Result<&mut OpenGame, String> {
        self.panel
            .iter_mut()
            .chain(&mut self.tabs)
            .find(|game| game.ticket == ticket)
            .ok_or_else(|| STALE.into())
    }

    fn remove(&mut self, ticket: &str) -> Option<OpenGame> {
        if self
            .panel
            .as_ref()
            .is_some_and(|game| game.ticket == ticket)
        {
            return self.panel.take();
        }
        let index = self.tabs.iter().position(|game| game.ticket == ticket)?;
        Some(self.tabs.swap_remove(index))
    }
}

/// Chosen by the host UI, never by an imported document or an IPC argument.
pub struct OpenIn<'a> {
    state: &'a DocumentHost,
    replace_panel: bool,
}

impl DocumentHost {
    /// At most one successful document. A newer open cancels a pending one.
    pub fn panel(&self) -> OpenIn<'_> {
        OpenIn {
            state: self,
            replace_panel: true,
        }
    }

    /// No other tab or outstanding picker can be replaced by this open.
    pub fn new_tab(&self) -> OpenIn<'_> {
        OpenIn {
            state: self,
            replace_panel: false,
        }
    }

    pub fn new(games: Games) -> Self {
        Self::from_installation(Ok(games))
    }

    /// An installation failure is surfaced on access without disabling
    /// the host's other tools or silently selecting an empty registry.
    pub fn from_installation(games: Result<Games, String>) -> Self {
        Self {
            games,
            tasks: Tasks::default(),
            documents: Mutex::default(),
            files: Default::default(),
        }
    }
    /// Editors that share a window share file ownership, regardless of
    /// which game or renderer owns the in-memory document.
    pub fn files(&self) -> &files::FileQueue {
        &self.files
    }

    pub fn with_replacement_check(
        mut self,
        check: fn(&std::fs::File) -> std::io::Result<()>,
    ) -> Self {
        self.files = files::FileQueue::with_check(check);
        self
    }

    pub fn games(&self) -> Result<Games, String> {
        self.games.clone()
    }

    pub fn tasks(&self) -> &Tasks {
        &self.tasks
    }

    fn documents(&self) -> Result<MutexGuard<'_, Documents>, String> {
        self.documents.lock().map_err(|_| "游戏文档锁已损坏".into())
    }
}

/// The last successfully published document. A pending import has a separate
/// cancellation key and never owns the previous reader or its ticket.
struct OpenGame {
    ticket: String,
    data_name: Option<String>,
    versions: VecDeque<Arc<Session>>,
    cursor: usize,
    initial: Weak<Session>,
    review: Option<Review>,
}

/// Each panel shows a single interactive result. Reserve its identity at
/// request time, before any work begins. Reusable task names are not IDs.
struct Review {
    id: String,
    actions: HashMap<String, Action>,
}

#[derive(Clone)]
enum Action {
    Version(Arc<Session>),
    Editor(Arc<metatorio_games::ProposedEdit>),
}

impl Review {
    /// Keep the exact write authority in the host. Applying a proposal
    /// never requires the UI to understand or echo the editor protocol.
    fn prepare(
        reply: &mut GameQuery,
        proposed: Option<metatorio_games::ProposedVersion>,
    ) -> Result<HashMap<String, Action>, String> {
        let mut actions = HashMap::new();
        if let Some(version) = proposed {
            let id = next_ticket()?;
            actions.insert(id.clone(), Action::Version(Arc::new(version.next)));
            reply.actions.push(metatorio_games::PreparedEdit {
                id,
                label: version.label.into(),
                capability: version.capability.into(),
                provider: version.provider,
            });
        }
        if let Some(view) = &mut reply.view {
            for edit in view.edits.drain(..) {
                let id = next_ticket()?;
                reply.actions.push(metatorio_games::PreparedEdit {
                    id: id.clone(),
                    label: edit.label.clone(),
                    capability: edit.capability.clone(),
                    provider: edit.provider.clone(),
                });
                actions.insert(id, Action::Editor(Arc::new(edit)));
            }
        }
        Ok(actions)
    }
}

// Count native snapshots, not changes to a solver model. The original
// reader can be evicted even though we still know it was the opened file.
const MAX_VERSIONS: usize = 128;

impl OpenGame {
    fn action(&self, id: &str) -> Result<&Action, String> {
        self.review
            .as_ref()
            .and_then(|r| r.actions.get(id))
            .ok_or_else(|| "预览已失效，请重新运行".to_string())
    }

    fn document(&self) -> &Arc<Session> {
        &self.versions[self.cursor]
    }

    fn receipt(&self) -> GameDocumentTicket {
        GameDocumentTicket {
            session: self.ticket.clone(),
            warnings: self.document().warnings().to_vec(),
            unavailable: self.document().unavailable().to_vec(),
            data_name: self.data_name.clone(),
            can_undo: self.cursor > 0,
            can_redo: self.cursor + 1 < self.versions.len(),
            modified: self.initial.as_ptr() != Arc::as_ptr(self.document()),
        }
    }
}

// Tickets are assigned by the host, independent of a caller's reusable
// task ID. Encode them as text for JS even above Number.MAX_SAFE_INTEGER.
fn next_ticket() -> Result<String, String> {
    use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
    static NEXT: AtomicU64 = AtomicU64::new(1);
    NEXT.try_update(Relaxed, Relaxed, |id| id.checked_add(1))
        .map(|n| n.to_string())
        .map_err(|_| "文档会话编号已用尽".into())
}

const STALE: &str = "游戏文档已关闭或被替换，请重新打开";

/// A companion is chosen through a native host prompt. Only the basename
/// is displayed, and no path or ambient access reaches a game plugin.
pub struct Companion {
    pub name: String,
    pub bytes: Vec<u8>,
}

#[derive(Debug, serde::Serialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
pub struct GameDocumentTicket {
    pub session: String,
    pub warnings: Vec<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub unavailable: Vec<metatorio_games::UnavailableCommand>,
    pub data_name: Option<String>,
    pub can_undo: bool,
    pub can_redo: bool,
    /// Relative to the original document. A download does not confirm a save.
    pub modified: bool,
}

/// A local UI may offer a folder instead of a prebuilt companion. The
/// application owns the picker. Its path never crosses the IPC boundary.
/// Both forms run on the same cancellable open task as in-memory documents.
/// None requests the selected reader's starter. Even an empty file is Some.
pub async fn open_local_game_document(
    destination: OpenIn<'_>,
    run_id: String,
    game: String,
    document: Option<String>,
    selection: String,
    directory: bool,
    pick: impl FnOnce(&str) -> Result<Option<std::path::PathBuf>, String> + Send + 'static,
) -> Result<Option<GameDocumentTicket>, String> {
    let import = if directory {
        let games = destination.state.games()?;
        let (Some(_), Some(import)) = (games.companion(&game)?, games.directory_import(&game)?)
        else {
            return Err(format!("游戏 {game} 不支持从本地目录导入"));
        };
        Some(import)
    } else {
        None
    };
    open_selected(
        destination,
        run_id,
        game,
        document,
        selection,
        move |label| {
            let label = import.map_or(label, |d| d.label());
            let Some(path) = pick(label)? else {
                return Ok(None);
            };
            // The native picker can remain open after the panel closes.
            // Skip potentially large reads if its task has already expired.
            metatorio_tasks::check_cancelled()?;
            let name = path
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_else(|| label.to_owned());
            if directory {
                return Ok(Some(Chosen::Directory { name, path }));
            }
            let bytes = std::fs::read(path).map_err(|e| format!("读取 {name} 失败：{e}"))?;
            Ok(Some(Chosen::File(Companion { name, bytes })))
        },
    )
    .await
}

/// The host supplies the picker, including cancellation (None). Never hold
/// an analysis or editor lock while prompting, reading or running plugins.
pub async fn open_game_document(
    destination: OpenIn<'_>,
    run_id: String,
    game: String,
    document: String,
    selection: String,
    pick: impl FnOnce(&str) -> Result<Option<Companion>, String> + Send + 'static,
) -> Result<Option<GameDocumentTicket>, String> {
    open_selected(
        destination,
        run_id,
        game,
        Some(document),
        selection,
        move |label| pick(label).map(|file| file.map(Chosen::File)),
    )
    .await
}

enum Chosen {
    File(Companion),
    Directory {
        name: String,
        path: std::path::PathBuf,
    },
}

async fn open_selected(
    destination: OpenIn<'_>,
    run_id: String,
    game: String,
    document: Option<String>,
    selection: String,
    pick: impl FnOnce(&str) -> Result<Option<Chosen>, String> + Send + 'static,
) -> Result<Option<GameDocumentTicket>, String> {
    let OpenIn {
        state,
        replace_panel,
    } = destination;
    let games = state.games()?;
    let data = games.companion(&game)?;
    let running = state.tasks.begin(&run_id)?;
    let base = if replace_panel {
        let mut jobs = state.documents()?;
        if running.token().is_cancelled() {
            return Err(STALE.into());
        }
        if let Some(previous) = jobs.opening.replace(running.token().clone()) {
            previous.cancel();
        }
        jobs.panel.as_ref().map(|g| g.ticket.clone())
    } else {
        None
    };
    let token = running.token().clone();
    let opened = running
        .compute(move || {
            let document = match document {
                Some(text) => text,
                None => games.example(&game, &selection)?,
            };
            let file = match data {
                Some(label) => match pick(label)? {
                    Some(file) => Some(file),
                    None => return Ok::<_, String>(None),
                },
                None => None,
            };
            if token.is_cancelled() {
                return Err(STALE.into());
            }
            let open = |data| {
                games.open(
                    &game,
                    Source {
                        document: &document,
                        data,
                    },
                    &selection,
                )
            };
            let (native, name) = match file {
                Some(Chosen::File(f)) => (open(Some(&f.bytes))?, Some(f.name)),
                Some(Chosen::Directory { name, path }) => (
                    games.open_directory(&game, &document, &path, &selection)?,
                    Some(name),
                ),
                None => (open(None)?, None),
            };
            Ok(Some((Arc::new(native), name)))
        })
        .await?;
    let Some((session, data_name)) = opened else {
        return Ok(None);
    };
    let mut jobs = state.documents()?;
    if running.token().is_cancelled()
        || (replace_panel && jobs.panel.as_ref().map(|g| &g.ticket) != base.as_ref())
    {
        return Err(STALE.into());
    }
    let live = OpenGame {
        ticket: next_ticket()?,
        data_name,
        initial: Arc::downgrade(&session),
        versions: VecDeque::from([session]),
        cursor: 0,
        review: None,
    };
    let receipt = live.receipt();
    let previous = if replace_panel {
        jobs.opening = None;
        jobs.panel.replace(live)
    } else {
        jobs.tabs.push(live);
        None
    };
    // A plugin may perform its own cleanup when its final reader is released.
    drop(jobs);
    drop(previous);
    Ok(Some(receipt))
}

fn current(state: &DocumentHost, id: &str) -> Result<Arc<Session>, String> {
    Ok(state.documents()?.current(id)?.document().clone())
}

/// A late close is idempotent and can never release a newer document.
pub fn close_game_document(state: &DocumentHost, session: &str) -> Result<(), String> {
    let removed = state.documents()?.remove(session);
    drop(removed);
    Ok(())
}

use metatorio_games::GameQuery;

/// Return text all the way through WebView. A JS JSON round-trip would
/// round large identifiers and long numeric tokens in third-party results.
pub async fn query_game_document(
    state: &DocumentHost,
    run_id: String,
    session: String,
    capability: Option<String>,
    provider: Option<String>,
    input: String,
) -> Result<GameQuery, String> {
    let running = state.tasks.begin(&run_id)?;
    let id = next_ticket()?;
    let (reader, previous) = {
        let mut documents = state.documents()?;
        let live = documents.current(&session)?;
        let previous = live.review.replace(Review {
            id: id.clone(),
            actions: HashMap::new(),
        });
        (live.document().clone(), previous)
    };
    // Destruction of a rejected native version may run plugin code.
    drop(previous);
    let (mut reply, proposed) = running
        .compute(move || reader.preview(capability.as_deref(), provider.as_deref(), &input))
        .await?;
    let actions = Review::prepare(&mut reply, proposed)?;
    let mut documents = state.documents()?;
    let live = documents.current(&session)?;
    running.check()?;
    let Some(pending) = live.review.as_mut().filter(|r| r.id == id) else {
        return Err("已有更新的请求，请使用最新预览".into());
    };
    pending.actions = actions;
    Ok(reply)
}

/// Returns the complete native file to the caller. No path or authority
/// to overwrite an imported file is given to the game or a webview.
pub async fn save_game_document(
    state: &DocumentHost,
    run_id: String,
    session: String,
) -> Result<SavedDocument, String> {
    let reader = current(state, &session)?;
    let copy = state
        .tasks
        .begin(&run_id)?
        .compute(move || reader.save())
        .await?;
    // Even if undo restored the same Arc, this reply would belong to
    // an expired publication. A save never displaces an interactive result.
    current(state, &session)?;
    Ok(copy)
}

#[derive(Debug, serde::Deserialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[serde(tag = "kind", rename_all = "kebab-case", deny_unknown_fields)]
pub enum GameDocumentEdit {
    Apply {
        capability: String,
        provider: Option<String>,
        input: String,
    },
    /// Choose one of the actions retained for the latest review.
    Adopt {
        id: String,
    },
    Undo {},
    Redo {},
}

enum Change {
    Edit(Option<Arc<Session>>),
    Undo,
    Redo,
}

/// No plugin code runs under the publication lock, including destruction
/// of snapshots retired when a new branch replaces a redo tail.
pub async fn edit_game_document(
    state: &DocumentHost,
    run_id: String,
    session: String,
    edit: GameDocumentEdit,
) -> Result<GameDocumentTicket, String> {
    let reader = current(state, &session)?;
    let running = state.tasks.begin(&run_id)?;
    let mut adopted = None;
    let change = match edit {
        GameDocumentEdit::Adopt { id } => {
            let action = state.documents()?.current(&session)?.action(&id)?.clone();
            adopted = Some(id);
            let next = match action {
                Action::Version(version) => Some(version),
                Action::Editor(edit) => running
                    .compute(move || {
                        reader.edited(&edit.capability, Some(&edit.provider), &edit.input)
                    })
                    .await?
                    .map(Arc::new),
            };
            Change::Edit(next)
        }
        GameDocumentEdit::Undo {} => Change::Undo,
        GameDocumentEdit::Redo {} => Change::Redo,
        GameDocumentEdit::Apply {
            capability,
            provider,
            input,
        } => {
            let result = running
                .compute(move || reader.edited(&capability, provider.as_deref(), &input))
                .await?;
            Change::Edit(result.map(Arc::new))
        }
    };
    let mut jobs = state.documents()?;
    if running.token().is_cancelled() {
        return Err("文档修改已取消".into());
    }
    let live = jobs.current(&session)?;
    // An editor may have run concurrently with a new preview on the same
    // unchanged document. Check the action again at publication, even on no-op.
    if let Some(id) = adopted {
        live.action(&id)?;
    }
    let mut retired = VecDeque::new();
    if !matches!(change, Change::Edit(None)) {
        let ticket = next_ticket()?;
        let append = match change {
            Change::Undo => {
                live.cursor = live.cursor.checked_sub(1).ok_or("没有可撤销的文档修改")?;
                None
            }
            Change::Redo => {
                if live.cursor + 1 >= live.versions.len() {
                    return Err("没有可重做的文档修改".into());
                }
                live.cursor += 1;
                None
            }
            Change::Edit(next) => next,
        };
        if let Some(document) = append {
            retired = live.versions.split_off(live.cursor + 1);
            live.versions.push_back(document);
            if live.versions.len() > MAX_VERSIONS {
                retired.push_back(live.versions.pop_front().unwrap());
            }
            live.cursor = live.versions.len() - 1;
        }
        live.ticket = ticket;
    }
    let reviewed = live.review.take();
    let reply = live.receipt();
    drop(jobs);
    drop(retired);
    drop(reviewed);
    Ok(reply)
}

#[cfg(test)]
mod tests;
