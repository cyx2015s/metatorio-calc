//! A finite catalog is one pricing family. It can use globally certified
//! column and row units unavailable to an open-ended provider.
//! Only selected candidates reach the native solver.

use super::{Error, IndexKey, LpSolver, Phase, Plan, Program, Row};
use crate::control::check_cancelled;
pub use crate::master::GenerationLimits;
use crate::master::{Coverage, Generation, Offers, Prices, Pricing, Restricted, RowOptions};
use crate::matrix::{Bounds, RowId};
use std::cmp::Ordering;

fn by_price(a: &(f64, usize), b: &(f64, usize)) -> Ordering {
    a.0.total_cmp(&b.0).then(a.1.cmp(&b.1))
}

/// A read-only pricing pass over a *finite*, already frozen activity set.
/// Keys are local to this solve. The game may inspect its native activity
/// identifiers and use its own search or ranking strategy. Only the solver
/// can quote a key or submit its coefficients. In particular, a reversible
/// row reduction may make raw backend prices meaningless in original units.
pub struct PriceRound<'a, I, A> {
    program: &'a Program<I, A>,
    phase: Phase,
    prices: &'a [f64],
    active: &'a [bool],
    limit: usize,
}

impl<I: IndexKey, A: IndexKey> PriceRound<'_, I, A> {
    pub fn phase(&self) -> Phase {
        self.phase
    }
    pub fn limit(&self) -> usize {
        self.limit
    }

    pub fn omitted(&self) -> impl Iterator<Item = (usize, &A)> {
        self.program
            .keys
            .iter()
            .enumerate()
            .filter(|(i, _)| !self.active[*i])
    }

    /// Returns the exact same unscaled quote used in the built-in scanner,
    /// with real costs set to zero during feasibility restoration.
    pub fn reduced_cost(&self, key: usize) -> Result<f64, Error> {
        if self.active.get(key) != Some(&false) {
            return Err(Error::Other("pricing key outside the omitted activities"));
        }
        self.program
            .reduced_cost(key, self.program.solver_columns(), self.prices, self.phase)
    }

    fn validate(&self, keys: &mut [usize]) -> Result<(), Error> {
        if keys.len() > self.limit {
            return Err(Error::Other("activity pricing batch exceeds limit"));
        }
        if keys.is_empty() {
            // An empty selection is a claim of completeness, including in
            // Phase I. A bug must not turn into infeasibility or suboptimality.
            for (i, active) in self.active.iter().enumerate() {
                if i.is_multiple_of(4096) {
                    check_cancelled().map_err(Error::Str)?;
                }
                if !active && self.reduced_cost(i)? < 0. {
                    return Err(Error::Other("activity pricer missed an improving column"));
                }
            }
        }
        keys.sort_unstable();
        let mut last = None;
        for &key in keys.iter() {
            if last == Some(key) {
                return Err(Error::Other("duplicate activity pricing key"));
            }
            if self.reduced_cost(key)? >= 0. {
                return Err(Error::Other("activity pricing key is not improving"));
            }
            last = Some(key);
        }
        Ok(())
    }
}

type Search<'a, I, A> = dyn FnMut(&PriceRound<'_, I, A>) -> Result<Vec<usize>, Error> + 'a;

struct Catalog<'a, I, A> {
    search: Option<&'a mut Search<'a, I, A>>,
    program: &'a Program<I, A>,
    rows: Vec<RowId>,
    prices: Vec<f64>,
    active: Vec<bool>,
    submitted: usize,
    batch: Vec<(f64, usize)>,
    pending: Vec<usize>,
    unique: Vec<[usize; 2]>,
}

impl<I: IndexKey, A: IndexKey> Catalog<'_, I, A> {
    fn unscale(&mut self, prices: Prices<'_>) {
        // In Phase II the original price is D*pi/k. In Phase I
        // all real costs are zero. Positive changes of column
        // units preserve the sign of every reduced cost.
        let p = self.program;
        let k = if prices.phase() == Phase::Cost {
            p.cost_scale
        } else {
            1.
        };
        for (i, price) in prices.as_slice().iter().enumerate() {
            self.prices[i] = p.row_scale[i] * price / k;
        }
    }
}

