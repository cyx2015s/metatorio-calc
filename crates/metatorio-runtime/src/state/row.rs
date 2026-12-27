//! Exact one-row replacements, shared by undo and document synchronization.
//! Parent equality is exhaustive. The row positions are valid only between
//! these two adjacent states with identical parent and stable row IDs.
use super::{AnalysisScope, AppDocument, HistoryFocus, MechanicId, ProjectId, sync};
use crate::{MechanicEntry, UniverseMechanicEntry};
use std::mem::swap;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Position {
    pub(super) project: usize,
    pub(super) scope: usize,
    pub(super) index: usize,
}

#[derive(Clone, Debug, PartialEq)]
pub(super) enum Row {
    Factory(Position, MechanicEntry),
    Universe(Position, UniverseMechanicEntry),
}

fn changed<'a, T: PartialEq>(a: &'a [T], b: &'a [T]) -> Option<(usize, &'a T, &'a T)> {
    if a.len() != b.len() {
        return None;
    }
    let i = a.iter().zip(b).position(|(x, y)| x != y)?;
    (a[i + 1..] == b[i + 1..]).then(|| (i, &a[i], &b[i]))
}

impl Row {
    pub(super) fn between(a: &AppDocument, b: &AppDocument) -> Option<Self> {
        if !sync::same_document(a, b) {
            return None;
        }
        let (project, p, q) = changed(&a.projects, &b.projects)?;
        if !sync::same_project(p, q) {
            return None;
        }
        if p.universes == q.universes {
            let (scope, old, new) = changed(&p.factories, &q.factories)?;
            if !sync::same_factory(old, new) {
                return None;
            }
            let (index, prev, next) = changed(&old.mechanics, &new.mechanics)?;
            (prev.id == next.id).then(|| {
                Self::Factory(
                    Position {
                        project,
                        scope,
                        index,
                    },
                    next.clone(),
                )
            })
        } else if p.factories == q.factories {
            let (scope, old, new) = changed(&p.universes, &q.universes)?;
            if !sync::same_universe(old, new) {
                return None;
            }
            let (index, prev, next) = changed(&old.mechanics, &new.mechanics)?;
            (prev.id == next.id).then(|| {
                Self::Universe(
                    Position {
                        project,
                        scope,
                        index,
                    },
                    next.clone(),
                )
            })
        } else {
            None
        }
    }

    pub(super) fn same_position(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Factory(a, _), Self::Factory(b, _))
            | (Self::Universe(a, _), Self::Universe(b, _)) => a == b,
            _ => false,
        }
    }

    pub(super) fn project<'a>(&self, doc: &'a AppDocument) -> &'a crate::ProjectDocument {
        let (Self::Factory(p, _) | Self::Universe(p, _)) = self;
        &doc.projects[p.project]
    }

    // Toggling enabled, changing a temperature, etc. cannot move the
    // implicit ceiling. Avoid a project scan or snapshot clone on this path.
    pub(super) fn changes_quality(&self, before: &AppDocument, qualities: &[String]) -> bool {
        use super::consistency::{located_quality_level, mechanic_quality_level};
        let project = self.project(before);
        match self {
            Self::Factory(p, row) => {
                let old = &project.factories[p.scope].mechanics[p.index];
                mechanic_quality_level(qualities, &old.mechanic)
                    != mechanic_quality_level(qualities, &row.mechanic)
            }
            Self::Universe(p, row) => {
                let old = &project.universes[p.scope].mechanics[p.index];
                located_quality_level(qualities, &old.mechanic)
                    != located_quality_level(qualities, &row.mechanic)
            }
        }
    }

    pub(super) fn read(&self, doc: &AppDocument) -> Self {
        match self {
            Self::Factory(p, _) => Self::Factory(
                *p,
                doc.projects[p.project].factories[p.scope].mechanics[p.index].clone(),
            ),
            Self::Universe(p, _) => Self::Universe(
                *p,
                doc.projects[p.project].universes[p.scope].mechanics[p.index].clone(),
            ),
        }
    }

    /// Swapping rather than replaying the original action reverses the
    /// replacement exactly, including machine fallbacks and clamped slots.
    pub(super) fn swap(&mut self, doc: &mut AppDocument) {
        match self {
            Self::Factory(p, row) => swap(
                row,
                &mut doc.projects[p.project].factories[p.scope].mechanics[p.index],
            ),
            Self::Universe(p, row) => swap(
                row,
                &mut doc.projects[p.project].universes[p.scope].mechanics[p.index],
            ),
        }
    }

    pub(super) fn identity(&self, doc: &AppDocument) -> (ProjectId, AnalysisScope, MechanicId) {
        match self {
            Self::Factory(p, row) => {
                let project = &doc.projects[p.project];
                (
                    project.id,
                    AnalysisScope::Factory(project.factories[p.scope].id),
                    row.id,
                )
            }
            Self::Universe(p, row) => {
                let project = &doc.projects[p.project];
                (
                    project.id,
                    AnalysisScope::Universe(project.universes[p.scope].id),
                    row.id,
                )
            }
        }
    }

    pub(super) fn focus(&self, doc: &AppDocument) -> HistoryFocus {
        let (id, scope, _) = self.identity(doc);
        let (factory, universe) = match scope {
            AnalysisScope::Factory(f) => (Some(f), None),
            AnalysisScope::Universe(u) => (None, Some(u)),
        };
        HistoryFocus {
            project: Some(id),
            factory,
            universe,
        }
    }

    pub(super) fn update(self, doc: &AppDocument, base: u64) -> sync::DocumentUpdate {
        match self {
            Self::Factory(p, entry) => {
                let project = &doc.projects[p.project];
                sync::DocumentUpdate::FactoryRow {
                    base,
                    project: project.id,
                    factory: project.factories[p.scope].id,
                    index: p.index,
                    entry,
                }
            }
            Self::Universe(p, entry) => {
                let project = &doc.projects[p.project];
                sync::DocumentUpdate::UniverseRow {
                    base,
                    project: project.id,
                    universe: project.universes[p.scope].id,
                    index: p.index,
                    entry,
                }
            }
        }
    }
}
