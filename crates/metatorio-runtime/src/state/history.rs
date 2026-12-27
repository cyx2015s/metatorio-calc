//! An immutable snapshot at the cursor, with reversible adjacent row
//! replacements on either side. Structural changes are full checkpoints.
//! A row always points *toward* the cursor. Traversal swaps its payload
//! with the current row and reverses the direction in the same operation.
use super::{AppDocument, row::Row};
use std::sync::{Arc, Weak};

#[derive(Debug, Clone, PartialEq)]
struct Snapshot {
    contents: Contents,
    label: &'static str,
    revision: Option<u64>,
}

#[derive(Debug, Clone, PartialEq)]
enum Contents {
    Full(Arc<AppDocument>),
    Row(Box<Replacement>),
}

#[derive(Debug, Clone)]
struct Replacement {
    row: Row,
    // Keep identity when a native reader still owns this snapshot,
    // without retaining the whole document ourselves.
    view: Weak<AppDocument>,
}

impl PartialEq for Replacement {
    fn eq(&self, other: &Self) -> bool {
        self.row == other.row
    }
}

impl Replacement {
    fn exchange(&mut self, current: &mut Arc<AppDocument>, spare: &mut Option<Box<Previous>>) {
        // A render thread can keep the last frame across a commit. Try the
        // exact target first, then recycle the released frame one step behind.
        let pinned = self.view.upgrade();
        let previous = spare.take();
        self.view = Weak::new();
        if Arc::strong_count(current) == 1 {
            if let Some(target) = pinned {
                self.row = self.row.read(current);
                *current = target;
            } else {
                self.row.swap(Arc::make_mut(current));
            }
            return;
        }
        let forward = self.row.clone();
        let next = if let Some(target) = pinned {
            self.row = self.row.read(current);
            target
        } else {
            let mut recycled = match previous {
                Some(mut frame) if Arc::strong_count(&frame.doc) == 1 => {
                    frame.forward.swap(Arc::make_mut(&mut frame.doc));
                    frame.doc
                }
                _ => Arc::new((**current).clone()),
            };
            self.row.swap(Arc::make_mut(&mut recycled));
            recycled
        };
        self.view = Arc::downgrade(current);
        *spare = Some(Box::new(Previous {
            doc: std::mem::replace(current, next),
            forward,
        }));
    }
}

// A cache for a reader one frame behind. Its forward replacement always
// leads to the current document. Never replay it across a checkpoint.
#[derive(Debug)]
struct Previous {
    doc: Arc<AppDocument>,
    forward: Row,
}

#[derive(Debug)]
pub(super) struct History {
    snapshots: Vec<Snapshot>,
    cursor: usize,
    previous: Option<Box<Previous>>,
}

impl Clone for History {
    fn clone(&self) -> Self {
        Self {
            snapshots: self.snapshots.clone(),
            cursor: self.cursor,
            previous: None,
        }
    }
}

impl PartialEq for History {
    fn eq(&self, other: &Self) -> bool {
        self.cursor == other.cursor && self.snapshots == other.snapshots
    }
}

pub(super) enum Change {
    Full(Arc<AppDocument>),
    Row(Row),
}
impl History {
    const CAPACITY: usize = 128;

    pub(super) fn new(doc: AppDocument) -> Self {
        Self {
            snapshots: vec![Snapshot {
                contents: Contents::Full(Arc::new(doc)),
                label: "初始状态",
                revision: Some(0),
            }],
            cursor: 0,
            previous: None,
        }
    }

    fn current_arc(&self) -> &Arc<AppDocument> {
        match &self.snapshots[self.cursor].contents {
            Contents::Full(doc) => doc,
            Contents::Row(_) => unreachable!("the history cursor always holds a full document"),
        }
    }

    /// Activate opaque options only when an embedding host supplies its
    /// inspector set. A pinned older view may carry unbound values: never
    /// reuse it across this boundary. Row deltas contain no settings.
    pub(super) fn bind_inspectors(
        &mut self,
        registry: &crate::settings::InspectionRegistry,
    ) -> Result<bool, crate::RuntimeError> {
        let mut staged = Vec::new();
        let mut normalized = false;
        for (index, snapshot) in self.snapshots.iter().enumerate() {
            let Contents::Full(doc) = &snapshot.contents else {
                continue;
            };
            if doc.required_schema_version() < crate::document::INSPECTION_SETTINGS_SCHEMA_VERSION {
                continue;
            }
            let mut next = (**doc).clone();
            for project in &mut next.projects {
                registry.bind_project(project)?;
            }
            normalized |= doc.as_ref() != &next;
            staged.push((index, Arc::new(next)));
        }
        for (index, doc) in staged {
            self.snapshots[index].contents = Contents::Full(doc);
        }
        self.previous = None;
        for s in &mut self.snapshots {
            if let Contents::Row(r) = &mut s.contents {
                r.view = Weak::new();
            }
        }
        Ok(normalized)
    }

