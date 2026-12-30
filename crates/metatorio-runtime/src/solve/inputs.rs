//! Project activity and target rows into their actual solver representation.
use super::ProductionFrame;
use crate::state::read::ReadRow;
use crate::{
    ExternalInput, FlowTarget, MechanicEntry, MechanicId, RuntimeError, TargetExpression,
    TargetTerm,
};
use metatorio_production::{BalanceModel, TargetSpec};
use metatorio_solver::{IndexKey, LpSolver, Sparse as Flow};
use std::collections::HashMap;

// File import repairs duplicate IDs, but a caller can supply a table directly.
// The LP and reports address only enabled rows. A draft must never replace
// a real column's cost, location or budget coefficients in this index.
pub(crate) fn enabled_by_id<M>(
    rows: &[MechanicEntry<M>],
) -> Result<HashMap<MechanicId, &M>, RuntimeError> {
    let mut index = HashMap::with_capacity(rows.len());
    for row in rows {
        let (id, enabled, row) = (row.id, row.enabled, &row.mechanic);
        if enabled && index.insert(id, row).is_some() {
            return Err(RuntimeError::InvalidValue(format!(
                "启用的机制编号 #{} 重复，无法唯一对应求解用量和预算，请为这些机制分配不同编号",
                id.0
            )));
        }
    }
    Ok(index)
}

/// Borrow the exact same balance support from a World table or a detached
/// solve frame. A zero direct order is an equality. A zero coefficient is
/// editable but cannot introduce a location, quality or conversion grade.
pub(crate) fn balance_keys<'a, F: 'a>(
    inputs: impl Iterator<Item = &'a ExternalInput<F>>,
    orders: impl Iterator<Item = &'a FlowTarget<F>>,
    terms: impl Iterator<Item = &'a TargetTerm<F>>,
) -> impl Iterator<Item = &'a F> {
    inputs
        .map(|p| &p.flow)
        .chain(orders.map(|t| &t.flow))
        .chain(terms.filter_map(TargetTerm::active_flow))
}

impl<I, S, M, F> ProductionFrame<I, S, MechanicEntry<M>, F> {
    /// Borrow the same row view as the live World. No projection back to
    /// document or reconstruction of component values during planning.
    pub(crate) fn enabled_rows<'a>(&'a self) -> impl Iterator<Item = ReadRow<'a>>
    where
        ReadRow<'a>: From<&'a MechanicEntry<M>>,
    {
        self.mechanics
            .iter()
            .filter(|entry| entry.enabled)
            .map(ReadRow::from)
    }

    pub(crate) fn balance_keys(&self) -> impl Iterator<Item = &F> {
        balance_keys(
            self.external_inputs.iter(),
            self.targets.iter(),
            self.target_expressions.iter().flat_map(|e| &e.terms),
        )
    }

    /// Direct orders in the exact coordinates used by a solve. Multiple
    /// orders may cancel, but a net zero remains an explicit equality.
    pub fn direct_targets(&self) -> Flow<F>
    where
        F: IndexKey,
    {
        targets(&self.targets)
    }

    /// Compile the shared order side once, before adding physical columns.
    /// Direct RHS slots precede expression slots in both edit caches.
    pub(crate) fn balances<R: IndexKey>(
        &self,
        solver: LpSolver,
        direct: Flow<F>,
        sources: Flow<F>,
    ) -> Result<BalanceModel<F, R>, RuntimeError>
    where
        F: IndexKey,
    {
        let mut model = BalanceModel::from_targets(direct);
        append_expressions(&mut model.target, &self.target_expressions)?;
        model.sources = sources;
        model.strict_source = self.strict_source;
        model.strict_sink = self.strict_sink;
        model.solver = solver;
        Ok(model)
    }

    /// Materialize only enabled physical rows. Multiple active bindings
    /// of one identifier would make load and budget attribution ambiguous.
    pub fn enabled_by_id(&self) -> Result<HashMap<MechanicId, &M>, RuntimeError> {
        enabled_by_id(&self.mechanics)
    }
}

/// Direct orders are additive. Preserve the first occurrence of each LP row
/// (including a zero total), but never let a visual move change its amount.
fn targets<F: IndexKey>(rows: &[FlowTarget<F>]) -> Flow<F> {
    merged_targets(rows).0
}

