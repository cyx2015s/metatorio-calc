//! Inspect enabled configurations with the exact checks used when building
//! the LP. A failed solve is never by itself a reason to disable a row.
use super::{Outcome, RuntimeState};
use crate::analysis::AnalysisScope;
use crate::{
    AppDocument, Diagnostic, DispatchResult, EditGuard, MechanicId, ProjectId, Runtime,
    RuntimeError,
};
use metatorio_core::{LocatedMechanic, Location, Mechanic};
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
    document: Arc<AppDocument>,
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
            document: self.state.document_snapshot(),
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
    document: &AppDocument,
    store: &PrototypeStore,
    project: ProjectId,
    target: AnalysisScope,
    selected: Option<&HashSet<MechanicId>>,
) -> Result<Vec<MachineIssue>, RuntimeError> {
    let owner = document
        .projects
        .iter()
        .find(|p| p.id == project)
        .ok_or(RuntimeError::ProjectNotFound(project))?;
    let mut issues = Vec::new();
    let mut seen = HashSet::new();
    let mut check = |id, enabled: bool, location: Option<&Location>, row: Option<&Mechanic>| {
        if selected.is_some_and(|ids| !ids.contains(&id)) {
            return Ok(());
        }
        if !seen.insert(id) {
            return Err(RuntimeError::InvalidValue(format!(
                "生产单元 #{} 编号重复",
                id.0
            )));
        }
        if enabled
            && let Some(row) = row
            && let Err(error) = crate::validate::configured_machine(store, id, row)
        {
            issues.push(MachineIssue {
                mechanic: id,
                location: location.cloned(),
                diagnostic: error.into(),
            });
        }
        Ok(())
    };
    match target {
        AnalysisScope::Factory(factory) => {
            let f = owner
                .factories
                .iter()
                .find(|f| f.id == factory)
                .ok_or(RuntimeError::FactoryNotFound { project, factory })?;
            for e in &f.mechanics {
                check(e.id, e.enabled, None, Some(&e.mechanic))?;
            }
        }
        AnalysisScope::Universe(universe) => {
            let u = owner
                .universes
                .iter()
                .find(|u| u.id == universe)
                .ok_or(RuntimeError::UniverseNotFound { project, universe })?;
            for e in &u.mechanics {
                match &e.mechanic {
                    LocatedMechanic::Local(m) => {
                        check(e.id, e.enabled, Some(&m.location), Some(&m.mechanic))?
                    }
                    _ => check(e.id, e.enabled, None, None)?,
                }
            }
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
        let issues = inspect(&edit.document, store, project, target, Some(&ids))?;
        if issues.len() != ids.len() {
            return Err(RuntimeError::InvalidOperation(
                "选择包含缺失、已禁用或没有设备冲突的行，未作变更，请重新检查",
            ));
        }

        let mut outcome = Outcome::meta(project);
        match target {
            AnalysisScope::Factory(id) => {
                for e in &mut edit.factory_mut(project, id)?.mechanics {
                    if ids.contains(&e.id) {
                        e.enabled = false;
                    }
                }
                outcome.factory = Some(id);
            }
            AnalysisScope::Universe(id) => {
                for e in &mut edit.universe_mut(project, id)?.mechanics {
                    if ids.contains(&e.id) {
                        e.enabled = false;
                    }
                }
                outcome.universe = Some(id);
            }
        }
        // Quality floors include disabled cards. No setting, reference or
        // quantity changes, including implicit legacy floors.
        edit.commit(outcome, "禁用不兼容设备")
    }
}
