//! Identity of a priced *external* resource. Conversion edges, overlapping
//! temperature intervals and transport routes never make prices aliases.
//! Only the historical ungraded Heat input maps to the HeatSupply LP row.
use crate::{
    ExternalInput, ExternalInputId, ExternalPrice, LocatedExternalInput, ProjectDocument,
    RuntimeError,
};
use metatorio_core::{DualVar, LocatedDualVar};
use metatorio_solver::AIndexMap;
use std::{borrow::Cow, collections::HashMap, hash::Hash};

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
    rows: impl Iterator<Item = &'a T>,
    id: ExternalInputId,
    flow: &T::Flow,
) -> Result<(), RuntimeError> {
    if let Some(row) = find(rows, flow)
        && row.id() != id
    {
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
pub(crate) fn explicit_prices<T: Entry>(
    rows: &[T],
) -> Result<metatorio_solver::Flow<T::Flow>, RuntimeError> {
    let mut prices = metatorio_solver::Flow::default();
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

/// Compatibility *only at import*. Historical IndexMap::insert used the
/// first position and last value. Preserve both, protect the source from
/// autosave, and tell the reader exactly which effective price survived.
fn coalesce<T: Entry>(rows: &mut Vec<T>, label: &str, notices: &mut Vec<String>) -> usize {
    if rows.len() < 2 {
        return 0;
    }
    // Limit detailed notices, not the number of prices that are migrated.
    const DETAILS_PER_PROJECT: usize = 32;
    let mut first = HashMap::new();
    let mut prices = Vec::with_capacity(rows.len());
    let mut repeated = Vec::new();
    let mut count = 0;
    for (i, row) in rows.iter().enumerate() {
        let index = *first.entry(row.flow().supply_key()).or_insert(i);
        prices.push((i == index).then(|| row.price()));
        if index != i {
            prices[index] = Some(row.price());
            count += 1;
            if notices.len() + repeated.len() < DETAILS_PER_PROJECT {
                repeated.push((index, i));
            }
        }
    }
    if count == 0 {
        return 0;
    }
    for (first, other) in repeated {
        let kept = rows[first].id().0;
        let dropped = rows[other].id().0;
        let effective = prices[first].unwrap();
        notices.push(format!(
            "{label} 的外供 #{kept} 与 #{dropped} 重复（{}、{}），已合并到 #{kept}，保留旧工程实际生效的价格 {effective}。",
            rows[first].price(), rows[other].price()
        ));
    }
    let mut prices = prices.into_iter();
    rows.retain_mut(|row| match prices.next().unwrap() {
        Some(price) => {
            row.set_price(price);
            true
        }
        None => false,
    });
    count
}

pub(crate) fn normalize(project: &mut ProjectDocument) -> Vec<crate::Diagnostic> {
    let mut notices = Vec::new();
    let mut count = 0;
    for f in &mut project.factories {
        count += coalesce(&mut f.external_inputs, &f.name, &mut notices);
    }
    for u in &mut project.universes {
        count += coalesce(&mut u.external_inputs, &u.name, &mut notices);
    }
    if count > 0 {
        notices.push(format!(
            "项目「{}」已合并 {count} 条重复外供，列出其中 {} 条。原文件保留，请将结果另存。",
            project.name,
            notices.len()
        ));
    }
    notices
        .into_iter()
        .map(|message| crate::Diagnostic::new("merged-external-price", message))
        .collect()
}