impl<I: IndexKey, A: IndexKey> Pricing for Catalog<'_, I, A> {
    fn price(&mut self, prices: Prices<'_>, offers: &mut Offers<'_>) -> Result<Coverage, Error> {
        let p = self.program;
        let size = offers.remaining().min(self.active.len());
        self.unscale(prices);
        self.pending.clear();
        if let Some(search) = self.search.as_mut() {
            let round = PriceRound {
                program: p,
                phase: prices.phase(),
                prices: &self.prices,
                active: &self.active,
                limit: size,
            };
            self.pending = search(&round)?;
            round.validate(&mut self.pending)?;
            if self.pending.is_empty() {
                return Ok(Coverage::NoImprovement);
            }
            for &i in &self.pending {
                self.active[i] = true;
            }
        } else {
            let batch = &mut self.batch;
            batch.clear();
            for (i, &included) in self.active.iter().enumerate() {
                if i.is_multiple_of(4096) {
                    check_cancelled().map_err(Error::Str)?;
                }
                if included {
                    continue;
                }
                let rc = p.reduced_cost(i, p.solver_columns(), &self.prices, prices.phase())?;
                // A tiny negative can matter for a large activity. At worst
                // roundoff admits extra columns, each at most once.
                if rc < 0. {
                    batch.push((rc, i));
                    if batch.len() == size.saturating_mul(2) {
                        batch.select_nth_unstable_by(size, by_price);
                        batch.truncate(size);
                    }
                }
            }
            if batch.is_empty() {
                return Ok(Coverage::NoImprovement);
            }
            if batch.len() > size {
                batch.select_nth_unstable_by(size, by_price);
                batch.truncate(size);
            }
            // The default policy also admits forced upstream/downstream support.
            for &(_, i) in batch.iter() {
                self.active[i] = true;
                self.pending.push(i);
            }
            if self.pending.len() < size && self.submitted + self.pending.len() < self.active.len()
            {
                p.fill_support(&mut self.pending, &mut self.active, &mut self.unique, size)?;
            }
        }
        // Declaration order keeps a tiny price perturbation from
        // permuting a batch of almost parallel columns.
        self.pending.sort_unstable();
        for &i in &self.pending {
            let k = p.column_unit(i);
            let terms = p
                .solver_columns()
                .terms(i)
                .iter()
                .map(|&(j, v)| (self.rows[j], p.row_scale[j] * v * k));
            offers.add(i, Bounds::NONNEGATIVE, p.internal_cost(i), terms)?;
        }
        self.submitted += self.pending.len();
        Ok(if self.submitted == self.active.len() {
            Coverage::Exhausted
        } else {
            Coverage::Pending
        })
    }
}

// Neither sentinel can be a valid position in a Vec<f64> of costs.
const NONE: usize = usize::MAX;
const MANY: usize = usize::MAX - 1;

impl<I: IndexKey, A: IndexKey> Program<I, A> {
    /// Solve with HiGHS and finitely many delayed activities. Every declared
    /// row is present from the start, including non-material constraints.
    pub fn solve_generated(&self) -> Result<Plan<I, A>, Error> {
        self.solve_generated_with(GenerationLimits::default())
    }

    pub fn solve_generated_with(&self, limits: GenerationLimits) -> Result<Plan<I, A>, Error> {
        self.generate(limits, None)
    }

