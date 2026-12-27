//! Solve and certify deletion against one immutable snapshot. The reducer
//! receives real rates and a separate list of protected zero-load IDs.

use super::{
    Runtime, RuntimeError, SolveStatus, check_solve_cancelled, mechanic_usage, solve_document,
    support,
};
use crate::{
    DispatchResult, MechanicId,
    analysis::AnalysisSnapshot,
    message::{CleanupAction, RuntimeCommand},
    universe::{UniverseSolveStatus, solve_universe_inner, solve_universe_probe},
};
use std::collections::{HashMap, HashSet};

pub struct PreparedCleanup {
    snapshot: AnalysisSnapshot,
    action: CleanupAction,
    usage: HashMap<MechanicId, f64>,
    witnesses: Vec<MechanicId>,
}

fn verify_deletion(
    usage: &HashMap<MechanicId, f64>,
    entries: impl Iterator<Item = MechanicId>,
    witnesses: &[MechanicId],
    budgeted: bool,
    cost: f64,
    mut solve: impl FnMut(&HashSet<MechanicId>) -> Result<f64, RuntimeError>,
) -> Result<Vec<MechanicId>, RuntimeError> {
    if !budgeted && witnesses.is_empty() {
        return Ok(Vec::new());
    }
    let mut ids: Vec<_> = entries
        .filter(|id| usage.get(id).copied().unwrap_or(0.) != 0.)
        .collect();
    let base = ids.len();
    support::certify(
        &mut ids,
        std::iter::empty(),
        witnesses.iter(),
        budgeted,
        |ids| {
            let selected = ids.iter().copied().collect();
            support::check_cost(solve(&selected)?, cost)
        },
    )?;
    Ok(ids.split_off(base))
}

fn unsolved() -> RuntimeError {
    RuntimeError::InvalidValue("当前求解未成功，拒绝清理机制".into())
}

fn invalid_cleanup(description: String) -> RuntimeError {
    RuntimeError::InvalidValue(format!(
        "删除零负荷机制后工厂无法重解，已放弃清理：{description}"
    ))
}

impl AnalysisSnapshot {
    /// Run off the state lock. Sorting never removes anything and needs no
    /// additional verification. Preserve the document's actual source mode.
    pub fn prepare_cleanup(self, action: CleanupAction) -> Result<PreparedCleanup, RuntimeError> {
        check_solve_cancelled()?;
        let removing = action != CleanupAction::SortBySolutionRate;
        let mut hints = Vec::new();
        let (usage, witnesses) = match &self {
            Self::Factory(snapshot) => {
                let access = snapshot.resolve_accessibility();
                let result = solve_document(
                    snapshot,
                    &access,
                    Some(&snapshot.edit_sessions.factory),
                    None,
                    removing.then_some(&mut hints),
                )?;
                let usage = mechanic_usage(&result).ok_or_else(unsolved)?;
                let SolveStatus::Solved { cost, .. } = result.status else {
                    return Err(unsolved());
                };
                let doc = &snapshot.factory_doc;
                let witnesses = verify_deletion(
                    &usage,
                    doc.mechanics.iter().map(|e| e.id),
                    &hints,
                    removing && !doc.budgets.is_empty(),
                    cost,
                    |ids| {
                        let mut probe = snapshot.clone();
                        probe.factory_doc.mechanics.retain(|e| ids.contains(&e.id));
                        match solve_document(&probe, &access, None, None, None)?.status {
                            SolveStatus::Solved { cost, .. } => Ok(cost),
                            SolveStatus::NotSolved { description, .. } => {
                                Err(invalid_cleanup(description))
                            }
                        }
                    },
                )?;
                (usage, witnesses)
            }
            Self::Universe(snapshot) => {
                let access = snapshot.resolve_accessibility();
                let doc = &snapshot.universe_doc;
                let result = solve_universe_inner(
                    &snapshot.store,
                    &snapshot.project_doc,
                    doc,
                    &access,
                    Some(&snapshot.edit_sessions.universe),
                    removing.then_some((&crate::auto_plan::Enumeration::Physical, &mut hints)),
                    |_| {},
                )
                .map_err(RuntimeError::InvalidValue)?;
                let UniverseSolveStatus::Solved {
                    mechanics, cost, ..
                } = result.status
                else {
                    return Err(unsolved());
                };
                let usage = mechanics
                    .into_iter()
                    .map(|m| (m.mechanic, m.amount))
                    .collect();
                let witnesses = verify_deletion(
                    &usage,
                    doc.mechanics.iter().map(|e| e.id),
                    &hints,
                    removing && !doc.budgets.is_empty(),
                    cost,
                    |ids| {
                        let mut probe = doc.clone();
                        probe.mechanics.retain(|e| ids.contains(&e.id));
                        match solve_universe_probe(
                            &snapshot.store,
                            &snapshot.project_doc,
                            &probe,
                            &access,
                        )
                        .map_err(RuntimeError::InvalidValue)?
                        .status
                        {
                            UniverseSolveStatus::Solved { cost, .. } => Ok(cost),
                            UniverseSolveStatus::NotSolved { description, .. } => {
                                Err(invalid_cleanup(description))
                            }
                        }
                    },
                )?;
                (usage, witnesses)
            }
        };
        check_solve_cancelled()?;
        Ok(PreparedCleanup {
            snapshot: self,
            action,
            usage,
            witnesses,
        })
    }
}

impl PreparedCleanup {
    /// Check the exact target and its project inputs again under the editor lock.
    pub fn apply(
        self,
        runtime: &mut Runtime,
    ) -> Result<(DispatchResult, Option<usize>), RuntimeError> {
        check_solve_cancelled()?;
        if !self.snapshot.current(runtime) {
            return Err(RuntimeError::InvalidOperation(
                "清理期间工厂、项目或游戏数据已变化，已放弃清理",
            ));
        }
        let count = (!self.witnesses.is_empty()).then_some(self.witnesses.len());
        let (mut written, recompute) = match self.snapshot {
            AnalysisSnapshot::Factory(s) => (
                runtime.state.apply_cleanup_retaining(
                    s.project,
                    s.factory,
                    self.action,
                    &self.usage,
                    &self.witnesses,
                    Some(&s.store),
                )?,
                RuntimeCommand::Recompute {
                    project: s.project,
                    factory: s.factory,
                },
            ),
            AnalysisSnapshot::Universe(s) => (
                runtime.state.apply_universe_cleanup_retaining(
                    s.project,
                    s.universe_doc.id,
                    self.action,
                    &self.usage,
                    &self.witnesses,
                    Some(&s.store),
                )?,
                RuntimeCommand::RecomputeUniverse {
                    project: s.project,
                    universe: s.universe_doc.id,
                },
            ),
        };
        // A protected witness may be the only idle column. Report it without
        // creating a spurious history entry or modifying the document.
        if count.is_some() && !written.changed {
            written.commands.push(recompute);
        }
        Ok((written, count))
    }
}
