//! Native incremental execution. Keep one append-only sparse matrix for
//! rebuilding the basis, applying consistent bound units, and Phase I.

use super::{Point, Repair, Restricted, check_cancelled, check_native_size};
use crate::Error;
use crate::control::run_highs;
use highs::{HighsModelStatus, HighsSolutionStatus, Model, Sense};

pub(super) const FRESH_PRESOLVE_COLS: usize = 60_000;

// HiGHS can finish a degenerate basis with Unknown well before the time
// limit. Neither outcome supplies prices. Reuse the bounded retries on the
// very same master. A conclusive status or cancellation must propagate.
fn retry_presolve(status: HighsModelStatus) -> bool {
    matches!(
        status,
        HighsModelStatus::ReachedTimeLimit | HighsModelStatus::Unknown
    )
}

impl Restricted {
    fn rebuild_model(&self) -> Result<Model, Error> {
        check_cancelled()?;
        let mut model = self
            .problem
            .clone()
            .try_optimise(Sense::Minimise)
            .map_err(|e| Error::Str(format!("HiGHS rebuild failed: {e:?}")))?;
        model.make_quiet();
        self.scale.apply(&mut model)?;
        if self.tight_tolerances {
            crate::lp::set_activity_tolerances(&mut model)?;
        }
        Ok(model)
    }

    fn solve_fresh_presolved(&self) -> Result<highs::SolvedModel, Error> {
        let mut model = self.rebuild_model()?;
        if self.equality_heavy && !self.tight_tolerances {
            let _ = model.try_set_option("simplex_scale_strategy", 1_i32);
        }
        let _ = model.try_set_option("time_limit", 10.0_f64);
        let mut attempt = run_highs(model)?;
        if retry_presolve(attempt.status()) {
            if std::env::var_os("METATORIO_CG_TRACE").is_some() {
                eprintln!("[RMP-P2] retry 1 after {:?}", attempt.status());
            }
            let mut m2 = self.rebuild_model()?;
            let _ = m2.try_set_option("simplex_scale_strategy", 1_i32);
            let _ = m2.try_set_option("random_seed", 42_i32);
            let _ = m2.try_set_option("time_limit", 25.0_f64);
            attempt = run_highs(m2)?;
        }
        if retry_presolve(attempt.status()) {
            if std::env::var_os("METATORIO_CG_TRACE").is_some() {
                eprintln!("[RMP-P2] retry 2 after {:?}", attempt.status());
            }
            let mut m3 = self.rebuild_model()?;
            let _ = m3.try_set_option("simplex_dual_edge_weight_strategy", 1_i32);
            let _ = m3.try_set_option("random_seed", 7_i32);
            let _ = m3.try_set_option("time_limit", 45.0_f64);
            attempt = run_highs(m3)?;
        }
        Ok(attempt)
    }

    fn original_prices(&self, solution: &highs::Solution) -> Result<Vec<f64>, Error> {
        if solution.dual_rows().len() != self.num_rows() {
            return Err(Error::Other("incomplete restricted master prices"));
        }
        self.rows
            .iter()
            .zip(solution.dual_rows())
            .map(|(r, p)| {
                let value = r.unit * p;
                if !value.is_finite() {
                    return Err(Error::Other("non-finite restricted master price"));
                }
                Ok(value)
            })
            .collect()
    }

    /// Minimize the declared objective over the columns inserted so far.
    /// A restricted infeasibility need not imply full infeasibility.
    pub fn solve_phase2(&mut self) -> Result<Point, Error> {
        check_cancelled()?;
        // HiGHS calls a zero-column matrix ModelEmpty even if 0 = b != 0.
        if self.num_cols() == 0 {
            if self.rows.iter().any(|row| !row.bounds.contains(0.)) {
                return Err(Error::Infeasible);
            }
            return Ok(Point {
                space: self.space,
                cost: self.offset,
                solution: None,
                prices: vec![0.; self.num_rows()],
            });
        }
        let use_fresh_presolve =
            self.prefer_fresh_presolve || self.num_cols() >= FRESH_PRESOLVE_COLS;
        let solved = if use_fresh_presolve {
            self.solve_fresh_presolved()?
        } else {
            let mut model = match self.model.take() {
                Some(model) => model,
                None => self.rebuild_model()?,
            };
            // HiGHS accumulates time across solves on the same instance.
            // SAFETY: model owns this live solver handle exclusively.
            unsafe { highs_sys::Highs_zeroAllClocks(model.as_ptr()) };
            // Long runs of degenerate pivots on equality-heavy models can
            // cost more than restarting with presolve. This only limits
            // the first attempt; an interrupted solution is never used.
            let _ = model.try_set_option(
                "time_limit",
                if self.equality_heavy {
                    2.0_f64
                } else {
                    8.0_f64
                },
            );
            match run_highs(model) {
                Ok(s)
                    if matches!(
                        s.status(),
                        HighsModelStatus::Optimal | HighsModelStatus::Infeasible
                    ) =>
                {
                    s
                }
                _ => self.solve_fresh_presolved()?,
            }
        };
        check_cancelled()?;
        let status = solved.status();
        if std::env::var_os("METATORIO_CG_TRACE").is_some() {
            eprintln!(
                "[RMP-P2] cols={} status={status:?} pivots={}",
                self.num_cols(),
                solved.simplex_iteration_count()
            );
        }
        match status {
            HighsModelStatus::Optimal
                if solved.primal_solution_status() == HighsSolutionStatus::Feasible =>
            {
                ()
            }
            HighsModelStatus::Infeasible => return Err(Error::Infeasible),
            HighsModelStatus::Unbounded => return Err(Error::Unbounded),
            other => {
                return Err(Error::Str(format!(
                    "HiGHS returned no usable optimum: {other:?}"
                )));
            }
        }
        let cost = solved.objective_value() + self.offset;
        let solution = solved.get_solution();
        if !cost.is_finite()
            || solution.columns().len() != self.num_cols()
            || solution.dual_columns().len() != self.num_cols()
            || solution
                .columns()
                .iter()
                .chain(solution.dual_columns())
                .any(|v| !v.is_finite())
        {
            return Err(Error::Other("invalid restricted primal or reduced costs"));
        }
        self.verify_rows(solution.columns())?;
        let prices = self.original_prices(&solution)?;
        if !use_fresh_presolve {
            let mut model = Model::from(solved);
            if self.primal_reoptimization {
                // Optional delayed columns preserve primal feasibility at zero.
                let _ = model.try_set_option("simplex_strategy", 4_i32);
            }
            self.model = Some(model);
        }
        Ok(Point {
            space: self.space,
            cost,
            solution: Some(solution),
            prices,
        })
    }

