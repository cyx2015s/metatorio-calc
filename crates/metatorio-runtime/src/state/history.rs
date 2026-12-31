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

/// An ordinary change, a project-local inverse, or one indivisible operation
/// on several documents. Workspace membership never edits an open document.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum Effect {
    Workspace,
    Edit(ProjectId),
    Replay(ProjectId, HistoryAction),
    Joint,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Entry {
    pub label: &'static str,
    pub focus: Option<HistoryFocus>,
    pub delta: Delta,
    pub effect: Effect,
}

#[derive(Clone, Debug, PartialEq)]
struct Frame<W = DocumentWorld> {
    world: W,
    entry: Entry,
    /// The edit which produced this content, constant across replays.
    authored: u64,
    /// The last revision at which a reader could have observed this state.
    published: Option<u64>,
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

#[derive(Default)]
struct Actions {
    undo: Vec<usize>,
    redo: Vec<usize>,
}

impl History {
    pub(super) fn snapshot_id(&self) -> HistoryId {
        let frames = self
            .frames
            .iter()
            .map(|frame| Frame {
                world: frame.world.snapshot_id(),
                entry: frame.entry,
                authored: frame.authored,
                published: frame.published,
                clean_on_return: frame.clean_on_return.clone(),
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
                authored: revision,
                published: Some(revision),
                entry: Entry {
                    label: "",
                    focus: None,
                    delta: Delta::Full,
                    effect: Effect::Workspace,
                },
                clean_on_return: BTreeSet::new(),
            }],
            cursor: 0,
            replay: DocumentWorld::replay(),
        }
    }

    /// Indices point to real adjacent World snapshots, including inverses.
    /// A second undo never needs the original entity handles. Replaying an
    /// undo restores its own preceding snapshot even after older frames expire.
    fn actions(&self) -> HashMap<ProjectId, Actions> {
        let mut projects = HashMap::<ProjectId, Actions>::new();
        for (i, frame) in self.frames.iter().enumerate().take(self.cursor + 1).skip(1) {
            match frame.entry.effect {
                Effect::Workspace => {}
                Effect::Joint => projects.clear(),
                Effect::Edit(project) => {
                    let actions = projects.entry(project).or_default();
                    actions.undo.push(i);
                    actions.redo.clear();
                }
                Effect::Replay(project, direction) => {
                    let actions = projects.entry(project).or_default();
                    let (pop, push) = match direction {
                        HistoryAction::Undo => (&mut actions.undo, &mut actions.redo),
                        HistoryAction::Redo => (&mut actions.redo, &mut actions.undo),
                    };
                    pop.pop();
                    push.push(i);
                }
            }
        }
        projects
    }

    pub(super) fn status(&self, live: &DocumentWorld) -> HistoryStatus {
        let label = |i: &usize| self.frames[*i].entry.label.to_owned();
        let mut available = self.actions();
        let projects = live
            .project_ids()
            .filter_map(|id| available.remove(&id).map(|a| (id, a)))
            .map(|(id, actions)| {
                (
                    id,
                    HistoryActions {
                        undo: actions.undo.last().map(label),
                        redo: actions.redo.last().map(label),
                    },
                )
            })
            .collect();
        let name = |frame: &Frame| match frame.entry.effect {
            Effect::Replay(_, HistoryAction::Undo) => format!("撤销「{}」", frame.entry.label),
            Effect::Replay(_, HistoryAction::Redo) => format!("重做「{}」", frame.entry.label),
            _ => frame.entry.label.to_owned(),
        };
        HistoryStatus {
            workspace: HistoryActions {
                undo: (self.cursor > 0).then(|| name(&self.frames[self.cursor])),
                redo: self.frames.get(self.cursor + 1).map(name),
            },
            projects,
            focus: None,
        }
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
            .map(|s| s.entry.delta)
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
        revision: u64,
        entry: Entry,
        clean_closed: Option<ProjectId>,
    ) {
        self.frames.truncate(self.cursor + 1);
        self.frames.push(Frame {
            world: world.clone(),
            authored: revision,
            published: Some(revision),
            entry,
            clean_on_return: clean_closed.into_iter().collect(),
        });
        // A full run of project undos needs room for its inverse edges.
        // Ordinary edits retain the original bound; replay cannot grow forever.
        if self.frames.len() > CAPACITY {
            let oldest_edit = self
                .frames
                .iter()
                .enumerate()
                .skip(1)
                .rev()
                .filter(|(_, f)| !matches!(f.entry.effect, Effect::Replay(..)))
                .nth(CAPACITY - 1)
                .map_or(0, |(i, _)| i);
            let drop = oldest_edit.max(self.frames.len().saturating_sub(2 * CAPACITY - 1));
            self.frames.drain(..drop);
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

    fn entry_at(&self, i: usize) -> Entry {
        let frame = &self.frames[i];
        let mut entry = frame.entry;
        if entry.focus.is_none() && entry.delta != Delta::Session {
            entry.focus = frame.world.focus(&self.frames[i - 1].world, frame.authored);
        }
        entry
    }

    pub(super) fn step(
        &mut self,
        live: &DocumentWorld,
        project: Option<ProjectId>,
        action: HistoryAction,
        revision: u64,
    ) -> Result<Option<Step<'_>>, RuntimeError> {
        let redo = action == HistoryAction::Redo;
        let (world, entry, edge) = if let Some(p) = project {
            live.owner(p, None)?;
            let Some(i) = self
                .actions()
                .get(&p)
                .and_then(|a| if redo { a.redo.last() } else { a.undo.last() })
                .copied()
            else {
                return Ok(None);
            };
            let after = &self.frames[i];
            let before = &self.frames[i - 1];
            let mut entry = self.entry_at(i);
            entry.effect = Effect::Replay(p, action);
            // Only this project's state matches the source checkpoint.
            // A replay is itself a reversible change on the workspace timeline.
            let world = if i == self.cursor {
                before.world.restore(
                    live,
                    &after.world,
                    &mut self.replay,
                    false,
                    after.authored,
                    revision,
                )
            } else {
                before
                    .world
                    .restore_project(live, &after.world, p, after.authored, revision)?
            };
            self.record(&world, revision, entry, None);
            (world, entry, self.cursor)
        } else {
            let later = self.cursor + usize::from(redo);
            if later == 0 || later >= self.frames.len() {
                return Ok(None);
            }
            let next = if redo { later } else { later - 1 };
            let entry = self.entry_at(later);
            let world = self.frames[next].world.restore(
                live,
                &self.frames[self.cursor].world,
                &mut self.replay,
                redo,
                self.frames[later].authored,
                revision,
            );
            self.cursor = next;
            self.frames[next].published = Some(revision);
            (world, entry, later)
        };
        let row = match entry.delta {
            Delta::Row(key) => Some(key),
            Delta::Session | Delta::Full => None,
        };
        Ok(Some(Step {
            world,
            focus: entry.focus,
            row,
            clean_on_return: &mut self.frames[edge].clean_on_return,
        }))
    }
}
