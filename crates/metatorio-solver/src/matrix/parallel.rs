//! Given Ax = b, use (C - qA)x ≥ d - qb in place of Cx ≥ d. For example
//! x+y=1 and x+(1+t)y≥1+t/2 require y≥1/2 even for tiny t. The pivot must be
//! an unchanged equality and both supports must match exactly. A reversible
//! binary shift and Sterbenz's lemma make the subtractions exact. Proximity
//! only chooses candidates. No coefficient is discarded by magnitude.

use super::{ParsedRow, Row};
use crate::numerics::{Measure, Sum, reciprocal_binade};
use crate::{AIndexMap, AIndexSet, Error, LpSolution};

#[derive(Default, Clone, Copy)]
pub struct Signature {
    first: usize,
    last: usize,
    count: usize,
    lead: f64,
}

impl Signature {
    pub fn observe(&mut self, column: usize, value: f64) {
        if self.count == 0 {
            self.first = column;
            self.lead = value;
        }
        self.count += 1;
        self.last = column;
    }

    fn packed(row: &ParsedRow) -> Self {
        let Some(&(first, lead)) = row.terms.first() else {
            return Self::default();
        };
        Self {
            first,
            lead,
            count: row.terms.len(),
            last: row.terms.last().unwrap().0,
        }
    }

    fn key(self) -> (usize, usize, usize) {
        (self.first, self.last, self.count)
    }
}

/// One pivot per signature. A collision can miss an opportunity but cannot
/// affect correctness: both storage layouts check the full support.
pub struct Pivots(AIndexMap<(usize, usize, usize), (usize, f64)>);

impl Pivots {
    pub fn new(rows: impl Iterator<Item = (Row, Signature)>) -> Self {
        let mut pivots = AIndexMap::default();
        for (i, (bound, s)) in rows.enumerate() {
            if s.count >= 2 && matches!(bound, Row::Equal(_)) {
                pivots.entry(s.key()).or_insert((i, s.lead));
            }
        }
        Self(pivots)
    }

    pub fn candidate(&self, index: usize, s: Signature) -> Option<Shift> {
        let &(pivot, lead) = self.0.get(&s.key())?;
        let ratio = s.lead / lead;
        if index == pivot || !ratio.is_normal() {
            return None;
        }
        let factor = 2f64.powi(ratio.abs().log2().round() as i32).copysign(ratio);
        if !factor.is_normal() {
            return None;
        }
        let shift = Shift { pivot, factor };
        shift.delta(s.lead, lead)?;
        Some(shift)
    }
}

#[derive(Clone, Copy, Debug)]
pub struct Shift {
    pub pivot: usize,
    pub factor: f64,
}

impl Shift {
    pub fn delta(self, value: f64, pivot: f64) -> Option<f64> {
        let shifted = pivot * self.factor;
        if shifted / self.factor != pivot || !shifted.is_finite() {
            return None;
        }
        let delta = value - shifted;
        (delta.abs() <= value.abs() * 1e-5).then_some(delta)
    }
}

/// Only potentially sensitive rows need revisiting after an RHS edit.
#[derive(Debug)]
pub(crate) struct Candidates(Vec<(usize, Shift, f64)>);

