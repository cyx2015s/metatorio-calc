//! Identity of a priced *external* resource. Conversion edges, overlapping
//! temperature intervals and transport routes never make prices aliases.
//! Only the historical ungraded Heat input maps to the HeatSupply LP row.
use crate::{ExternalInput, ExternalPrice, RuntimeError, flow::FlowKey};
use metatorio_solver::AIndexMap;
use std::borrow::Cow;

pub(crate) fn find<'a, F: FlowKey>(
    mut rows: impl Iterator<Item = &'a ExternalInput<F>>,
    flow: &F,
) -> Option<&'a ExternalInput<F>> {
    let key = flow.purchase_port();
    rows.find(|row| row.flow.purchase_port() == key)
}

fn duplicate_price(message: String) -> RuntimeError {
    RuntimeError::Diagnostic(Box::new(crate::Diagnostic::new(
        "duplicate-external-price",
        message,
    )))
}

pub(crate) fn check_move<'a, F: FlowKey>(
    other_rows: impl Iterator<Item = &'a ExternalInput<F>>,
    flow: &F,
) -> Result<(), RuntimeError> {
    if let Some(row) = find(other_rows, flow) {
        return Err(duplicate_price(format!(
            "该资源已有外供 #{}，价格为 {}。请编辑已有价格或先删除重复行。",
            row.id.0, row.penalty
        )));
    }
    Ok(())
}

/// Validate the complete batch before allocating IDs or touching the document.
/// Repeated identical quotes are idempotent. The caller must resolve conflicts.
pub fn check_prices<'a, F: FlowKey>(
    prices: impl IntoIterator<Item = (&'a F, f64)>,
) -> Result<(), RuntimeError> {
    price_keys(prices).map(drop)
}

fn price_keys<'a, F: FlowKey>(
    prices: impl IntoIterator<Item = (&'a F, f64)>,
) -> Result<AIndexMap<Cow<'a, F>, (usize, f64)>, RuntimeError> {
    let mut seen = AIndexMap::default();
    for (i, (flow, price)) in prices.into_iter().enumerate() {
        if !price.is_finite() || price < 0.0 {
            return Err(RuntimeError::InvalidValue(format!(
                "第 {} 项外供价格必须为非负有限数",
                i + 1
            )));
        }
        let (first, previous) = *seen.entry(flow.purchase_port()).or_insert((i + 1, price));
        if previous != price {
            return Err(duplicate_price(format!(
                "第 {first} 和第 {} 项外供是同一资源，价格 {previous} 与 {price} 冲突。请只指定一个价格。",
                i + 1
            )));
        }
    }
    Ok(seen)
}

/// Final boundary for callers that assembled snapshots directly, bypassing
/// import and dispatch. A duplicate must never become "last write wins" in
/// the LP, even when the two values happen to agree.
pub(crate) fn explicit_prices<'a, F: FlowKey>(
    rows: impl IntoIterator<Item = &'a ExternalInput<F>, IntoIter: ExactSizeIterator>,
) -> Result<metatorio_solver::Sparse<F>, RuntimeError> {
    let rows = rows.into_iter();
    let mut prices = metatorio_solver::Sparse::default();
    prices.reserve(rows.len());
    for row in rows {
        if !row.penalty.is_finite() || row.penalty < 0.0 {
            return Err(RuntimeError::InvalidValue(format!(
                "外供 #{} 的价格必须为非负有限数",
                row.id.0
            )));
        }
        if prices
            .insert(row.flow.purchase_port().into_owned(), row.penalty)
            .is_some()
        {
            return Err(duplicate_price(format!(
                "外供 #{} 对同一资源重复定价，请先合并。",
                row.id.0
            )));
        }
    }
    Ok(prices)
}

/// The same purchase schedule applies to manual solves, candidate
/// pricing, analysis and replay. A listed natural resource remains free
/// under strict supply unless this exact resource was explicitly priced.
pub(crate) fn source_prices<F: FlowKey>(
    quotes: &[ExternalInput<F>],
    natural: impl IntoIterator<Item = F>,
) -> Result<metatorio_solver::Sparse<F>, RuntimeError> {
    let mut prices = explicit_prices(quotes)?;
    for key in natural {
        prices.entry(key).or_insert(0.);
    }
    Ok(prices)
}

/// Unlike Add, an explicit price edit may update an existing row. Keep its
/// document ID, flow spelling, and position. New rows follow request order.
pub(crate) fn price_edits<'a, F: FlowKey, K>(
    rows: impl Iterator<Item = (K, &'a ExternalInput<F>)>,
    prices: &[ExternalPrice<F>],
) -> Result<Vec<(usize, Option<K>)>, RuntimeError> {
    // Index the request, not all existing inputs. Validation completes
    // before the first write. An alias takes the first request's spelling.
    let keys = price_keys(prices.iter().map(|p| (&p.flow, p.penalty)))?;
    let mut edits: Vec<_> = keys.values().map(|&(line, _)| (line - 1, None)).collect();
    let mut remaining = keys.len();
    for (id, row) in rows {
        if let Some(index) = keys.get_index_of(&row.flow.purchase_port())
            && edits[index].1.is_none()
        {
            edits[index].1 = Some(id);
            remaining -= 1;
            if remaining == 0 {
                break;
            }
        }
    }
    Ok(edits)
}
