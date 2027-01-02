//! One workspace per host. Every successful open owns a tab until an explicit
//! close. A tab ID survives editing; its session stamp never does.
mod events;
pub use events::{Signal, Subscription, WorkspaceChange};
pub mod files;
pub mod jobs;
mod local;
mod sessions;
pub use local::{DocumentFile, DocumentSource, FileRead, GameDocumentMenu, game_document_menu};
use metatorio_games::{
    Document, GameQuery, Games, ReplacementCheck, SavedDocument, Session, Source,
};
use metatorio_tasks::Tasks;
pub use sessions::{Editor, TabId, TabStamp, TabStore, WorkspaceExit, WorkspaceTabs};
use std::{
    collections::{HashMap, VecDeque},
    sync::{Arc, MutexGuard},
};

pub struct DocumentHost {
    games: Result<Games, String>,
    tasks: Tasks,
    documents: Arc<Editor<Documents>>,
    editors: Vec<sessions::EditorSlot>,
    files: files::FileQueue,
    pub changes: Arc<Signal<WorkspaceChange>>,
}

#[derive(Default)]
struct Documents {
    tabs: Vec<OpenGame>,
}

impl Documents {
    fn current(&mut self, ticket: &str) -> Result<&mut OpenGame, String> {
        self.tabs
            .iter_mut()
            .find(|game| game.ticket.matches(ticket))
            .ok_or_else(|| STALE.into())
    }

    fn remove(&mut self, ticket: &str) -> Option<OpenGame> {
        let index = self
            .tabs
            .iter()
            .position(|game| game.ticket.matches(ticket))?;
        Some(self.tabs.remove(index))
    }
}

impl DocumentHost {
    pub fn new(games: Games) -> Self {
        Self::from_installation(Ok(games))
    }

    /// An installation failure is surfaced on access without disabling
    /// the host's other tools or silently selecting an empty registry.
    pub fn from_installation(games: Result<Games, String>) -> Self {
        Self::build(games, None, None)
    }

    /// An embedded editor can still save when optional game installation
    /// fails. Keep its native file protection even without a registered reader.
    pub fn for_editor<D: Document>(games: Result<Games, String>) -> Self {
        let extra = match &games {
            Ok(games) if games.contains_document::<D>() => None,
            _ => D::REPLACEMENT_CHECK,
        };
        Self::build(games, Some(D::GAME), extra)
    }

    fn build(
        games: Result<Games, String>,
        embedded: Option<&str>,
        extra: Option<ReplacementCheck>,
    ) -> Self {
        let mut editors: Vec<_> = games
            .iter()
            .flat_map(Games::ids)
            .map(sessions::EditorSlot::new)
            .collect();
        if let Some(game) = embedded
            && !editors.iter().any(|slot| slot.game == game)
        {
            editors.push(sessions::EditorSlot::new(game));
        }
        let checks = games
            .iter()
            .flat_map(Games::replacement_checks)
            .chain(extra);
        Self {
            files: files::FileQueue::with_checks(checks.collect()),
            games,
            tasks: Tasks::default(),
            documents: Arc::new(Editor::new(Documents::default(), Arc::default())),
            editors,
            changes: Default::default(),
        }
    }
    /// Editors that share a window share file ownership, regardless of
    /// which game or renderer owns the in-memory document.
    pub fn files(&self) -> &files::FileQueue {
        &self.files
    }

    pub fn games(&self) -> Result<Games, String> {
        self.games.clone()
    }

    /// Two views must share both the file queue and the open documents.
    pub fn same_instance(&self, other: &Self) -> bool {
        std::ptr::eq(self, other)
    }

    pub fn tasks(&self) -> &Tasks {
        &self.tasks
    }

    fn documents(&self) -> Result<MutexGuard<'_, Documents>, String> {
        self.documents.lock().map_err(str::to_owned)
    }
}

/// The last successfully published document. A pending import has a separate
/// cancellation key and never owns the previous reader or its ticket.
struct OpenGame {
    id: Publication,
    game: String,
    ticket: Publication,
    data_name: Option<String>,
    versions: VecDeque<Revision>,
    cursor: usize,
    saved: Option<Publication>,
    file: Option<files::Binding>,
    review: Option<Review>,
    /// Retain only the displayed controls, independently of the latest solve.
    sheet: Option<Arc<metatorio_games::worksheet::Worksheet>>,
}

/// Each tab shows a single interactive result. Reserve its identity at
/// request time, before any work begins. Reusable task names are not IDs.
struct Review {
    id: Publication,
    actions: HashMap<String, Action>,
}

