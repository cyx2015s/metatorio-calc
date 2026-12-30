//! A checkpoint is an immutable CECS World. A cursor move restores the
//! checkpoint's content and advances session-local lifetimes and stamps.
//! The document delta is only a hint for IPC, never undo data.
use super::*;
use crate::settings::InspectionRegistry;

pub(super) const CAPACITY: usize = 128;

/// Only a session component edit can be omitted from the file projection.
/// An unclassified change must keep the full-document fallback.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Delta {
    Full,
    Session,
    Row(row::Address),
}

#[derive(Clone, Debug, PartialEq)]
struct Frame<W = DocumentWorld> {
    world: W,
    label: &'static str,
    /// The edit which produced this content, constant across replays.
    authored: u64,
    /// The last revision at which a reader could have observed this state.
    published: Option<u64>,
    /// An override when derived invalidations also stamped unedited peers.
    focus: Option<HistoryFocus>,
    delta: Delta,
    /// Only projects absent after crossing this edge. Reopening consumes
    /// these IDs. This never restores file paths, versions or entity handles.
    clean_on_return: BTreeSet<ProjectId>,
}

pub(super) struct Step<'a> {
    pub world: DocumentWorld,
    pub focus: Option<HistoryFocus>,
    pub row: Option<row::Address>,
    pub clean_on_return: &'a mut BTreeSet<ProjectId>,
}

#[derive(Clone, Debug)]
pub(super) struct History {
    frames: Vec<Frame>,
    cursor: usize,
    replay: metatorio_ecs::Replay,
}

/// Replay acceleration does not affect history. Preserve every authored
/// frame including the redo tail and IPC delta metadata, without pinning
/// the actual component values.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct HistoryId {
    frames: Vec<Frame<world::DocumentId>>,
    cursor: usize,
}

impl History {
    pub(super) fn snapshot_id(&self) -> HistoryId {
        let frames = self
            .frames
            .iter()
            .map(|frame| {
                let Frame {
                    world,
                    label,
                    authored,
                    published,
                    focus,
                    delta,
                    clean_on_return,
                } = frame;
                Frame {
                    world: world.snapshot_id(),
                    label,
                    authored: *authored,
                    published: *published,
                    focus: *focus,
                    delta: *delta,
                    clean_on_return: clean_on_return.clone(),
                }
            })
            .collect();
        HistoryId {
            frames,
            cursor: self.cursor,
        }
    }

    pub(super) fn new(world: &DocumentWorld) -> Self {
        Self::at(world, 0)
    }

    pub(super) fn at(world: &DocumentWorld, revision: u64) -> Self {
        Self {
            frames: vec![Frame {
                world: world.clone(),
                label: "",
                authored: revision,
                published: Some(revision),
                focus: None,
                delta: Delta::Full,
                clean_on_return: BTreeSet::new(),
            }],
            cursor: 0,
            replay: DocumentWorld::replay(),
        }
    }

    pub(super) fn can_undo(&self) -> bool {
        self.cursor > 0
    }
    pub(super) fn can_redo(&self) -> bool {
        self.cursor + 1 < self.frames.len()
    }
    pub(super) fn undo_label(&self) -> Option<&str> {
        self.can_undo().then(|| self.frames[self.cursor].label)
    }
    pub(super) fn redo_label(&self) -> Option<&str> {
        self.frames.get(self.cursor + 1).map(|s| s.label)
    }

    /// Only a still-published checkpoint can authorize a delta. Undo
    /// walks the same edges in reverse, then reads the live row.
    pub(super) fn delta_since(&self, base: u64) -> Delta {
        let Some(at) = self.frames.iter().position(|s| s.published == Some(base)) else {
            return Delta::Full;
        };
        let (lo, hi) = (at.min(self.cursor), at.max(self.cursor));
        let mut edits = self.frames[lo + 1..=hi]
            .iter()
            .map(|s| s.delta)
            .filter(|d| *d != Delta::Session);
        let first = edits.next().unwrap_or(Delta::Session);
        // A reorder or insertion can change the meaning of a position.
        // On mixed addresses only the whole shared table is safe to replace.
        edits
            .try_fold(first, |previous, next| {
                if previous == next {
                    return Some(previous);
                }
                let (Delta::Row((p, s, a)), Delta::Row((q, t, b))) = (previous, next) else {
                    return None;
                };
                let table = a.table()?;
                (p == q && s == t && Some(table) == b.table()).then_some(Delta::Row((
                    p,
                    s,
                    row::Row::Table(table),
                )))
            })
            .unwrap_or(Delta::Full)
    }

    pub(super) fn record(
        &mut self,
        world: &DocumentWorld,
        delta: Delta,
        focus: Option<HistoryFocus>,
        label: &'static str,
        revision: u64,
        clean_closed: Option<ProjectId>,
    ) {
        self.frames.truncate(self.cursor + 1);
        self.frames.push(Frame {
            world: world.clone(),
            authored: revision,
            published: Some(revision),
            delta,
            clean_on_return: clean_closed.into_iter().collect(),
            focus,
            label,
        });
        if self.frames.len() > CAPACITY {
            self.frames.remove(0);
        }
        self.cursor = self.frames.len() - 1;
    }

    /// A registry can activate opaque JSON in a frame that isn't at the
    /// cursor. Work on CoW copies until every frame has validated.
    pub(super) fn bind_inspectors(
        &mut self,
        registry: Arc<InspectionRegistry>,
    ) -> Result<bool, RuntimeError> {
        let mut normalized = false;
        for frame in &mut self.frames {
            normalized |= frame.world.attach_inspectors(registry.clone())?;
        }
        Ok(normalized)
    }
    pub(super) fn republish(&mut self, revision: u64) {
        for frame in &mut self.frames {
            frame.published = None;
        }
        self.frames[self.cursor].published = Some(revision);
    }

    pub(super) fn mark_unsaved(&mut self, project: ProjectId) {
        // A closed project may return through undo, an import through redo.
        for frame in &mut self.frames {
            if frame.clean_on_return.remove(&project) {
                break;
            }
        }
    }

    pub(super) fn step(&mut self, live: &DocumentWorld, redo: bool, revision: u64) -> Step<'_> {
        let later = self.cursor + usize::from(redo);
        let next = if redo { later } else { later - 1 };
        let after = &self.frames[later];
        let before = &self.frames[later - 1];
        let revived = self.frames[next].world.restore(
            live,
            &self.frames[self.cursor].world,
            &mut self.replay,
            redo,
            after.authored,
            revision,
        );
        // A session-only annotation has no document destination. In contrast,
        // closing a project keeps its ID even when it is no longer present.
        let focus = after.focus.or_else(|| {
            if after.delta == Delta::Session {
                None
            } else {
                after.world.focus(&before.world, after.authored)
            }
        });
        let row = match after.delta {
            Delta::Row(key) => Some(key),
            Delta::Session | Delta::Full => None,
        };
        self.cursor = next;
        self.frames[next].published = Some(revision);
        Step {
            world: revived,
            focus,
            row,
            clean_on_return: &mut self.frames[later].clean_on_return,
        }
    }
}