pub(super) fn merged_targets<F: IndexKey>(rows: &[FlowTarget<F>]) -> (Flow<F>, Option<MergeOrder>) {
    let mut target = Flow::default();
    let order = MergeOrder::group(rows, |row| {
        target
            .get_index_of(&row.flow)
            .unwrap_or_else(|| target.insert_full(row.flow.clone(), row.amount).0)
    });
    if let Some(order) = &order {
        order.merge(
            |i| rows[i].amount,
            |slot, total| *target.get_index_mut(slot).unwrap().1 = total,
        );
    }
    (target, order)
}

/// The prepared matrix owns the per-key slots. Amounts may change, so only
/// group row indices here. No extra allocation if every key occurs once.
#[derive(Debug)]
pub(super) struct MergeOrder {
    first: Vec<usize>,
    extra: Vec<(usize, usize)>, // (LP row, original order index)
}

impl MergeOrder {
    fn group<'a, F>(
        rows: &'a [FlowTarget<F>],
        mut slot: impl FnMut(&'a FlowTarget<F>) -> usize,
    ) -> Option<Self> {
        let mut groups = None;
        for (i, row) in rows.iter().enumerate() {
            let key = slot(row);
            if i == key {
                continue;
            }
            // Before the first repeat, each input created its own LP row.
            let order = groups.get_or_insert_with(|| Self {
                first: (0..i).collect(),
                extra: Vec::new(),
            });
            if key == order.first.len() {
                order.first.push(i);
            } else {
                order.extra.push((key, i));
            }
        }
        let mut order = groups?;
        order.extra.sort_unstable_by_key(|&(slot, _)| slot);
        Some(order)
    }

    /// A prepared universe is returned after its input map has been consumed.
    pub(super) fn for_template<F: IndexKey>(rows: &[FlowTarget<F>], direct: usize) -> Option<Self> {
        if rows.len() == direct {
            return None;
        }
        let mut slots = HashMap::with_capacity(direct);
        let order = Self::group(rows, |row| {
            let next = slots.len();
            *slots.entry(&row.flow).or_insert(next)
        });
        debug_assert_eq!(direct, slots.len());
        order
    }

    fn merge(&self, amount: impl Fn(usize) -> f64, mut store: impl FnMut(usize, f64)) {
        let mut terms = Vec::new();
        for group in self.extra.chunk_by(|a, b| a.0 == b.0) {
            let (slot, second) = group[0];
            let first = amount(self.first[slot]);
            let total = if group.len() == 1 {
                first + amount(second)
            } else {
                terms.clear();
                terms.push(first);
                terms.extend(group.iter().map(|&(_, i)| amount(i)));
                demand_sum(&mut terms)
            };
            store(slot, total);
        }
    }

    pub(super) fn rhs(&self, values: &[f64]) -> Vec<f64> {
        let mut result = Vec::with_capacity(values.len() - self.extra.len());
        result.extend(self.first.iter().map(|&i| values[i]));
        self.merge(|i| values[i], |slot, total| result[slot] = total);
        // Expression constants are independent equations, never merged.
        result.extend_from_slice(&values[self.first.len() + self.extra.len()..]);
        result
    }
}

fn demand_sum(terms: &mut [f64]) -> f64 {
    // Keep an invalid draft invalid even when opposing signs would cancel.
    if terms.iter().any(|x| !x.is_finite()) {
        return f64::NAN;
    }
    terms.sort_unstable_by(f64::total_cmp);
    let mut sum = metatorio_solver::CompensatedSum::default();
    let mut remaining = &*terms;
    while !remaining.is_empty() {
        // Take the largest magnitude of the opposite sign when possible.
        // Grouping all negative terms first can overflow before cancellation.
        let (next, rest) = if sum.value() < 0. {
            remaining.split_last().unwrap()
        } else {
            remaining.split_first().unwrap()
        };
        sum.add(*next);
        remaining = rest;
    }
    sum.value()
}

