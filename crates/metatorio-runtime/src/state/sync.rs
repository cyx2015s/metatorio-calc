//! Read the document and history labels at one revision. Compare actual
//! committed states, not the intent of a command: undo, MCP edits and
//! follow-up repairs use exactly the same read path.
use super::{HistoryStatus, RuntimeState};
use crate::{
    AppDocument, FactoryDocument, FactoryId, MechanicEntry, ProjectDocument, ProjectId,
    UniverseDocument, UniverseId, UniverseMechanicEntry,
};
use serde::Serialize;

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
    /// Always populated by a transactional document.
    pub solve_generations: Option<super::SolveGenerations>,
    pub update: DocumentUpdate,
}

/// A replacement includes the whole entry, never a client-side replay of
/// the mechanism operation. Structural changes always return a full document.
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Clone, Serialize)]
#[serde(tag = "kind", rename_all = "kebab-case")]
pub enum DocumentUpdate {
    Full {
        document: AppDocument,
        // Preserved in the wire protocol for older readers.
        tracked: bool,
    },
    Current {
        base: u64,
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
    /// Native readers share the immutable publication with the history cursor.
    pub fn document_snapshot(&self) -> std::sync::Arc<AppDocument> {
        self.history.shared()
    }

    /// `base` is the last document revision accepted by this client. It is
    /// not the highest revision seen in events or command acknowledgements.
    pub fn sync_document(&self, base: Option<u64>) -> DocumentSync {
        let update = base.and_then(|base| {
            if base == self.revision {
                return Some(DocumentUpdate::Current { base });
            }
            self.history
                .updated_row(base)
                .map(|row| row.update(self.document(), base))
        });
        DocumentSync {
            session: String::new(),
            offline_generations: Vec::new(),
            inspection_catalog: self.inspection_registry().controls().to_vec(),
            revision: self.revision,
            history: self.history_status(),
            context_generations: Vec::new(),
            solve_generations: Some(self.world.solve_generations()),
            update: update.unwrap_or_else(|| DocumentUpdate::Full {
                document: self.document().clone(),
                tracked: true,
            }),
        }
    }
}

// Destructure without `..` so adding a parent field requires an explicit
// decision here. Only the named lists are compared separately below.
macro_rules! parent_comparison {
    ($name:ident, $ty:ident { $($field:ident),+ ; $($list:ident),+ }) => {
        pub(super) fn $name(a: &$ty, b: &$ty) -> bool {
            let $ty { $($field),+, $($list: _),+ } = a;
            $($field == &b.$field)&&+
        }
    };
}

parent_comparison!(same_project, ProjectDocument {
    id, name, settings, planning, inspection_settings, context_id; factories, universes
});
// A saved external price is unique by resource. Its visual placement
// affects document synchronization, but not a pending plan or its costs.
macro_rules! scope_comparison {
    ($same:ident,$ty:ident {$($field:ident),+}) => {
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
        pub(super) fn $same(a:&$ty,b:&$ty)->bool {
            a.same_header_except_overrides(b) && a.overrides == b.overrides
                && a.inspection_settings == b.inspection_settings && a.external_inputs == b.external_inputs
        }
    }
}
fn planning_overrides(layer: &crate::LocalSettings) -> impl Iterator<Item = &crate::SettingValue> {
    layer.iter().filter(|value| value.key().impact().planning())
}
scope_comparison!(
    same_factory,
    FactoryDocument {
        id,
        name,
        settings,
        targets,
        target_expressions,
        strict_source,
        strict_sink,
        budgets
    }
);
scope_comparison!(
    same_universe,
    UniverseDocument {
        id,
        name,
        targets,
        target_expressions,
        strict_source,
        strict_sink,
        budgets
    }
);
parent_comparison!(same_document, AppDocument { schema_version; projects });
