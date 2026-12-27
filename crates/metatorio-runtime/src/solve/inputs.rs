//! Project activity and target rows into their actual solver representation.
use crate::{
    FactoryDocument, FlowTarget, MechanicId, RuntimeError, TargetExpression, TargetTerm,
    UniverseDocument,
};
use metatorio_core::{LocatedMechanic, Mechanic};
use metatorio_solver::{Flow, ItemIdent, TargetSpec};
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

impl FactoryDocument {
    /// Both the ordered World readers and detached snapshots must prove
    /// the same matrix and price vector. The caller separately proves the
    /// identity of the immutable mechanism rows and installed catalog.
    pub(crate) fn target_values<'a, Terms: Iterator<Item = &'a TargetTerm>>(
        &self,
        settings: &crate::FactorySettings,
        strict: (bool, bool),
        budgets: &[crate::analysis::Budget],
        prices: impl ExactSizeIterator<Item = &'a crate::ExternalInput>,
        targets: impl ExactSizeIterator<Item = &'a FlowTarget>,
        expressions: impl ExactSizeIterator<Item = (f64, Terms)>,
    ) -> Option<Vec<f64>> {
        if !budgets.is_empty()
            || (self.strict_source, self.strict_sink) != strict
            || settings != &self.settings
            || targets.len() != self.targets.len()
            || expressions.len() != self.target_expressions.len()
            || prices.len() != self.external_inputs.len()
            || !prices.eq(&self.external_inputs)
        {
            return None;
        }
        let mut values = Vec::with_capacity(targets.len() + expressions.len());
        for (row, original) in targets.zip(&self.targets) {
            if row.flow != original.flow {
                return None;
            }
            values.push(row.amount);
        }
        for ((constant, terms), original) in expressions.zip(&self.target_expressions) {
            if !terms.eq(&original.terms) {
                return None;
            }
            values.push(constant);
        }
        Some(values)
    }

    pub(crate) fn enabled_by_id(&self) -> Result<HashMap<MechanicId, &Mechanic>, RuntimeError> {
        factory_by_id(&self.mechanics)
    }
}

impl UniverseDocument {
    pub(crate) fn enabled_by_id(
        &self,
    ) -> Result<HashMap<MechanicId, &LocatedMechanic>, RuntimeError> {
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
pub(crate) fn targets<'a, F: ItemIdent>(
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
pub(crate) struct Targets<F: ItemIdent> {
    pub direct: Flow<F>,
    pub conversions: Flow<F>,
    pub expressions: Vec<TargetSpec<F>>,
}

impl<F: ItemIdent> Targets<F> {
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
