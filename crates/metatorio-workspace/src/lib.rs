//! One workspace per host. Every successful open owns a tab until an explicit
//! close. A tab ID survives editing; its session stamp never does.
mod events;
pub use events::{Signal, Subscription, WorkspaceChange};
pub mod files;
pub mod jobs;
mod sessions;
use metatorio_games::{Document, Games, ReplacementCheck};
use metatorio_tasks::Tasks;
pub use sessions::{Editor, TabId, TabStamp, TabStore, WorkspaceExit, WorkspaceTabs};
use std::sync::{Arc, atomic::AtomicBool};

pub struct DocumentHost {
    games: Result<Games, String>,
    tasks: Tasks,
    closing: Arc<AtomicBool>,
    editors: Vec<sessions::EditorSlot>,
    files: files::FileQueue,
    pub changes: Arc<Signal<WorkspaceChange>>,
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
            closing: Arc::default(),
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
}

const STALE: &str = "文档已关闭或被替换，请重新打开";

#[derive(Debug, Clone, serde::Serialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
pub struct DocumentTab {
    /// Stable for this open tab. A session is specific to a revision.
    pub id: String,
    pub game: String,
    pub title: String,
    pub session: String,
    /// Only host-chosen documents have an original. Paths stay in the host.
    pub file: Option<DocumentFile>,
    /// The action to show in each direction. None means unavailable.
    pub undo: Option<String>,
    pub redo: Option<String>,
    /// Relative to the last successful write or open. A detached copy does not confirm a save.
    pub modified: bool,
}

#[derive(Debug, Clone, serde::Serialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
pub struct DocumentFile {
    /// Session-local identity. A Save As can change it without an edit.
    pub binding: String,
    /// Display only. A basename is never used to authorize the next write.
    pub name: String,
    pub protected: bool,
    /// The in-memory edit succeeded but the file could not be updated.
    pub error: Option<String>,
}