impl Candidates {
    pub(crate) fn find(
        rows: &[ParsedRow],
        parameters: Option<&AIndexSet<usize>>,
    ) -> Result<Self, Error> {
        let mut pairs = Vec::new();
        if rows.len() < 2 || !rows.iter().any(|r| r.is_equality && r.terms.len() >= 2) {
            return Ok(Self(pairs));
        }
        let pivots = Pivots::new(rows.iter().map(|r| (r.bound(), Signature::packed(r))));
        'rows: for (i, row) in rows.iter().enumerate() {
            if i.is_multiple_of(4096) {
                crate::control::check_cancelled().map_err(Error::Str)?;
            }
            let Some(s) = pivots.candidate(i, Signature::packed(row)) else {
                continue;
            };
            let pivot = &rows[s.pivot];
            let variable = parameters
                .is_some_and(|selected| selected.contains(&i) || selected.contains(&s.pivot));
            let rhs = s.delta(row.rhs, pivot.rhs);
            if rhs.is_none() && !variable {
                continue;
            }
            let mut peak = 0_f64;
            for (&(j, a), &(k, b)) in row.terms.iter().zip(&pivot.terms) {
                let Some(d) = s.delta(a, b) else {
                    continue 'rows;
                };
                if j != k {
                    continue 'rows;
                }
                peak = peak.max(d.abs());
            }
            if variable || peak > 0. || rhs != Some(0.) {
                pairs.push((i, s, peak));
            }
        }
        Ok(Self(pairs))
    }

    pub(crate) fn apply(&self, rows: &mut [ParsedRow]) -> Result<Reduction, Error> {
        let mut changed = Vec::new();
        for &(i, shift, peak) in &self.0 {
            crate::control::check_cancelled().map_err(Error::Str)?;
            let pivot = &rows[shift.pivot];
            let row = &rows[i];
            let Some(rhs) = shift.delta(row.rhs, pivot.rhs) else {
                continue;
            };
            if peak == 0. && rhs == 0. {
                continue;
            }
            let unit = reciprocal_binade(peak.max(rhs.abs()));
            let scale = |v: f64| {
                let scaled = unit * v;
                if scaled.is_finite() && scaled / unit == v {
                    Ok(scaled)
                } else {
                    Err(Error::UnsupportedModel(
                        "parallel row scaling loses significance".into(),
                    ))
                }
            };
            let mut terms = Vec::new();
            for (&(j, a), &(_, b)) in row.terms.iter().zip(&pivot.terms) {
                let d = a - shift.factor * b;
                if d != 0. {
                    terms.push((j, scale(d)?));
                }
            }
            let adjusted = ParsedRow {
                is_equality: row.is_equality,
                rhs: scale(rhs)?,
                terms,
            };
            let original = std::mem::replace(&mut rows[i], adjusted);
            changed.push(Change {
                index: i,
                shift,
                unit,
                original,
            });
        }
        Ok(Reduction(changed))
    }

    /// A pivot edit can also move the RHS of a *non-parameter* row, even
    /// an inequality. Keep the frozen matrix if exactly the same basis
    /// still applies. Otherwise the caller must recompile from native rows.
    pub(super) fn retarget(
        &self,
        rows: &[ParsedRow],
        reduction: &Reduction,
        selected: &AIndexSet<usize>,
        rhs: &[f64],
        updates: &mut Vec<(usize, f64)>,
    ) -> bool {
        for &(i, shift, peak) in &self.0 {
            let slot = selected.get_index_of(&i);
            let pivot = selected.get_index_of(&shift.pivot);
            if slot.is_none() && pivot.is_none() {
                continue;
            }
            let old = reduction.change(i);
            let native = old.map_or(&rows[i], |c| &c.original);
            let delta = shift.delta(
                slot.map_or(native.rhs, |k| rhs[k]),
                pivot.map_or(rows[shift.pivot].rhs, |k| rhs[k]),
            );
            let Some(old) = old else {
                if delta.is_some_and(|d| d != 0. || peak != 0.) {
                    return false;
                }
                continue;
            };
            let Some(delta) = delta else { return false };
            let scaled = old.unit * delta;
            if !scaled.is_finite() || scaled / old.unit != delta {
                return false;
            }
            if let Some(k) = slot {
                updates[k].1 = scaled;
            } else {
                updates.push((i, scaled));
            }
        }
        true
    }
}

#[derive(Debug)]
struct Change {
    index: usize,
    shift: Shift,
    unit: f64,
    original: ParsedRow,
}

/// Aside from rows actually replaced, no second matrix survives.
#[derive(Debug)]
pub(crate) struct Reduction(Vec<Change>);

impl Reduction {
    pub(crate) fn apply(rows: &mut [ParsedRow]) -> Result<Self, Error> {
        Candidates::find(rows, None)?.apply(rows)
    }

    fn change(&self, index: usize) -> Option<&Change> {
        let i = self.0.binary_search_by_key(&index, |r| r.index).ok()?;
        Some(&self.0[i])
    }

    pub(crate) fn original(&self, index: usize) -> Option<&ParsedRow> {
        self.change(index).map(|change| &change.original)
    }

    pub(super) fn restore(&self, rows: &mut [ParsedRow]) {
        for change in &self.0 {
            rows[change.index].clone_from(&change.original);
        }
    }

    pub(crate) fn verify(&self, point: &LpSolution) -> Result<(), Error> {
        self.verify_with(point, |_| None)
    }

    pub(super) fn verify_with(
        &self,
        point: &LpSolution,
        parameter: impl Fn(usize) -> Option<f64>,
    ) -> Result<(), Error> {
        for change in &self.0 {
            let mut total = Measure::default();
            for &(j, a) in &change.original.terms {
                total.add(a * point.values[j]);
            }
            let mut bound = change.original.bound();
            if let Some(rhs) = parameter(change.index) {
                bound = bound.with_rhs(rhs);
            }
            if !bound.accepts(total.value(), total.volume) {
                return Err(Error::Str(format!(
                    "original LP row {} failed after conditioning",
                    change.index
                )));
            }
        }
        Ok(())
    }

    /// For a transformed row u(C - qA), its native marginal is uπ and the
    /// unchanged equality's marginal must also receive -quπ.
    pub(crate) fn restore_prices(&self, prices: &mut [f64]) {
        restore_prices(prices, self.0.iter().map(|c| (c.index, c.shift, c.unit)));
    }
}

/// Undo the transpose of each row operation `(row - factor * pivot) * unit`.
/// Indices refer to this price vector. Each pivot is an unchanged equality.
/// Changes to the same pivot are summed before adding its original price.
pub fn restore_prices(prices: &mut [f64], changes: impl IntoIterator<Item = (usize, Shift, f64)>) {
    let mut shifts = AIndexMap::<usize, Sum>::default();
    for (index, shift, unit) in changes {
        prices[index] *= unit;
        shifts
            .entry(shift.pivot)
            .or_default()
            .add(-shift.factor * prices[index]);
    }
    for (pivot, mut sum) in shifts {
        sum.add(prices[pivot]);
        prices[pivot] = sum.value();
    }
}
