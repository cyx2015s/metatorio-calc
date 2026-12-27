//! Delayed insertion for finite, precompiled catalogs. No candidate callback
//! and no dependency pruning. This is separate from Factorio's combinatorial
//! pricing oracle, which can avoid materializing most combinations altogether.

use super::{Error, ItemIdent, LpSolver, Phase, Plan, Program, Row};
use crate::column_gen::{HighsColumnGenMaster, MasterSolveState};
use crate::control::check_cancelled;
use std::cmp::Ordering;

/// A pass scans *all* omitted columns. Exhaustion never counts as an
/// infeasibility or optimality certificate. The batch cap includes any
/// uniquely required companions submitted along with the priced activities.
#[derive(Clone, Copy, Debug)]
pub struct GenerationLimits {
    pub max_passes: usize,
    pub batch_size: usize,
}

impl Default for GenerationLimits {
    fn default() -> Self {
        Self {
            max_passes: 256,
            batch_size: 256,
        }
    }
}

fn by_price(a: &(f64, usize), b: &(f64, usize)) -> Ordering {
    a.0.total_cmp(&b.0).then(a.1.cmp(&b.1))
}

// Neither sentinel can be a valid position in a Vec<f64> of costs.
const NONE: usize = usize::MAX;
const MANY: usize = usize::MAX - 1;

impl<I: ItemIdent, A: ItemIdent> Program<I, A> {
    /// Solve with HiGHS and finitely many delayed activities. Every declared
    /// row is present from the start, including non-material constraints.
    pub fn solve_generated(&self) -> Result<Plan<I, A>, Error> {
        self.solve_generated_with(GenerationLimits::default())
    }

    pub fn solve_generated_with(&self, limits: GenerationLimits) -> Result<Plan<I, A>, Error> {
        if limits.batch_size == 0 {
            return Err(Error::Other("pricing batch size must be positive"));
        }
        check_cancelled().map_err(Error::Str)?;
        self.check_range(LpSolver::Highs)?;
        let mut master = HighsColumnGenMaster::from_seed(&self.seed(LpSolver::Highs, 0))?;
        master.use_activity_tolerances();
        let mut active = vec![false; self.keys.len()];
        let mut submitted = 0;
        let mut passes = 0;
        let mut prices = vec![0.; self.rows.len()];
        let mut batch = Vec::new();
        let mut pending = Vec::new();
        let mut unique = Vec::new();
        let batch_size = limits.batch_size.min(active.len());
        loop {
            check_cancelled().map_err(Error::Str)?;
            let state = master.solve_phase2_sparse()?;
            let repair;
            let (duals, phase) = match &state {
                MasterSolveState::Unbounded => return Err(Error::Unbounded),
                MasterSolveState::Optimal {
                    effective_duals, ..
                } => (effective_duals, Phase::Cost),
                MasterSolveState::Infeasible if submitted == active.len() => {
                    return Err(Error::Infeasible);
                }
                MasterSolveState::Infeasible => {
                    repair = master.solve_phase1()?;
                    if !repair.artificial_sum.is_finite() || repair.artificial_sum <= 0. {
                        return Err(Error::Other(
                            "inconsistent feasibility results on restricted LP",
                        ));
                    }
                    (&repair.effective_duals, Phase::Feasibility)
                }
            };
            check_cancelled().map_err(Error::Str)?;
            if submitted < active.len() {
                if passes >= limits.max_passes {
                    return Err(Error::Str(format!(
                        "pricing incomplete after {passes} passes ({submitted}/{} activities submitted)",
                        active.len()
                    )));
                }
                passes += 1;
                prices.fill(0.);
                for (&i, &value) in duals {
                    // In Phase II the original price is D*pi/k. In Phase I
                    // all real costs are zero. Positive changes of column
                    // units preserve the sign of every reduced cost.
                    let k = if phase == Phase::Cost {
                        self.cost_scale
                    } else {
                        1.
                    };
                    prices[i] = self.row_scale[i] * value / k;
                }
                batch.clear();
                for (i, &included) in active.iter().enumerate() {
                    if i % 4096 == 0 {
                        check_cancelled().map_err(Error::Str)?;
                    }
                    if included {
                        continue;
                    }
                    let rc = self.reduced_cost(i, self.solver_columns(), &prices, phase)?;
                    // A tiny negative can matter for a large activity. At worst
                    // roundoff admits extra columns, each at most once.
                    if rc < 0. {
                        batch.push((rc, i));
                        if batch.len() == batch_size.saturating_mul(2) {
                            batch.select_nth_unstable_by(batch_size, by_price);
                            batch.truncate(batch_size);
                        }
                    }
                }
                if !batch.is_empty() {
                    if batch.len() > batch_size {
                        batch.select_nth_unstable_by(batch_size, by_price);
                        batch.truncate(batch_size);
                    }
                    // Never displace a priced candidate. Only use spare slots
                    // to bring in its unique upstream or downstream support.
                    pending.clear();
                    for &(_, i) in &batch {
                        active[i] = true;
                        pending.push(i);
                    }
                    if pending.len() < batch_size && submitted + pending.len() < active.len() {
                        self.fill_support(&mut pending, &mut active, &mut unique, batch_size)?;
                    }
                    // Declaration order keeps a tiny price perturbation from
                    // permuting a batch of almost parallel columns.
                    pending.sort_unstable();
                    for &i in &pending {
                        master.add_flow(i, self.coefficients(i), self.internal_cost(i))?;
                        submitted += 1;
                    }
                    continue;
                }
            }
            return match state {
                MasterSolveState::Optimal {
                    cost,
                    primal_flows,
                    effective_duals,
                    ..
                } => {
                    let plan =
                        self.decode(cost, primal_flows, submitted, passes, LpSolver::Highs, true)?;
                    prices.fill(0.);
                    for (i, value) in effective_duals {
                        prices[i] = self.row_scale[i] * value / self.cost_scale;
                    }
                    self.verify_prices(&prices, plan.cost)?;
                    Ok(plan)
                }
                MasterSolveState::Infeasible => Err(Error::Infeasible),
                MasterSolveState::Unbounded => unreachable!(),
            };
        }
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
