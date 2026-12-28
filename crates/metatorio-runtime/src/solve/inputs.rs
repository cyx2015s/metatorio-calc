//! Project activity and target rows into their actual solver representation.
use crate::{FactoryFrame, FlowTarget, MechanicId, RuntimeError, TargetExpression, UniverseFrame};
use metatorio_core::{DualVar, LocatedDualVar, LocatedMechanic, Mechanic};
use metatorio_production::TargetSpec;
use metatorio_solver::{IndexKey, Sparse as Flow};
use std::collections::HashMap;

// File import repairs duplicate IDs, but a caller can supply a table directly.
// The LP and reports address only enabled rows. A draft must never replace
// a real column's cost, location or budget coefficients in this index.
fn enabled_by_id<'a, M: 'a>(
    rows: impl ExactSizeIterator<Item = (MechanicId, bool, &'a M)>,
) -> Result<HashMap<MechanicId, &'a M>, RuntimeError> {
    let mut index = HashMap::with_capacity(rows.len());
    for (id, enabled, row) in rows {
        if enabled && index.insert(id, row).is_some() {
            return Err(RuntimeError::InvalidValue(format!(
                "启用的机制编号 #{} 重复，无法唯一对应求解用量和预算，请为这些机制分配不同编号",
                id.0
            )));
        }
    }
    Ok(index)
}

/// All balances visible to candidate discovery. A signed target can be
/// a source, and even a zero term can name a usable conversion grade.
/// Which of those rows actually supplies anything is decided by the LP.
fn balances<'a, F: 'a>(
    sources: impl Iterator<Item = &'a F>,
    targets: &'a [FlowTarget<F>],
    expressions: &'a [TargetExpression<F>],
) -> impl Iterator<Item = &'a F> {
    sources.chain(targets.iter().map(|t| &t.flow)).chain(
        expressions
            .iter()
            .flat_map(|e| e.terms.iter().map(|t| &t.flow)),
    )
}

impl FactoryFrame {
    pub(crate) fn balance_keys(&self) -> impl Iterator<Item = &DualVar> {
        balances(
            self.external_inputs.iter().map(|e| &e.flow),
            &self.targets,
            &self.target_expressions,
        )
    }

    /// Join solver usage to the enabled physical rows in this frame.
    /// Reject duplicate active IDs before computing any physical totals.
    pub fn enabled_by_id(&self) -> Result<HashMap<MechanicId, &Mechanic>, RuntimeError> {
        factory_by_id(&self.mechanics)
    }
}

impl UniverseFrame {
    pub(crate) fn balance_keys(&self) -> impl Iterator<Item = &LocatedDualVar> {
        balances(
            self.external_inputs.iter().map(|e| &e.flow),
            &self.targets,
            &self.target_expressions,
        )
    }

    /// Join solver usage to the enabled physical rows in this frame.
    /// Reject duplicate active IDs before computing any physical totals.
    pub fn enabled_by_id(&self) -> Result<HashMap<MechanicId, &LocatedMechanic>, RuntimeError> {
        universe_by_id(&self.mechanics)
    }
}

pub(crate) fn factory_by_id(
    rows: &[crate::MechanicEntry],
) -> Result<HashMap<MechanicId, &Mechanic>, RuntimeError> {
    enabled_by_id(rows.iter().map(|r| (r.id, r.enabled, &r.mechanic)))
}

pub(crate) fn universe_by_id(
    rows: &[crate::UniverseMechanicEntry],
) -> Result<HashMap<MechanicId, &LocatedMechanic>, RuntimeError> {
    enabled_by_id(rows.iter().map(|r| (r.id, r.enabled, &r.mechanic)))
}

/// Keep the document order of additions. Floating point addition of
/// several requests for one resource is not associative.
pub(crate) fn targets<'a, F: IndexKey>(
    rows: impl IntoIterator<Item = &'a FlowTarget<F>>,
) -> Flow<F> {
    let mut target = Flow::default();
    for item in rows {
        *target.entry(item.flow.clone()).or_default() += item.amount;
    }
    target
}

/// Inputs shared by direct solve, analysis and column generation. Build each
/// equation once, before any pricing iteration. Detached Rust snapshots are
/// editable, so a duplicate must also be rejected at this boundary.
pub(crate) struct Targets<F: IndexKey> {
    pub direct: Flow<F>,
    pub conversions: Flow<F>,
    pub expressions: Vec<TargetSpec<F>>,
}

impl<F: IndexKey> Targets<F> {
    pub fn compile(direct: Flow<F>, rows: &[TargetExpression<F>]) -> Result<Self, RuntimeError> {
        let mut conversions = direct.clone();
        let mut expressions = Vec::with_capacity(rows.len());
        for row in rows {
            let mut coefficients = Flow::default();
            coefficients.reserve(row.terms.len());
            for term in &row.terms {
                if coefficients
                    .insert(term.flow.clone(), term.coefficient)
                    .is_some()
                {
                    return Err(RuntimeError::DuplicateExpressionFlow);
                }
                // A zero coefficient can still introduce a temperature grade.
                conversions.entry(term.flow.clone()).or_insert(1.);
            }
            expressions.push(TargetSpec {
                constant: row.constant,
                coefficients,
            });
        }
        Ok(Self {
            direct,
            conversions,
            expressions,
        })
    }
}
