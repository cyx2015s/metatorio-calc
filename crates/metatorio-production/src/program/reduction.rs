//! Column-major counterpart of the matrix row reduction. Keep the original
//! columns for previews, native quotes and independent validation.

use super::{AIndexMap, AIndexSet, Arc, Columns, Error, IndexKey, Measure, Program, Row, Sparse};
use metatorio_solver::matrix::parallel::{Pivots, Shift, Signature};
use metatorio_tasks::check_cancelled;

#[derive(Debug)]
pub(super) struct Reduced {
    rows: AIndexMap<usize, (Row, Shift)>,
    blocks: Vec<Block>,
    rates: Vec<f64>,
}

// Index the original flattened terms. Two masks per 64 terms distinguish
// exact cancellations and replacements. Only nonzero deltas use a new f64.
// No copy of unaffected columns, offsets or row indices is retained.
#[derive(Default, Debug)]
struct Block {
    cancelled: u64,
    replaced: u64,
    first: usize,
}

#[derive(Clone, Copy)]
pub(super) struct Rates<'a> {
    columns: &'a Columns,
    reduced: Option<&'a Reduced>,
}

impl Columns {
    pub(super) fn basis<'a>(&'a self, reduced: Option<&'a Reduced>) -> Rates<'a> {
        Rates {
            columns: self,
            reduced,
        }
    }
}

impl<'a> Rates<'a> {
    pub(super) fn all(self) -> impl Iterator<Item = (usize, f64)> + 'a {
        self.read(0, &self.columns.terms)
    }

    pub(super) fn terms(self, column: usize) -> impl Iterator<Item = (usize, f64)> + 'a {
        self.read(self.columns.offsets[column], self.columns.terms(column))
    }

    #[inline]
    fn read(
        self,
        start: usize,
        terms: &'a [(usize, f64)],
    ) -> impl Iterator<Item = (usize, f64)> + 'a {
        terms
            .iter()
            .copied()
            .enumerate()
            .filter_map(move |(i, term)| {
                let Some(reduced) = self.reduced else {
                    return Some(term);
                };
                let k = start + i;
                let block = &reduced.blocks[k / 64];
                let bit = 1u64 << (k % 64);
                if block.cancelled & bit != 0 {
                    None
                } else if block.replaced & bit != 0 {
                    let rank = (block.replaced & (bit - 1)).count_ones() as usize;
                    Some((term.0, reduced.rates[block.first + rank]))
                } else {
                    Some(term)
                }
            })
    }
}

#[derive(Clone, Copy)]
struct Subtraction {
    shift: Shift,
    rhs: f64,
    changed_slope: bool,
}

impl<I: IndexKey, A: IndexKey> Program<I, A> {
    pub(super) fn reduce_parallel_rows(&self) -> Result<Option<Arc<Reduced>>, String> {
        if self.rows.len() < 2 || !self.rows.values().any(|r| matches!(r, Row::Equal(_))) {
            return Ok(None);
        }
        let mut signatures = vec![Signature::default(); self.rows.len()];
        for j in 0..self.keys.len() {
            if j.is_multiple_of(4096) {
                check_cancelled()?;
            }
            for &(i, value) in self.columns.terms(j) {
                signatures[i].observe(j, value);
            }
        }
        let pivots = Pivots::new(self.rows.values().copied().zip(signatures.iter().copied()));
        let mut rules = vec![None; self.rows.len()];
        for (i, sig) in signatures.into_iter().enumerate() {
            if let Some(shift) = pivots.candidate(i, sig)
                && let Some(rhs) = shift.delta(self.rows[i].rhs(), self.rows[shift.pivot].rhs())
            {
                rules[i] = Some(Subtraction {
                    shift,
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
                let (column, base) = seen[rule.shift.pivot];
                if column == j
                    && let Some(delta) = rule.shift.delta(a, base)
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

        let rows = rules
            .iter()
            .enumerate()
            .filter_map(|(i, rule)| rule.map(|r| (i, (self.rows[i].with_rhs(r.rhs), r.shift))))
            .collect();
        let mut blocks = Vec::with_capacity(self.columns.terms.len().div_ceil(64));
        let mut rates = Vec::new();
        for j in 0..self.keys.len() {
            if j.is_multiple_of(4096) {
                check_cancelled()?;
            }
            let terms = self.columns.terms(j);
            for &(i, a) in terms {
                seen[i] = (j, a);
            }
            for (k, &(i, a)) in terms.iter().enumerate() {
                let position = (self.columns.offsets[j] + k) % 64;
                if position == 0 {
                    blocks.push(Block {
                        first: rates.len(),
                        ..Block::default()
                    });
                }
                let Some(rule) = rules[i] else { continue };
                let v = a - seen[rule.shift.pivot].1 * rule.shift.factor;
                let block = blocks.last_mut().unwrap();
                if v == 0. {
                    block.cancelled |= 1 << position;
                } else {
                    block.replaced |= 1 << position;
                    rates.push(v);
                }
            }
        }
        Ok(Some(Arc::new(Reduced {
            rows,
            blocks,
            rates,
        })))
    }
}

impl Reduced {
    pub(super) fn row(&self, index: usize, native: Row) -> Row {
        self.rows.get(&index).map_or(native, |r| r.0)
    }
    #[cfg(feature = "highs")]
    pub(super) fn restore_prices(&self, prices: &mut [f64]) {
        metatorio_solver::matrix::parallel::restore_prices(
            prices,
            self.rows.iter().map(|(&i, &(_, shift))| (i, shift, 1.)),
        );
    }

    pub(super) fn validate<A: IndexKey>(
        &self,
        amounts: &Sparse<A>,
        keys: &AIndexSet<A>,
        columns: &Columns,
    ) -> Result<(), Error> {
        // Primal has already accumulated all native rows. Only transformed
        // rows need a second, independent total.
        let mut totals = vec![Measure::default(); self.rows.len()];
        for (n, (key, &amount)) in amounts.iter().enumerate() {
            if n.is_multiple_of(4096) {
                check_cancelled().map_err(Error::Str)?;
            }
            let j = keys.get_index_of(key).unwrap();
            for (i, a) in columns.basis(Some(self)).terms(j) {
                if let Some(index) = self.rows.get_index_of(&i) {
                    totals[index].add(a * amount);
                }
            }
        }
        for ((i, (row, _)), sum) in self.rows.iter().zip(totals) {
            if !row.accepts(sum.value(), sum.volume) {
                return Err(Error::Str(format!(
                    "activity row {i} failed the equivalent row check"
                )));
            }
        }
        Ok(())
    }
}
