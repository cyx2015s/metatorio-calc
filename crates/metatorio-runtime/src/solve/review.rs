use super::{EditGuard, FactoryId, ProjectId, Runtime, RuntimeError};
use metatorio_data::store::PrototypeStore;
use metatorio_factorio_project::{MachineIssue, state::read::ReadSnapshot};
use serde::Serialize;
use std::sync::Arc;

#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Clone, Serialize)]
pub struct MachineReview {
    pub guard: EditGuard,
    pub target: FactoryId,
    pub issues: Vec<MachineIssue>,
}

/// Retain a published document and its exact prototype store together so
/// the full scan can run without holding the editor's mutex.
pub struct MachineReviewSnapshot {
    guard: EditGuard,
    target: FactoryId,
    document: ReadSnapshot,
    store: Arc<PrototypeStore>,
}

impl Runtime {
    pub fn machine_review_snapshot(
        &self,
        project: ProjectId,
        target: FactoryId,
    ) -> Result<MachineReviewSnapshot, RuntimeError> {
        let guard = self.edit_guard(project)?;
        let store = self.context_arc(project)?;
        Ok(MachineReviewSnapshot {
            guard,
            target,
            document: self.state().read_snapshot(),
            store,
        })
    }
}

impl MachineReviewSnapshot {
    pub fn inspect(self) -> Result<MachineReview, RuntimeError> {
        let issues = self
            .document
            .machine_issues(&self.store, self.guard.project, self.target)?;
        Ok(MachineReview {
            guard: self.guard,
            target: self.target,
            issues,
        })
    }
}
