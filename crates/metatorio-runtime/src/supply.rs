//! Identity of a priced *external* resource. Conversion edges, overlapping
//! temperature intervals and transport routes never make prices aliases.
//! Only the historical ungraded Heat input maps to the HeatSupply LP row.
use crate::{ExternalInput, ExternalInputId, ExternalPrice, LocatedExternalInput, RuntimeError};
use metatorio_core::{DualVar, LocatedDualVar};
use metatorio_solver::AIndexMap;
use std::{borrow::Cow, hash::Hash};

pub trait SupplyFlow: Clone + Eq + Hash {
    fn supply_key(&self) -> Cow<'_, Self>;
}

impl SupplyFlow for DualVar {
    fn supply_key(&self) -> Cow<'_, Self> {
        match self {
            DualVar::Heat => Cow::Borrowed(&DualVar::HeatSupply),
            _ => Cow::Borrowed(self),
        }
    }
}

impl SupplyFlow for LocatedDualVar {
    fn supply_key(&self) -> Cow<'_, Self> {
        let flow = self.flow.supply_key();
        if flow.as_ref() == &self.flow {
            Cow::Borrowed(self)
        } else {
            Cow::Owned(Self {
                location: self.location.clone(),
                flow: flow.into_owned(),
            })
        }
    }
}

/// The two existing wire shapes have different deserialization defaults.
/// Share the price rules without changing either persistent representation.
pub(crate) trait Entry: Clone {
    type Flow: SupplyFlow;
    fn id(&self) -> ExternalInputId;
    fn id_mut(&mut self) -> &mut ExternalInputId;
    fn flow(&self) -> &Self::Flow;
    fn flow_mut(&mut self) -> &mut Self::Flow;
    fn price(&self) -> f64;
    fn set_price(&mut self, value: f64) -> bool;
    fn new(id: ExternalInputId, price: ExternalPrice<Self::Flow>) -> Self;
}

macro_rules! entry {
    ($ty:ty, $flow:ty) => {
        impl Entry for $ty {
            type Flow = $flow;
            fn id(&self) -> ExternalInputId {
                self.id
            }
            fn id_mut(&mut self) -> &mut ExternalInputId {
                &mut self.id
            }
            fn flow_mut(&mut self) -> &mut Self::Flow {
                &mut self.flow
            }
            fn flow(&self) -> &Self::Flow {
                &self.flow
            }
            fn price(&self) -> f64 {
                self.penalty
            }
            fn set_price(&mut self, value: f64) -> bool {
                std::mem::replace(&mut self.penalty, value) != value
            }
            fn new(id: ExternalInputId, price: ExternalPrice<Self::Flow>) -> Self {
                Self {
                    id,
                    flow: price.flow,
                    penalty: price.penalty,
                }
            }
        }
    };
}
entry!(ExternalInput, DualVar);
entry!(LocatedExternalInput, LocatedDualVar);

pub(crate) fn find<'a, T: Entry + 'a>(
    mut rows: impl Iterator<Item = &'a T>,
    flow: &T::Flow,
) -> Option<&'a T> {
    let key = flow.supply_key();
    rows.find(|row| row.flow().supply_key() == key)
}

pub(crate) fn check_move<'a, T: Entry + 'a>(
    other_rows: impl Iterator<Item = &'a T>,
    flow: &T::Flow,
) -> Result<(), RuntimeError> {
    if let Some(row) = find(other_rows, flow) {
        return Err(RuntimeError::InvalidValue(format!(
            "该资源已有外供 #{}，价格为 {}。请编辑已有价格或先删除重复行。",
            row.id().0,
            row.price()
        )));
    }
    Ok(())
}

/// Validate the complete batch before allocating IDs or touching the document.
/// Repeated identical quotes are idempotent. The caller must resolve conflicts.
pub fn check_prices<'a, F: SupplyFlow + 'a>(
    prices: impl IntoIterator<Item = (&'a F, f64)>,
) -> Result<(), RuntimeError> {
    price_keys(prices).map(drop)
}

fn price_keys<'a, F: SupplyFlow + 'a>(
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
        let (first, previous) = *seen.entry(flow.supply_key()).or_insert((i + 1, price));
        if previous != price {
            return Err(RuntimeError::InvalidValue(format!(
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
pub(crate) fn explicit_prices<'a, T: Entry + 'a>(
    rows: impl IntoIterator<Item = &'a T, IntoIter: ExactSizeIterator>,
) -> Result<metatorio_solver::Sparse<T::Flow>, RuntimeError> {
    let rows = rows.into_iter();
    let mut prices = metatorio_solver::Sparse::default();
    prices.reserve(rows.len());
    for row in rows {
        if !row.price().is_finite() || row.price() < 0.0 {
            return Err(RuntimeError::InvalidValue(format!(
                "外供 #{} 的价格必须为非负有限数",
                row.id().0
            )));
        }
        if prices
            .insert(row.flow().supply_key().into_owned(), row.price())
            .is_some()
        {
            return Err(RuntimeError::InvalidValue(format!(
                "外供 #{} 对同一资源重复定价，请先合并。",
                row.id().0
            )));
        }
    }
    Ok(prices)
}

/// Unlike Add, an explicit price edit may update an existing row. Keep its
/// document ID, flow spelling, and position. New rows follow request order.
pub(crate) fn price_edits<'a, T: Entry + 'a, K>(
    rows: impl Iterator<Item = (K, &'a T)>,
    prices: &[ExternalPrice<T::Flow>],
) -> Result<Vec<(usize, Option<K>)>, RuntimeError> {
    // Index the request, not all existing inputs. Validation completes
    // before the first write. An alias takes the first request's spelling.
    let keys = price_keys(prices.iter().map(|p| (&p.flow, p.penalty)))?;
    let mut edits: Vec<_> = keys.values().map(|&(line, _)| (line - 1, None)).collect();
    let mut remaining = keys.len();
    for (id, row) in rows {
        if let Some(index) = keys.get_index_of(&row.flow().supply_key())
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