    /// Use a game-supplied search over finite activities. Return distinct
    /// improving keys (up to the round limit) or an empty vector to certify
    /// the round. For lazy, implicit families see [crate::master::Pricing].
    pub fn solve_generated_by(
        &self,
        limits: GenerationLimits,
        mut search: impl FnMut(&PriceRound<'_, I, A>) -> Result<Vec<usize>, Error>,
    ) -> Result<Plan<I, A>, Error> {
        self.generate(limits, Some(&mut search))
    }

    fn generate<'a>(
        &'a self,
        limits: GenerationLimits,
        search: Option<&'a mut Search<'a, I, A>>,
    ) -> Result<Plan<I, A>, Error> {
        check_cancelled().map_err(Error::Str)?;
        self.check_range(LpSolver::Highs)?;
        let mut master = Restricted::new();
        let mut rows = Vec::with_capacity(self.rows.len());
        for i in 0..self.rows.len() {
            if i.is_multiple_of(4096) {
                check_cancelled().map_err(Error::Str)?;
            }
            let rhs = self.rhs(i);
            let bounds = match self.solver_row(i) {
                Row::Equal(_) => Bounds::fixed(rhs),
                Row::AtLeast(_) => Bounds::at_least(rhs),
                Row::AtMost(_) => Bounds::at_most(rhs),
            };
            // decode and verify_prices below certify the *original* matrix.
            rows.push(master.add_row_with(
                bounds,
                RowOptions {
                    audit: false,
                    ..Default::default()
                },
            )?);
        }
        let mut catalog = Catalog {
            search,
            program: self,
            rows,
            prices: vec![0.; self.rows.len()],
            active: vec![false; self.keys.len()],
            submitted: 0,
            batch: Vec::new(),
            pending: Vec::new(),
            unique: Vec::new(),
        };
        let mut session = Generation::new(master);
        let family = (!self.keys.is_empty()).then(|| session.register(&mut catalog));
        let result = session.solve_with(limits)?;
        let values = result.point.primal();
        let amounts = family
            .map(|id| result.columns(id))
            .transpose()?
            .into_iter()
            .flatten()
            .map(|(key, col)| (key, values[col.index()]));
        let plan = self.decode(
            result.point.cost,
            amounts,
            catalog.submitted,
            result.pricing_passes,
            LpSolver::Highs,
            true,
        )?;
        catalog.unscale(result.point.prices());
        self.verify_prices(&catalog.prices, plan.cost)?;
        Ok(plan)
    }

    // Built lazily at most once per solve. Two positions per row, no
    // transpose or additional per-activity membership set. The builder
    // already combined repeats and removed exact zeros.
    fn unique_directions(&self) -> Result<Vec<[usize; 2]>, Error> {
        let mut unique = vec![[NONE; 2]; self.rows.len()];
        for i in 0..self.keys.len() {
            if i.is_multiple_of(4096) {
                check_cancelled().map_err(Error::Str)?;
            }
            for &(row, rate) in self.columns.terms(i) {
                let slot = &mut unique[row][usize::from(rate < 0.)];
                *slot = if *slot == NONE { i } else { MANY };
            }
        }
        Ok(unique)
    }

    /// A serial recipe chain can expose just one negative price per pass in
    /// either phase. Follow forced counterparts in the *original* net matrix.
    /// These are extra admissions only. In particular a missing counterpart
    /// never prunes a column or constitutes a feasibility certificate.
    fn fill_support(
        &self,
        pending: &mut Vec<usize>,
        active: &mut [bool],
        unique: &mut Vec<[usize; 2]>,
        limit: usize,
    ) -> Result<(), Error> {
        let mut cursor: usize = 0;
        while cursor < pending.len() {
            if cursor.is_multiple_of(4096) {
                check_cancelled().map_err(Error::Str)?;
            }
            let terms = self.columns.terms(pending[cursor]);
            cursor += 1;
            // A single-row purchase or sink doesn't link two balances.
            if terms.len() < 2 {
                continue;
            }
            for &(r, a) in terms {
                // For x > 0 this term alone necessarily violates the bound,
                // however small x is. Some opposite sign must also be used.
                let required = match self.rows[r] {
                    Row::Equal(b) => b == 0. || (a < 0.) != (b < 0.),
                    Row::AtLeast(b) => a < 0. && b >= 0.,
                    Row::AtMost(b) => a > 0. && b <= 0.,
                };
                if !required {
                    continue;
                }
                if unique.is_empty() {
                    *unique = self.unique_directions()?;
                }
                let j = unique[r][usize::from(a > 0.)];
                if !matches!(j, NONE | MANY) && !active[j] {
                    // Mark on enqueue so cycles and shared inputs terminate.
                    active[j] = true;
                    pending.push(j);
                    if pending.len() == limit {
                        return Ok(());
                    }
                }
            }
        }
        Ok(())
    }
}