    // A reader pinned before binding cannot apply a row delta across
    // normalized inspector JSON, even when the cursor is currently elsewhere.
    pub(super) fn republish(&mut self, revision: u64) {
        for snapshot in &mut self.snapshots {
            snapshot.revision = None;
        }
        self.snapshots[self.cursor].revision = Some(revision);
    }

    pub(super) fn current(&self) -> &AppDocument {
        self.current_arc()
    }
    pub(super) fn shared(&self) -> Arc<AppDocument> {
        self.current_arc().clone()
    }

    pub(super) fn can_undo(&self) -> bool {
        self.cursor > 0
    }
    pub(super) fn can_redo(&self) -> bool {
        self.cursor + 1 < self.snapshots.len()
    }
    pub(super) fn undo_label(&self) -> Option<&str> {
        self.can_undo().then(|| self.snapshots[self.cursor].label)
    }
    pub(super) fn redo_label(&self) -> Option<&str> {
        self.can_redo()
            .then(|| self.snapshots[self.cursor + 1].label)
    }

    /// Rows spanning several commits can be combined only when *all*
    /// intermediate steps address this same site. Otherwise request Full.
    pub(super) fn updated_row(&self, base: u64) -> Option<Row> {
        let at = self
            .snapshots
            .iter()
            .position(|s| s.revision == Some(base))?;
        let row = match &self.snapshots[at].contents {
            Contents::Full(doc) => return Row::between(doc, self.current()),
            Contents::Row(r) => &r.row,
        };
        let range = if at < self.cursor {
            at..self.cursor
        } else {
            self.cursor + 1..at + 1
        };
        self.snapshots[range]
            .iter()
            .all(|s| {
                matches!(&s.contents,
                    Contents::Row(change) if row.same_position(&change.row)
                )
            })
            .then(|| row.read(self.current()))
    }

    pub(super) fn record(&mut self, change: Change, label: &'static str, revision: u64) {
        if let Change::Full(doc) = &change
            && self.current() == doc.as_ref()
        {
            self.snapshots[self.cursor].revision = Some(revision);
            return;
        }
        self.snapshots.truncate(self.cursor + 1);
        let contents = match change {
            Change::Row(row) => {
                let mut replacement = Box::new(Replacement {
                    row,
                    view: Weak::new(),
                });
                let slot = &mut self.snapshots[self.cursor].contents;
                let Contents::Full(current) = slot else {
                    unreachable!()
                };
                replacement.exchange(current, &mut self.previous);
                std::mem::replace(slot, Contents::Row(replacement))
            }
            Change::Full(doc) => {
                self.previous = None;
                Contents::Full(doc)
            }
        };
        self.snapshots.push(Snapshot {
            contents,
            label,
            revision: Some(revision),
        });
        if self.snapshots.len() > Self::CAPACITY {
            self.snapshots.remove(0);
        }
        self.cursor = self.snapshots.len() - 1;
    }

    pub(super) fn adjacent_row(&self, redo: bool) -> Option<&Row> {
        match &self.snapshots[if redo {
            self.cursor + 1
        } else {
            self.cursor - 1
        }]
        .contents
        {
            Contents::Row(delta) => Some(&delta.row),
            Contents::Full(_) => None,
        }
    }

    /// Move one step. Revision and label belong to the slot, independently
    /// of its current storage representation.
    pub(super) fn step(&mut self, redo: bool, revision: u64) {
        let to = if redo {
            self.cursor + 1
        } else {
            self.cursor - 1
        };
        let [from, dest] = self
            .snapshots
            .get_disjoint_mut([self.cursor, to])
            .expect("adjacent history slots");
        if let Contents::Row(delta) = &mut dest.contents {
            let Contents::Full(current) = &mut from.contents else {
                unreachable!()
            };
            delta.exchange(current, &mut self.previous);
            std::mem::swap(&mut from.contents, &mut dest.contents);
        } else {
            self.previous = None;
        }
        self.cursor = to;
        dest.revision = Some(revision);
    }
}
