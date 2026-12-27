//! Inspect enabled configurations with the exact checks used when building
//! the LP. A failed solve is never by itself a reason to disable a row.
use super::{
    Outcome, RuntimeState,
    read::{ReadContent, ReadSnapshot},
};
use crate::analysis::AnalysisScope;
use crate::{Diagnostic, DispatchResult, EditGuard, MechanicId, ProjectId, Runtime, RuntimeError};
use metatorio_core::Location;
use metatorio_data::store::PrototypeStore;
use serde::Serialize;
use std::{collections::HashSet, sync::Arc};

#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Clone, Serialize)]
pub struct MachineIssue {
    pub mechanic: MechanicId,
    pub location: Option<Location>,
    pub diagnostic: Diagnostic,
}

#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Clone, Serialize)]
pub struct MachineReview {
    pub guard: EditGuard,
    pub target: AnalysisScope,
    pub issues: Vec<MachineIssue>,
}

/// Retain a published document and its exact prototype store together so
/// the full scan can run without holding the editor's mutex.
pub struct MachineReviewSnapshot {
    guard: EditGuard,
    target: AnalysisScope,
    document: ReadSnapshot,
    store: Arc<PrototypeStore>,
}

impl Runtime {
    pub fn machine_review_snapshot(
        &self,
        project: ProjectId,
        target: AnalysisScope,
    ) -> Result<MachineReviewSnapshot, RuntimeError> {
        let guard = self.edit_guard(project)?;
        let store = self.context_arc(project)?;
        Ok(MachineReviewSnapshot {
            guard,
            target,
            document: self.state.read_snapshot(),
            store,
        })
    }
}

impl MachineReviewSnapshot {
    pub fn inspect(self) -> Result<MachineReview, RuntimeError> {
        let issues = inspect(
            &self.document,
            &self.store,
            self.guard.project,
            self.target,
            None,
        )?;
        Ok(MachineReview {
            guard: self.guard,
            target: self.target,
            issues,
        })
    }
}

fn inspect(
    document: &ReadSnapshot,
    store: &PrototypeStore,
    project: ProjectId,
    target: AnalysisScope,
    selected: Option<&HashSet<MechanicId>>,
) -> Result<Vec<MachineIssue>, RuntimeError> {
    if document.project_name(project).is_none() {
        return Err(RuntimeError::ProjectNotFound(project));
    }
    let scope = document.scope(project, target).ok_or(match target {
        AnalysisScope::Factory(factory) => RuntimeError::FactoryNotFound { project, factory },
        AnalysisScope::Universe(universe) => RuntimeError::UniverseNotFound { project, universe },
    })?;
    let mut issues = Vec::new();
    let mut seen = HashSet::new();
    for i in 0..scope.len() {
        let id = scope.row_id(i).unwrap();
        if selected.is_some_and(|ids| !ids.contains(&id)) {
            continue;
        }
        if !seen.insert(id) {
            return Err(RuntimeError::InvalidValue(format!(
                "生产单元 #{} 编号重复",
                id.0
            )));
        }
        let row = scope.row(i);
        if row.enabled
            && let ReadContent::Local(roles) = row.content
            && let Err(error) = crate::validate::configured_machine(
                store,
                id,
                &roles.to_mechanic().expect("valid local mechanism"),
            )
        {
            issues.push(MachineIssue {
                mechanic: id,
                location: row.location.cloned(),
                diagnostic: error.into(),
            });
        }
    }
    Ok(issues)
}

impl RuntimeState {
    /// Only called from dispatch_checked, after the scope and context
    /// generations have been validated under the same exclusive borrow.
    pub(crate) fn disable_incompatible(
        &mut self,
        store: &PrototypeStore,
        project: ProjectId,
        target: AnalysisScope,
        mechanics: &[MechanicId],
    ) -> Result<DispatchResult, RuntimeError> {
        let mut edit = self.transaction();
        let ids: HashSet<_> = mechanics.iter().copied().collect();
        if ids.is_empty() || ids.len() != mechanics.len() {
            return Err(RuntimeError::InvalidOperation("请选择不重复的设备冲突行"));
        }
        let issues = inspect(
            &edit.state.read_snapshot(),
            store,
            project,
            target,
            Some(&ids),
        )?;
        if issues.len() != ids.len() {
            return Err(RuntimeError::InvalidOperation(
                "选择包含缺失、已禁用或没有设备冲突的行，未作变更，请重新检查",
            ));
        }

        let mut outcome = Outcome::meta(project);
        for &id in &ids {
            edit.set_enabled((project, target, id), false, None)?;
        }
        if ids.len() > 1 {
            edit.row = None;
        }
        match target {
            AnalysisScope::Factory(id) => outcome.factory = Some(id),
            AnalysisScope::Universe(id) => outcome.universe = Some(id),
        }
        // Quality floors include disabled cards. No setting, reference or
        // quantity changes, including implicit legacy floors.
        edit.commit(outcome, "禁用不兼容设备")
    }
}
