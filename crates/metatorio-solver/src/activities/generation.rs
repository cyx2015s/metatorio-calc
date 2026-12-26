//! Delayed insertion for finite, precompiled catalogs. No candidate callback
//! and no dependency pruning. This is separate from Factorio's combinatorial
//! pricing oracle, which can avoid materializing most combinations altogether.

use super::{Error, ItemIdent, LpSolver, Phase, Plan, Program};
use crate::column_gen::{HighsColumnGenMaster, MasterSolveState};
use crate::control::check_cancelled;
use std::cmp::Ordering;

/// A pass scans *all* omitted columns. Exhaustion never counts as an
/// infeasibility or optimality certificate.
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
                    // Quote order chooses the set, declaration order builds
                    // the matrix. A tiny perturbation must not permute an
                    // entire batch of almost parallel columns.
                    batch.sort_unstable_by_key(|&(_, i)| i);
                    for &(_, i) in &batch {
                        master.add_flow(i, self.coefficients(i), self.internal_cost(i))?;
                        active[i] = true;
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
}
