//! Inspect enabled configurations with the exact checks used when building
//! the LP. A failed solve is never by itself a reason to disable a row.
use super::{Outcome, RuntimeState, read::ReadSnapshot};
use crate::DispatchResult;
use metatorio_core::Location;
use metatorio_data::store::PrototypeStore;
use metatorio_factorio_model::FactoryId;
use metatorio_factorio_model::{Diagnostic, MechanicId, ProjectId, RuntimeError};
use serde::Serialize;
use std::collections::HashSet;

#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Clone, Serialize)]
pub struct MachineIssue {
    pub mechanic: MechanicId,
    pub location: Option<Location>,
    pub diagnostic: Diagnostic,
}

impl ReadSnapshot {
    pub fn machine_issues(
        &self,
        store: &PrototypeStore,
        project: ProjectId,
        target: FactoryId,
    ) -> Result<Vec<MachineIssue>, RuntimeError> {
        inspect(self, store, project, target, None)
    }
}
fn inspect(
    document: &ReadSnapshot,
    store: &PrototypeStore,
    project: ProjectId,
    target: FactoryId,
    selected: Option<&HashSet<MechanicId>>,
) -> Result<Vec<MachineIssue>, RuntimeError> {
    if document.project_name(project).is_none() {
        return Err(RuntimeError::ProjectNotFound(project));
    }
    let scope = document
        .scope(project, target)
        .ok_or(RuntimeError::FactoryNotFound {
            project,
            factory: target,
        })?;
    let default = scope.factory_environment().default_location();
    let mut issues = Vec::new();
    for i in 0..scope.len() {
        let id = scope.row_id(i).unwrap();
        if selected.is_some_and(|ids| !ids.contains(&id)) {
            continue;
        }
        let row = scope.row(i);
        if row.enabled
            && let Err(error) =
                metatorio_factorio_model::validate::configured_components(store, id, row.content)
                    .and_then(|()| {
                        metatorio_core::expand::validate_instance(
                            store,
                            row.content,
                            row.location.or(default.as_ref()),
                        )
                        .map_err(RuntimeError::InvalidValue)
                    })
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
    pub fn disable_incompatible(
        &mut self,
        store: &PrototypeStore,
        project: ProjectId,
        target: FactoryId,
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

        for &id in &ids {
            edit.set_enabled((project, target, id), false, None)?;
        }
        if ids.len() > 1 {
            edit.row = None;
        }
        // Quality floors include disabled cards. No setting, reference or
        // quantity changes, including implicit legacy floors.
        edit.commit(Outcome::solve(project, target), "禁用不兼容设备")
    }
}