#[derive(Clone)]
enum Action {
    Version(Arc<Session>, &'static str),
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
            let id = Publication::issue()?.wire();
            actions.insert(
                id.clone(),
                Action::Version(Arc::new(version.next), version.label),
            );
            reply.actions.push(metatorio_games::PreparedEdit {
                id,
                label: version.label.into(),
                capability: version.capability.into(),
                provider: version.provider,
            });
        }
        if let Some(view) = &mut reply.view {
            for edit in view.edits.drain(..) {
                let id = Publication::issue()?.wire();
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

// Record which publication created each snapshot. Undo can revisit the
// saved state but must never restore authority to an old query or writer.
struct Revision {
    created: Publication,
    label: String,
    document: Arc<Session>,
}

const MAX_VERSIONS: usize = 128;

impl OpenGame {
    fn action(&self, id: &str) -> Result<&Action, String> {
        self.review
            .as_ref()
            .and_then(|r| r.actions.get(id))
            .ok_or_else(|| "预览已失效，请重新运行".to_string())
    }

    fn revision(&self) -> &Revision {
        &self.versions[self.cursor]
    }

    fn document(&self) -> &Arc<Session> {
        &self.revision().document
    }

    fn receipt(&self) -> GameDocumentTicket {
        let file = self.file.as_ref().map(files::Binding::info);
        GameDocumentTicket {
            id: self.id.wire(),
            game: self.game.clone(),
            title: file
                .as_ref()
                .map(|f| f.name.clone())
                .unwrap_or_else(|| self.game.clone()),
            session: self.ticket.wire(),
            file,
            warnings: self.document().warnings().to_vec(),
            unavailable: self.document().unavailable().to_vec(),
            data_name: self.data_name.clone(),
            undo: (self.cursor > 0).then(|| self.revision().label.clone()),
            redo: self.versions.get(self.cursor + 1).map(|r| r.label.clone()),
            modified: Some(self.revision().created) != self.saved,
        }
    }
}

// The opaque string exists only at API boundaries. A run name can be
// recycled and JS cannot losslessly represent every u64 as a number.
#[derive(Clone, Copy, PartialEq, Eq)]
struct Publication(u64);
impl Publication {
    fn issue() -> Result<Self, String> {
        use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
        static NEXT: AtomicU64 = AtomicU64::new(1);
        NEXT.try_update(Relaxed, Relaxed, |id| id.checked_add(1))
            .map(Self)
            .map_err(|_| "文档会话编号已用尽".into())
    }
    fn wire(self) -> String {
        self.0.to_string()
    }
    fn matches(self, wire: &str) -> bool {
        matches!(wire.as_bytes().first(), Some(b'1'..=b'9')) && wire.parse() == Ok(self.0)
    }
}

const STALE: &str = "游戏文档已关闭或被替换，请重新打开";

/// A companion is chosen through a native host prompt. Only the basename
/// is displayed, and no path or ambient access reaches a game plugin.
pub struct Companion {
    pub name: String,
    pub bytes: Vec<u8>,
}

#[derive(Debug, Clone, serde::Serialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
pub struct GameDocumentTicket {
    /// Stable for this open tab. A session is specific to a revision.
    pub id: String,
    pub game: String,
    pub title: String,
    pub session: String,
    /// Only host-chosen documents have an original. Paths stay in the host.
    pub file: Option<DocumentFile>,
    pub warnings: Vec<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub unavailable: Vec<metatorio_games::UnavailableCommand>,
    pub data_name: Option<String>,
    /// The action to show in each direction. None means unavailable.
    pub undo: Option<String>,
    pub redo: Option<String>,
    /// Relative to the last successful write or open. A download does not confirm a save.
    pub modified: bool,
}

/// A local UI may offer a folder instead of a prebuilt companion. The
/// application owns the picker. Its path never crosses the IPC boundary.
/// Both forms run on the same cancellable open task as in-memory documents.
/// Choosing a file, importing a copy and creating a starter are distinct.
pub async fn open_local_game_document(
    destination: &DocumentHost,
    run_id: String,
    game: String,
    document: DocumentSource<std::path::PathBuf>,
    selection: String,
    directory: bool,
    pick: impl FnOnce(&str) -> Result<Option<std::path::PathBuf>, String> + Send + 'static,
) -> Result<Option<GameDocumentTicket>, String> {
    let import = if directory {
        let games = destination.games()?;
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
            // A picker can outlive its task.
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
    destination: &DocumentHost,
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
        DocumentSource::Text(document),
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
    destination: &DocumentHost,
    run_id: String,
    game: String,
    document: DocumentSource<std::path::PathBuf>,
    selection: String,
    pick: impl FnOnce(&str) -> Result<Option<Chosen>, String> + Send + 'static,
) -> Result<Option<GameDocumentTicket>, String> {
    let state = destination;
    let games = state.games()?;
    if state.mounted(&game) {
        return Err(format!("请在已挂载的 {game} 编辑器中打开此文档"));
    }
    let game_id = game.clone();
    let data = games.companion(&game)?;
    let running = state.tasks.begin(&run_id)?;
    // No file lock is held across a dialog, catalog installation or plugin.
    let (document, binding) = match document {
        DocumentSource::File { file, version } => {
            let (text, binding) = local::read(state, file, version, &running).await?;
            (Some(text), Some(binding))
        }
        DocumentSource::Text(text) => (Some(text), None),
        DocumentSource::Starter => (None, None),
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
    // Registration and first publication share this short critical section.
    // An importer may have been waiting for the user's data picker.
    if running.token().is_cancelled() || state.mounted(&game_id) {
        return Err(STALE.into());
    }
    let ticket = Publication::issue()?;
    let live = OpenGame {
        id: ticket,
        game: game_id,
        ticket,
        data_name,
        saved: Some(ticket),
        file: binding.map(|file| file.opened(&session)),
        versions: VecDeque::from([Revision {
            created: ticket,
            label: String::new(),
            document: session,
        }]),
        cursor: 0,
        review: None,
        sheet: None,
    };
    let receipt = live.receipt();
    jobs.tabs.push(live);
    drop(jobs);
    state.changed(&receipt.game, None);
    Ok(Some(receipt))
}

fn current(state: &DocumentHost, id: &str) -> Result<Arc<Session>, String> {
    Ok(state.documents()?.current(id)?.document().clone())
}

/// Preserve integer identifiers and long numeric tokens across the WebView.
pub async fn query_game_document(
    state: &DocumentHost,
    run_id: String,
    session: String,
    capability: Option<String>,
    provider: Option<String>,
    input: String,
) -> Result<GameQuery, String> {
    let running = state.tasks.begin(&run_id)?;
    let id = Publication::issue()?;
    let (reader, previous) = {
        let mut documents = state.documents()?;
        let live = documents.current(&session)?;
        let previous = live.review.replace(Review {
            id,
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
    if let Some(sheet) = &reply.worksheet {
        let previous = live.sheet.replace(sheet.clone());
        drop(documents);
        drop(previous);
    }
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
    // Even if undo restored the same document, this reply would belong to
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
    Edit(Option<Arc<Session>>, String),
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
            match action {
                Action::Version(version, label) => Change::Edit(Some(version), label.into()),
                Action::Editor(edit) => {
                    running
                        .compute(move || {
                            let next = reader.edited(
                                &edit.capability,
                                Some(&edit.provider),
                                &edit.input,
                            )?;
                            Ok::<_, String>(Change::Edit(next.map(Arc::new), edit.label.clone()))
                        })
                        .await?
                }
            }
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
            Change::Edit(result.map(Arc::new), "修改文档".into())
        }
    };
    let (reply, autosave) = {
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
        if !matches!(change, Change::Edit(None, _)) {
            let ticket = Publication::issue()?;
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
                Change::Edit(next, label) => next.map(|doc| (doc, label)),
            };
            if let Some((document, label)) = append {
                retired = live.versions.split_off(live.cursor + 1);
                live.versions.push_back(Revision {
                    created: ticket,
                    label,
                    document,
                });
                if live.versions.len() > MAX_VERSIONS {
                    retired.push_back(live.versions.pop_front().unwrap());
                }
                live.cursor = live.versions.len() - 1;
            }
            live.ticket = ticket;
        }
        let previous = live.sheet.take();
        let reviewed = live.review.take();
        let autosave = !live.ticket.matches(&session)
            && live.file.as_ref().is_some_and(files::Binding::linked);
        let reply = live.receipt();
        drop(jobs);
        drop(retired);
        drop(reviewed);
        drop(previous);
        (reply, autosave)
    };
    if reply.session != session {
        state.changed(&reply.game, None);
    }
    if autosave {
        // The edit has committed. A disk conflict belongs to the live
        // binding. Return it with the publication, including any Save As
        // that already covered this edit. Never resurrect a closed tab.
        state
            .persist_tab(reply.stamp(), None, false)
            .await
            .or_else(|error| {
                let live = state.documents()?.current(&reply.session)?.receipt();
                if !live.modified || live.file.as_ref().is_some_and(|f| f.error.is_some()) {
                    Ok(live)
                } else {
                    Err(error)
                }
            })
    } else {
        Ok(reply)
    }
}

#[cfg(test)]
mod tests;
