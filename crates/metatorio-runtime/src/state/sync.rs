//! IPC updates come from the committed frame. Ignore session-only edits
//! when deciding whether a row or one ordered flow table is sufficient.
use super::{HistoryStatus, RuntimeState, history::Delta};
use crate::{
    AppDocument, ExternalInput, FactoryId, FlowTarget, MechanicEntry, ProjectId, TargetExpression,
    UniverseId, UniverseMechanicEntry,
    analysis::AnalysisScope,
    id::{ExternalInputId, TargetExpressionId, TargetId, TargetTermId},
};
use metatorio_core::{DualVar, LocatedDualVar};
use metatorio_data::store::PrototypeStore;
use serde::Serialize;
use std::sync::Arc;

#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Clone, Serialize)]
pub struct DocumentSync {
    /// Non-persistent identity of the hosting Runtime. Document-only
    /// readers return an empty value and cannot issue edit guards.
    pub session: String,
    /// Per-project edit guards when no game is installed. These cannot
    /// authorize numerical results, so keep them separate from loaded games.
    pub offline_generations: Vec<(ProjectId, u64)>,
    // Full frames replace the session's immutable catalog (absent = empty).
    // All deltas omit it. A different session always requires a full read.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub inspection_catalog: Vec<crate::settings::InspectionControl>,
    pub revision: u64,
    pub history: HistoryStatus,
    /// Projects still awaiting a confirmed save. Writes can finish without
    /// advancing revision, so Current and every incremental reply include it.
    pub dirty_projects: Vec<ProjectId>,
    /// Project IDs paired with their effective in-memory game version.
    /// No entry for unavailable games or a standalone document-only reader.
    pub context_generations: Vec<(ProjectId, u64)>,
    /// Only legacy/offline references raising a factory's saved ceiling.
    /// A sibling can change this grade without editing the factory's file.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub implicit_factory_quality: Vec<(ProjectId, FactoryId, usize)>,
    /// The corresponding per-universe floors. Keep the two ID namespaces separate.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub implicit_universe_quality: Vec<(ProjectId, UniverseId, usize)>,
    /// Complete numerical input versions pinned with the published World.
    pub solve_generations: super::SolveGenerations,
    pub update: DocumentUpdate,
}

/// A consumer can use the index directly and verify the file ID to reject a
/// stale order. For a coefficient the first pair addresses its parent expression.
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(tag = "kind", rename_all = "kebab-case")]
pub enum DocumentCell {
    Amount {
        index: usize,
        id: TargetId,
    },
    Penalty {
        index: usize,
        id: ExternalInputId,
    },
    Constant {
        index: usize,
        id: TargetExpressionId,
    },
    Coefficient {
        index: usize,
        id: TargetExpressionId,
        term_index: usize,
        term: TargetTermId,
    },
}

/// One complete ordered list, with the same wire key and rows as in the file.
/// An expression owns its ordered terms. Their IDs are local to that expression.
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum DocumentTable<F> {
    Targets(Vec<FlowTarget<F>>),
    TargetExpressions(Vec<TargetExpression<F>>),
    ExternalInputs(Vec<ExternalInput<F>>),
}

/// Replacements carry committed data, never operations to replay.
/// Mixed tables and unclassified edits use the full document.
/// RevisionOnly carries a new history revision without file changes. Keep
/// the document only when the receiver accepted the exact base revision.
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Clone, Serialize)]
#[serde(tag = "kind", rename_all = "kebab-case")]
pub enum DocumentUpdate {
    Full {
        document: AppDocument,
    },
    Current {
        base: u64,
    },
    RevisionOnly {
        base: u64,
    },
    Scalar {
        base: u64,
        project: ProjectId,
        scope: AnalysisScope,
        cell: DocumentCell,
        value: f64,
    },
    FactoryTable {
        base: u64,
        project: ProjectId,
        factory: FactoryId,
        table: DocumentTable<DualVar>,
    },
    UniverseTable {
        base: u64,
        project: ProjectId,
        universe: UniverseId,
        table: DocumentTable<LocatedDualVar>,
    },
    FactoryRow {
        base: u64,
        project: ProjectId,
        factory: FactoryId,
        index: usize,
        entry: MechanicEntry,
    },
    UniverseRow {
        base: u64,
        project: ProjectId,
        universe: UniverseId,
        index: usize,
        entry: UniverseMechanicEntry,
    },
}

impl RuntimeState {
    /// `base` is the last document revision accepted by this client. It is
    /// not the highest revision seen in events or command acknowledgements.
    pub fn sync_document(&self, base: Option<u64>) -> DocumentSync {
        self.sync_task(base, Vec::new())()
    }

    pub(crate) fn sync_task(
        &self,
        base: Option<u64>,
        qualities: Vec<(ProjectId, Arc<PrototypeStore>)>,
    ) -> impl FnOnce() -> DocumentSync + use<> {
        let world = self.world.clone();
        let revision = self.session.revision;
        let history = self.history_status();
        let dirty_projects = self.session.dirty_projects.iter().copied().collect();
        let delta = base
            .filter(|&b| b != revision)
            .map_or(Delta::Full, |b| self.history.delta_since(b));
        move || {
            let update = match (base, delta) {
                (Some(base), _) if base == revision => Some(DocumentUpdate::Current { base }),
                (Some(base), Delta::Session) => Some(DocumentUpdate::RevisionOnly { base }),
                (Some(base), Delta::Row(key)) => world.row_update(key, base),
                _ => None,
            }
            .unwrap_or_else(|| DocumentUpdate::Full {
                document: world.export(),
            });
            // Reuse the planning rule and the World's per-scope quality
            // counts. No row scan, including on a full history replay.
            let mut implicit_factory_quality = Vec::new();
            let mut implicit_universe_quality = Vec::new();
            for (project, store) in qualities {
                let floors = world.implicit_quality(project, &store);
                implicit_universe_quality.extend(
                    floors
                        .universes
                        .into_iter()
                        .map(|(universe, level)| (project, universe, level)),
                );
                implicit_factory_quality.extend(
                    floors
                        .factories
                        .into_iter()
                        .map(|(factory, level)| (project, factory, level)),
                );
            }
            DocumentSync {
                implicit_factory_quality,
                implicit_universe_quality,
                session: String::new(),
                offline_generations: Vec::new(),
                inspection_catalog: if matches!(&update, DocumentUpdate::Full { .. }) {
                    world.inspectors().controls().to_vec()
                } else {
                    Vec::new()
                },
                revision,
                history,
                dirty_projects,
                context_generations: Vec::new(),
                solve_generations: world.solve_generations(),
                update,
            }
        }
    }
}