/// Only nonzero terms own a balance. Keep empty equations (even 0 = 1)
/// and reject duplicates on the original rows before sparsification.
pub(crate) fn append_expressions<F: IndexKey>(
    expressions: &mut Vec<TargetSpec<F>>,
    rows: &[TargetExpression<F>],
) -> Result<(), RuntimeError> {
    expressions.reserve(rows.len());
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
        }
        coefficients.retain(|_, value| *value != 0.);
        expressions.push(TargetSpec {
            constant: row.constant,
            coefficients,
        });
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use metatorio_production::{FailureReason, ProductionSolution};

    #[test]
    fn expression_support_is_exact_and_duplicates_are_checked_before_sparsifying() {
        let term = |flow: &'static str, coefficient| crate::TargetTerm {
            flow,
            coefficient,
            ..Default::default()
        };
        let mut row = TargetExpression {
            constant: 1.,
            terms: vec![term("unused", -0.), term("small", 1e-33)],
            ..Default::default()
        };
        let compile = |row: &TargetExpression<&'static str>| {
            let mut equations = Vec::new();
            append_expressions(&mut equations, std::slice::from_ref(row))?;
            Ok::<_, RuntimeError>(equations)
        };
        let frozen = compile(&row).unwrap();
        assert_eq!(frozen[0].coefficients.len(), 1);
        assert_eq!(frozen[0].coefficients["small"], 1e-33);
        row.terms[1] = term("unused", 1.);
        assert!(matches!(
            compile(&row),
            Err(RuntimeError::DuplicateExpressionFlow)
        ));
        row.terms.pop();
        let frozen = compile(&row).unwrap();
        assert!(frozen[0].coefficients.is_empty());
        assert_eq!(frozen[0].constant, 1.);
    }

    fn order(flow: &'static str, amount: f64) -> FlowTarget<&'static str> {
        FlowTarget {
            flow,
            amount,
            ..Default::default()
        }
    }

    #[test]
    fn tiny_residuals_survive_every_order_even_when_one_sign_alone_would_overflow() {
        fn permutations(rows: &mut [f64], at: usize, expected: f64) {
            if at == rows.len() {
                let orders: Vec<_> = rows.iter().map(|&amount| order("ore", amount)).collect();
                assert_eq!(
                    targets(&orders)["ore"].to_bits(),
                    expected.to_bits(),
                    "{rows:?}"
                );
                return;
            }
            for i in at..rows.len() {
                rows.swap(at, i);
                permutations(rows, at + 1, expected);
                rows.swap(at, i);
            }
        }
        permutations(&mut [1e16, -1e16, 1., 2.], 0, 3.);
        permutations(&mut [1e200, 1e-200, -1e200, 123., -123.], 0, 1e-200);
        let m = f64::MAX;
        permutations(&mut [-m, -m, m, m, -1e-200], 0, -1e-200);
    }

    #[test]
    fn cold_and_prepared_rows_keep_first_seen_keys_zero_totals_and_equation_offsets() {
        let mut rows = [
            order("z", 1.),
            order("z", -1.),
            order("a", 1e16),
            order("b", 0.),
            order("a", 1e-50),
            order("a", -1e16),
            order("b", 4.),
        ];
        assert!(merged_targets(&rows[1..4]).1.is_none());
        let (cold, direct) = merged_targets(&rows);
        assert_eq!(cold.keys().copied().collect::<Vec<_>>(), ["z", "a", "b"]);
        assert_eq!(cold.values().copied().collect::<Vec<_>>(), [0., 1e-50, 4.]);
        let located = MergeOrder::for_template(&rows, cold.len()).unwrap();
        // Repricing changes the sort order within a group, never the bound slot.
        rows[2].amount = -2.;
        rows[4].amount = 1.;
        rows[5].amount = 4.;
        let mut values = rows.map(|r| r.amount).to_vec();
        values.extend([-4., 0.25]);
        for prepared in [direct.unwrap(), located] {
            assert_eq!(prepared.rhs(&values), [0., 3., 4., -4., 0.25]);
        }
    }

    #[test]
    fn invalid_or_overflowing_demand_cannot_be_hidden_by_a_merge() {
        for amounts in [
            vec![f64::MAX, f64::MAX],
            vec![f64::MAX, f64::MAX, -1.],
            vec![f64::INFINITY, f64::NEG_INFINITY, 1.],
            vec![1., f64::NAN, -1.],
        ] {
            let rows: Vec<_> = amounts.iter().map(|&x| order("x", x)).collect();
            let (cold, prepared) = merged_targets(&rows);
            assert!(!prepared.unwrap().rhs(&amounts)[0].is_finite());
            let model = BalanceModel::<_, &str>::new_simple(cold, Default::default());
            assert!(matches!(
                model.solve(),
                ProductionSolution::NotSolved {
                    reason: FailureReason::InvalidModel,
                    ..
                }
            ));
        }
    }
}
