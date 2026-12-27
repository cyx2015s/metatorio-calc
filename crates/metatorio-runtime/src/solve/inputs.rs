//! Project target rows into their actual solver representation. Consumers
//! include planning, numerical generation checks, and fixed-plan replay.
use crate::{FlowTarget, TargetExpression, TargetTerm};
use metatorio_solver::{Flow, ItemIdent, TargetSpec};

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
