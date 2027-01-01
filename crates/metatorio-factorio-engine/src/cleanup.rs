//! Solve and certify deletion against one immutable snapshot. The reducer
//! receives real rates and a separate list of protected zero-load IDs.

use crate::{
    FactoryInputs, RuntimeError, SolveStatus, check_solve_cancelled,
    compile::{solve_inner, solve_probe},
    support,
};
use metatorio_factorio_model::MechanicId;
use std::collections::{HashMap, HashSet};

pub struct Usage {
    pub rates: HashMap<MechanicId, f64>,
    pub witnesses: Vec<MechanicId>,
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

/// When deletion is requested keep any idle converters necessary to re-solve at the same cost.
pub fn usage(
    inputs: &FactoryInputs<'_>,
    session: &metatorio_solver::EditSession,
    removing: bool,
) -> Result<Usage, RuntimeError> {
    check_solve_cancelled()?;
    let mut hints = Vec::new();
    let doc = inputs.frame();
    let result = solve_inner(
        inputs,
        doc,
        Some(session),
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
            match solve_probe(inputs, probe)?.status {
                SolveStatus::Solved { cost, .. } => Ok(cost),
                SolveStatus::NotSolved { description, .. } => Err(invalid_cleanup(description)),
            }
        },
    )?;

    check_solve_cancelled()?;
    Ok(Usage {
        rates: usage,
        witnesses,
    })
}
