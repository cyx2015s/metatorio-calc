//! An exact row address for adjacent IPC deltas. Re-read the published
//! component values instead of storing a second copy of either payload.
use super::{AnalysisScope, MechanicId, ProjectId, sync};
use crate::{MechanicEntry, UniverseMechanicEntry};

// A delta is emitted only if the ID at this exact position is unchanged.
// Old files can contain two occurrences of an ID in one scope.
pub(super) type Address = (ProjectId, AnalysisScope, usize);
pub(super) type Key = (ProjectId, AnalysisScope, MechanicId);

#[derive(Clone, Debug, PartialEq)]
pub(super) enum Row {
    Factory(usize, MechanicEntry),
    Universe(usize, UniverseMechanicEntry),
}
impl Row {
    pub(super) fn update(self, key: Address, base: u64) -> sync::DocumentUpdate {
        let (project, scope, _) = key;
        match (scope, self) {
            (AnalysisScope::Factory(factory), Self::Factory(index, entry)) => {
                sync::DocumentUpdate::FactoryRow {
                    base,
                    project,
                    factory,
                    index,
                    entry,
                }
            }
            (AnalysisScope::Universe(universe), Self::Universe(index, entry)) => {
                sync::DocumentUpdate::UniverseRow {
                    base,
                    project,
                    universe,
                    index,
                    entry,
                }
            }
            _ => unreachable!("row address changed across a nonstructural edit"),
        }
    }
}
