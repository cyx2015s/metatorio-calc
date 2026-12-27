//! IPC updates come from the committed frame. Ignore session-only edits
//! when testing whether all file changes affect the same live row.
use super::{HistoryStatus, RuntimeState, history::Delta};
use crate::{
    AppDocument, FactoryDocument, FactoryId, MechanicEntry, ProjectId, UniverseDocument,
    UniverseId, UniverseMechanicEntry,
    analysis::AnalysisScope,
    id::{ExternalInputId, TargetExpressionId, TargetId, TargetTermId},
};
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
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub inspection_catalog: Vec<crate::settings::InspectionControl>,
    pub revision: u64,
    pub history: HistoryStatus,
    /// Project IDs paired with their effective in-memory game version.
    /// No entry for unavailable games or a standalone document-only reader.
    pub context_generations: Vec<(ProjectId, u64)>,
    /// Only legacy/offline references raising a factory's saved ceiling.
    /// A sibling can change this grade without editing the factory's file.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub implicit_factory_quality: Vec<(ProjectId, FactoryId, usize)>,
    /// Complete numerical input versions pinned with the published World.
    pub solve_generations: super::SolveGenerations,
    pub update: DocumentUpdate,
}

/// File IDs and positions are both significant: legacy siblings can share
/// a key. For a coefficient the first pair addresses its parent expression.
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

/// A replacement carries the committed entry or scalar, never an operation
/// to replay on the client. Structural changes always return a full document.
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
        let revision = self.revision;
        let history = self.history_status();
        let delta = base
            .filter(|&b| b != revision)
            .map_or(Delta::Full, |b| self.history.delta_since(b));
        move || {
            let update = match (base, delta) {
                (Some(base), _) if base == revision => Some(DocumentUpdate::Current { base }),
                (Some(base), Delta::Session) => Some(DocumentUpdate::RevisionOnly { base }),
                (Some(base), Delta::Row(key)) => world.row_update(key, base),
                _ => None,
            };
            // Reuse the planning rule and the World's per-scope quality
            // counts. No row scan, including on a full history replay.
            let mut implicit_factory_quality = Vec::new();
            for (project, store) in qualities {
                let floors = world.implicit_quality(project, &store);
                implicit_factory_quality.extend(
                    floors
                        .factories
                        .into_iter()
                        .map(|(factory, level)| (project, factory, level)),
                );
            }
            DocumentSync {
                implicit_factory_quality,
                session: String::new(),
                offline_generations: Vec::new(),
                inspection_catalog: world.inspectors().controls().to_vec(),
                revision,
                history,
                context_generations: Vec::new(),
                solve_generations: world.solve_generations(),
                update: update.unwrap_or_else(|| DocumentUpdate::Full {
                    document: world.export(),
                }),
            }
        }
    }
}

// A saved external price is unique by resource. Its visual placement
// affects document synchronization, but not a pending plan or its costs.
macro_rules! scope_comparison {
    ($ty:ident {$($field:ident),+}) => {
        impl $ty {
            fn same_header_except_overrides(&self, b: &Self) -> bool {
                let $ty { $($field),+, overrides: _, inspection_settings: _, mechanics: _, external_inputs: _ } = self;
                $($field == &b.$field)&&+
            }
            pub(crate) fn same_prices(&self, other:&Self)->bool {
                self.external_inputs==other.external_inputs ||
                    (self.external_inputs.len()==other.external_inputs.len()
                      && super::world::ordered(&self.external_inputs, |x| x.id)
                      == super::world::ordered(&other.external_inputs, |x| x.id))
            }
            pub(crate) fn same_plan_source(&self, other:&Self)->bool {
                self.same_header_except_overrides(other)
                    && planning_overrides(&self.overrides).eq(planning_overrides(&other.overrides))
                    && self.mechanics == other.mechanics && self.same_prices(other)
            }
        }
    }
}

fn planning_overrides(layer: &crate::LocalSettings) -> impl Iterator<Item = &crate::SettingValue> {
    layer.iter().filter(|value| value.key().impact().planning())
}
scope_comparison!(FactoryDocument {
    id,
    name,
    settings,
    targets,
    target_expressions,
    strict_source,
    strict_sink,
    budgets
});
scope_comparison!(UniverseDocument {
    id,
    name,
    targets,
    target_expressions,
    strict_source,
    strict_sink,
    budgets
});
