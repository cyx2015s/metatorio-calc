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
        enabled_by_id(
            self.mechanics
                .iter()
                .map(|r| (r.id, r.enabled, &r.mechanic)),
        )
    }
}

impl UniverseDocument {
    pub(crate) fn enabled_by_id(
        &self,
    ) -> Result<HashMap<MechanicId, &LocatedMechanic>, RuntimeError> {
        enabled_by_id(
            self.mechanics
                .iter()
                .map(|r| (r.id, r.enabled, &r.mechanic)),
        )
    }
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

/// Expression terms have historically been a map, unlike direct targets.
/// Preserve the exact coefficients until a versioned migration changes it.
pub(crate) fn expression<F: ItemIdent>(row: &TargetExpression<F>) -> TargetSpec<F> {
    TargetSpec {
        constant: row.constant,
        coefficients: coefficients(&row.terms),
    }
}

pub(crate) fn coefficients<'a, F: ItemIdent>(
    rows: impl IntoIterator<Item = &'a TargetTerm<F>>,
) -> Flow<F> {
    rows.into_iter()
        .map(|term| (term.flow.clone(), term.coefficient))
        .collect()
}