    /// Minimize the sum of artificial violations in original row units,
    /// with zero costs on every real variable (including mandatory seeds).
    /// Keep the primary model, its costs and its hot-start basis intact.
    pub fn solve_phase1(&self) -> Result<Repair, Error> {
        check_cancelled()?;
        let mut pb = self.problem.clone();
        let compact = self.compact && self.all_allow_zero;
        let mut nnz = self.nnz;
        // Relax retained rows last, including both directions even when
        // one is redundant. Preserve the order across cold and hot starts.
        for retained in [false, true] {
            for r in self.rows.iter().filter(|r| r.retain_relief == retained) {
                if compact && !retained && r.bounds.contains(0.) {
                    continue;
                }
                for (bound, a) in [(r.bounds.lower, r.unit), (r.bounds.upper, -r.unit)] {
                    if retained || bound.is_finite() {
                        check_native_size(pb.num_cols(), 1)?;
                        check_native_size(nnz, 1)?;
                        pb.add_column(1., 0.0.., [(r.raw, a)]);
                        nnz += 1;
                    }
                }
            }
        }
        if pb.num_cols() == self.num_cols() {
            // Either there are no finite rows, or the origin is feasible.
            return Ok(Repair {
                space: self.space,
                violation: 0.,
                prices: vec![0.; self.num_rows()],
            });
        }

        let mut model = pb
            .try_optimise(Sense::Minimise)
            .map_err(|e| Error::Str(format!("HiGHS Phase I init failed: {e:?}")))?;
        model.make_quiet();
        self.scale.apply(&mut model)?;
        if self.tight_tolerances {
            crate::lp::set_activity_tolerances(&mut model)?;
        }
        let real_cols = self.num_cols();
        if real_cols > 0 {
            let zero_costs = vec![0.0; real_cols];
            // SAFETY: the exclusive model handle is live, both endpoints are inclusive,
            // and zero_costs contains one value for each real (non-artificial) column.
            let last = (real_cols - 1)
                .try_into()
                .map_err(|_| Error::Str("too many HiGHS columns".into()))?;
            let status = unsafe {
                highs_sys::Highs_changeColsCostByRange(
                    model.as_mut_ptr(),
                    0,
                    last,
                    zero_costs.as_ptr(),
                )
            };
            if status != highs_sys::STATUS_OK {
                return Err(Error::Str(format!("HiGHS Phase I zero costs: {status}")));
            }
        }
        // Use a pivot count to choose a basis for the primal fallback.
        // A wall-clock cutoff here made the same Phase I switch at a
        // different basis under load, occasionally adding minutes of work.
        let trace = std::env::var_os("METATORIO_CG_TRACE").is_some();
        let started = std::time::Instant::now();
        model
            .try_set_option("simplex_iteration_limit", 4096_i32)
            .map_err(|e| Error::Str(format!("HiGHS Phase I iteration limit: {e:?}")))?;
        check_cancelled()?;
        let mut solved = run_highs(model)?;
        if trace {
            eprintln!(
                "[RMP-P1] cols={} dual={:?} pivots={} elapsed={:?}",
                self.num_cols(),
                solved.status(),
                solved.simplex_iteration_count(),
                started.elapsed()
            );
        }
        if solved.status() == HighsModelStatus::ReachedIterationLimit {
            check_cancelled()?;
            let mut model = Model::from(solved);
            let _ = model.try_set_option("simplex_strategy", 4_i32);
            model
                .try_set_option("simplex_iteration_limit", i32::MAX)
                .map_err(|e| Error::Str(format!("HiGHS Phase I retry: {e:?}")))?;
            solved = run_highs(model)?;
            if trace {
                eprintln!(
                    "[RMP-P1] primal={:?} pivots={} elapsed={:?}",
                    solved.status(),
                    solved.simplex_iteration_count(),
                    started.elapsed()
                );
            }
        }
        check_cancelled()?;
        if solved.status() != HighsModelStatus::Optimal {
            return Err(Error::Str(format!(
                "HiGHS Phase I unexpected status: {:?}",
                solved.status()
            )));
        }
        let violation = solved.objective_value();
        if !violation.is_finite()
            || solved.primal_solution_status() != HighsSolutionStatus::Feasible
        {
            return Err(Error::Other("invalid restricted feasibility solution"));
        }
        Ok(Repair {
            space: self.space,
            violation,
            prices: self.original_prices(&solved.get_solution())?,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn fresh_presolve_retries_unknown_but_keeps_definitive_outcomes() {
        use HighsModelStatus::*;
        assert!(retry_presolve(Unknown));
        assert!(retry_presolve(ReachedTimeLimit));
        for status in [Optimal, Unbounded, Infeasible] {
            assert!(!retry_presolve(status));
        }
    }
}
