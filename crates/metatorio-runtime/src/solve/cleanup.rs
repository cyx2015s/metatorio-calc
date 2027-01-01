//! Solve and certify deletion against one immutable snapshot. The reducer
//! receives real rates and a separate list of protected zero-load IDs.

use super::{Runtime, RuntimeError, SolveStatus, check_solve_cancelled, support};
use crate::{
    FactorySnapshot,
    universe::{solve_universe_inner, solve_universe_probe},
};
use metatorio_factorio_model::MechanicId;
use metatorio_factorio_project::{
    DispatchResult,
    message::{CleanupAction, RuntimeCommand},
};
use std::collections::{HashMap, HashSet};

pub struct PreparedCleanup {
    snapshot: FactorySnapshot,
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

impl FactorySnapshot {
    /// Run off the state lock. Sorting never removes anything and needs no
    /// additional verification. Preserve the document's actual source mode.
    pub fn prepare_cleanup(self, action: CleanupAction) -> Result<PreparedCleanup, RuntimeError> {
        check_solve_cancelled()?;
        let removing = action != CleanupAction::SortBySolutionRate;
        let mut hints = Vec::new();
        let (usage, witnesses) = {
            let inputs = self.factory_inputs();
            let doc = inputs.frame();
            let result = solve_universe_inner(
                &inputs,
                doc,
                Some(&self.edit_sessions().factory),
                removing.then_some(&mut hints),
                None,
            )?;
            let SolveStatus::Solved {
                mechanics, cost, ..
            } = result.status
            else {
                return Err(unsolved());
            };
            let usage = mechanics
                .into_iter()
                .map(|m| (m.mechanic, m.amount))
                .collect();
            let mut trial = None;
            let witnesses = verify_deletion(
                &usage,
                doc.mechanics.iter().map(|e| e.id),
                &hints,
                removing && !doc.budgets.is_empty(),
                cost,
                |ids| {
                    let probe = trial.get_or_insert_with(|| doc.clone());
                    probe.mechanics = doc.mechanics.clone();
                    probe.mechanics.retain(|e| ids.contains(&e.id));
                    match solve_universe_probe(&inputs, probe)?.status {
                        SolveStatus::Solved { cost, .. } => Ok(cost),
                        SolveStatus::NotSolved { description, .. } => {
                            Err(invalid_cleanup(description))
                        }
                    }
                },
            )?;
            (usage, witnesses)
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
        let (inputs, target) = self.snapshot.inputs();
        let project = inputs.project;
        let mut written = runtime.state.apply_cleanup_retaining(
            project,
            target,
            self.action,
            &self.usage,
            &self.witnesses,
            Some(&inputs.store),
        )?;
        // A protected witness may be the only idle column. Report it without
        // creating a spurious history entry or modifying the document.
        if count.is_some() && !written.changed {
            written
                .commands
                .push(RuntimeCommand::Recompute { project, target });
        }
        Ok((written, count))
    }
}
