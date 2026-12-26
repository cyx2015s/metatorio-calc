//! Resolve nearly coincident constraints before passing them to a tolerant
//! solver. Given Ax = b, the row Cx >= d can be replaced by
//! (C - qA)x >= d - qb. In particular, with x+y=1 and x+(1+t)y >= 1+t/2
//! we need y >= 1/2 even when t is barely distinguishable from roundoff.
//!
//! Only subtract an unchanged equality with identical column support. A
//! reversible binary shift and Sterbenz's lemma make every subtraction exact.
//! The proximity threshold chooses candidates, never drops a coefficient.

use super::{AIndexMap, AIndexSet, Arc, Columns, Error, Flow, ItemIdent, Program, Row, Sum};
use crate::control::check_cancelled;

#[derive(Debug)]
pub(super) struct Reduced {
    pub(super) rows: Vec<Row>,
    pub(super) columns: Columns,
}

#[derive(Default, Clone, Copy)]
struct Signature {
    first: usize,
    last: usize,
    count: usize,
    lead: f64,
}

#[derive(Clone, Copy)]
struct Subtraction {
    pivot: usize,
    factor: f64,
    rhs: f64,
    changed_slope: bool,
}

fn difference(value: f64, pivot: f64, factor: f64) -> Option<f64> {
    let shifted = pivot * factor;
    if shifted / factor != pivot || !shifted.is_finite() {
        return None;
    }
    let delta = value - shifted;
    (delta.abs() <= value.abs() * 1e-5).then_some(delta)
}

impl<I: ItemIdent, A: ItemIdent> Program<I, A> {
    pub(super) fn reduce_parallel_rows(&self) -> Result<Option<Arc<Reduced>>, String> {
        if self.rows.len() < 2 || !self.rows.values().any(|r| matches!(r, Row::Equal(_))) {
            return Ok(None);
        }
        // At most one pivot per signature. Collisions can miss an opportunity
        // but cannot affect correctness. Check the actual support below.
        let mut signatures = vec![Signature::default(); self.rows.len()];
        for j in 0..self.keys.len() {
            if j.is_multiple_of(4096) {
                check_cancelled()?;
            }
            for &(i, value) in self.columns.terms(j) {
                let s = &mut signatures[i];
                if s.count == 0 {
                    s.first = j;
                    s.lead = value;
                }
                s.count += 1;
                s.last = j;
            }
        }
        let mut pivots = AIndexMap::default();
        let key = |s: Signature| (s.first, s.last, s.count);
        for (i, s) in signatures.iter().copied().enumerate() {
            if s.count >= 2 && matches!(self.rows[i], Row::Equal(_)) {
                pivots.entry(key(s)).or_insert(i);
            }
        }
        let mut rules = vec![None; self.rows.len()];
        for (i, s) in signatures.iter().copied().enumerate() {
            let Some(&p) = pivots.get(&key(s)) else {
                continue;
            };
            if i == p {
                continue;
            }
            let ratio = s.lead / signatures[p].lead;
            if !ratio.is_normal() {
                continue;
            }
            let factor = 2f64.powi(ratio.abs().log2().round() as i32).copysign(ratio);
            if !factor.is_normal() || difference(s.lead, signatures[p].lead, factor).is_none() {
                continue;
            }
            if let Some(rhs) = difference(self.rows[i].rhs(), self.rows[p].rhs(), factor) {
                rules[i] = Some(Subtraction {
                    pivot: p,
                    factor,
                    rhs,
                    changed_slope: false,
                });
            }
        }
        if rules.iter().all(Option::is_none) {
            return Ok(None);
        }

        // Equal counts plus a present pivot for every term proves identical
        // support. No transpose or pairwise scan over all constraints.
        let mut seen = vec![(usize::MAX, 0.); self.rows.len()];
        for j in 0..self.keys.len() {
            if j.is_multiple_of(4096) {
                check_cancelled()?;
            }
            let terms = self.columns.terms(j);
            for &(i, a) in terms {
                seen[i] = (j, a);
            }
            for &(i, a) in terms {
                let Some(rule) = &mut rules[i] else { continue };
                let (column, base) = seen[rule.pivot];
                if column == j
                    && let Some(delta) = difference(a, base, rule.factor)
                {
                    rule.changed_slope |= delta != 0.;
                } else {
                    rules[i] = None;
                }
            }
        }
        // Exactly redundant rows do not need a second matrix.
        for rule in &mut rules {
            if rule.is_some_and(|r| !r.changed_slope && r.rhs == 0.) {
                *rule = None;
            }
        }
        if rules.iter().all(Option::is_none) {
            return Ok(None);
        }

        let mut rows: Vec<_> = self.rows.values().copied().collect();
        for (row, rule) in rows.iter_mut().zip(&rules) {
            if let Some(rule) = rule {
                match row {
                    Row::Equal(v) | Row::AtLeast(v) | Row::AtMost(v) => *v = rule.rhs,
                }
            }
        }
        let mut columns = Columns::empty();
        for j in 0..self.keys.len() {
            if j.is_multiple_of(4096) {
                check_cancelled()?;
            }
            let terms = self.columns.terms(j);
            for &(i, a) in terms {
                seen[i] = (j, a);
            }
            for &(i, a) in terms {
                let v = rules[i].map_or(a, |r| a - seen[r.pivot].1 * r.factor);
                if v != 0. {
                    columns.terms.push((i, v));
                }
            }
            columns.offsets.push(columns.terms.len());
        }
        Ok(Some(Arc::new(Reduced { rows, columns })))
    }
}

impl Reduced {
    pub(super) fn validate<A: ItemIdent>(
        &self,
        amounts: &Flow<A>,
        keys: &AIndexSet<A>,
    ) -> Result<(), Error> {
        let mut totals = vec![(Sum::default(), 0.); self.rows.len()];
        for (n, (key, &amount)) in amounts.iter().enumerate() {
            if n.is_multiple_of(4096) {
                check_cancelled().map_err(Error::Str)?;
            }
            let j = keys.get_index_of(key).unwrap();
            for &(i, a) in self.columns.terms(j) {
                totals[i].0.add(a * amount);
                totals[i].1 += (a * amount).abs();
            }
        }
        for (i, (row, (sum, gross))) in self.rows.iter().zip(totals).enumerate() {
            if !row.accepts(sum.value(), gross) {
                return Err(Error::Str(format!(
                    "activity row {i} failed the equivalent row check"
                )));
            }
        }
        Ok(())
    }
}
