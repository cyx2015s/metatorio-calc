//! Identity of a priced *external* resource. Conversion edges, overlapping
//! temperature intervals and transport routes never make prices aliases.
//! Only the historical ungraded Heat input maps to the HeatSupply LP row.
use metatorio_json::named_input;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ExternalPrice {
    #[serde(deserialize_with = "named_input")]
    #[cfg_attr(feature="specta", specta(type = Resource))]
    pub resource: Resource,
    pub penalty: f64,
}
use crate::{ExternalInput, RuntimeError};
use metatorio_core::resource::{FlowView, Resource};
use metatorio_core::{DualVar, Location};
use metatorio_sparse::AIndexMap;

pub fn duplicate_price(message: String) -> RuntimeError {
    RuntimeError::Diagnostic(Box::new(crate::Diagnostic::new(
        "duplicate-external-price",
        message,
    )))
}

/// Validate the complete batch before allocating IDs or touching the document.
/// Repeated identical quotes are idempotent. The caller must resolve conflicts.
pub fn check_prices<'a, F: FlowView + 'a>(
    prices: impl IntoIterator<Item = (&'a F, f64)>,
) -> Result<(), RuntimeError> {
    price_keys(
        prices
            .into_iter()
            .map(|(key, cost)| (key.supply_key(), cost)),
    )
    .map(drop)
}

type SupplyKey<'a> = (
    Option<&'a Location>,
    &'a DualVar,
    &'a metatorio_core::dimensions::Dimensions,
);

fn price_keys<'a>(
    prices: impl IntoIterator<Item = (SupplyKey<'a>, f64)>,
) -> Result<AIndexMap<SupplyKey<'a>, (usize, f64)>, RuntimeError> {
    let mut seen = AIndexMap::default();
    for (i, (flow, price)) in prices.into_iter().enumerate() {
        if !price.is_finite() || price < 0.0 {
            return Err(RuntimeError::InvalidValue(format!(
                "第 {} 项外供价格必须为非负有限数",
                i + 1
            )));
        }
        let (first, previous) = *seen.entry(flow).or_insert((i + 1, price));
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
pub fn explicit_prices<'a>(
    rows: impl IntoIterator<Item = &'a ExternalInput<Resource>, IntoIter: ExactSizeIterator>,
) -> Result<metatorio_sparse::Sparse<Resource>, RuntimeError> {
    let rows = rows.into_iter();
    let mut prices = metatorio_sparse::Sparse::default();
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
pub(crate) fn source_prices(
    quotes: &[ExternalInput<Resource>],
    natural: impl IntoIterator<Item = Resource>,
) -> Result<metatorio_sparse::Sparse<Resource>, RuntimeError> {
    let mut prices = explicit_prices(quotes)?;
    for key in natural {
        prices.entry(key).or_insert(0.);
    }
    Ok(prices)
}

/// Unlike Add, an explicit price edit may update an existing row. Keep its
/// document ID, flow spelling, and position. New rows follow request order.
pub fn price_edits<'a, K>(
    rows: impl Iterator<Item = (K, &'a Resource)>,
    prices: &[ExternalPrice],
    default: Option<&Location>,
) -> Result<Vec<(usize, Option<K>)>, RuntimeError> {
    // Index the request, not all existing inputs. Validation completes
    // before the first write. An alias takes the first request's spelling.
    let keys = price_keys(
        prices
            .iter()
            .map(|p| (p.resource.supply_key_at(default), p.penalty)),
    )?;
    let mut edits: Vec<_> = keys.values().map(|&(line, _)| (line - 1, None)).collect();
    let mut remaining = keys.len();
    for (id, row) in rows {
        if let Some(index) = keys.get_index_of(&row.supply_key_at(default))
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
