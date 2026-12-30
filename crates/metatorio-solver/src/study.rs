//! Optional linear observables, repeated optimization and dual analysis.
//! Inputs are closed matrices. A branching restriction or an objective
//! perturbation here makes no claim about columns not in that matrix.
mod exclusive;
mod frontier;
mod limits;
pub use frontier::{Frontier, FrontierOptions, FrontierPoint};
pub use limits::{Limit, LimitRows};

use crate::lp::{EditSession, LpSolution, ParsedRow, PreparedLp};
use crate::lp_model::{ResolutionError as Error, Variable};
use crate::matrix::Row;
use crate::matrix::parallel::Reduction;
use crate::matrix::{Bounds, ColumnId, Matrix, RowId, Space, SparseRow};
use crate::numerics::{LimitValue, Measure, Sum, scale_up};
use std::borrow::Cow;
/// A linear observable with the model's column numbering. Only the LP sees
/// internal units. Public values, penalties and shadow prices are native.
#[derive(Clone, Debug)]
pub struct Metric {
    terms: Vec<(usize, f64)>,
    scale: f64,
    // An offset has no meaning in another model, even with the same width.
    owner: Space,
    objective: bool,
}

/// Common units for a metric on a complete matrix or a set of delayed
/// families. Include every possible nonzero coefficient, not just the seed.
pub fn metric_scale(coefficients: impl IntoIterator<Item = f64>) -> f64 {
    let mut min = f64::INFINITY;
    let mut max = 0_f64;
    for c in coefficients {
        if c != 0. {
            min = min.min(c.abs());
            max = max.max(c.abs());
        }
    }
    scale_up(min, max)
}

/// Price per unit of excess on a row multiplied by [`metric_scale`].
/// Both a closed study and delayed columns keep a unit slack coefficient,
/// so the slack is `scale` times the physical excess. Never lose a charge
/// when changing units, including by underflow to zero.
pub fn metric_penalty(penalty: Option<f64>, scale: f64) -> Result<Option<f64>, Error> {
    let price = penalty.map(|p| p / scale);
    if !scale.is_finite() || scale <= 0. || price.is_some_and(|p| !p.is_finite() || p <= 0.) {
        return Err(Error::Other(
            "excess penalty must be finite and positive in metric units",
        ));
    }
    Ok(price)
}

impl Metric {
    /// A point from an earlier solve may predate a new penalty column.
    /// Do not read a missing column as zero, even within the same study.
    pub fn get(&self, solution: &LpSolution) -> Option<f64> {
        if self.owner != solution.space
            || self
                .terms
                .last()
                .is_some_and(|&(i, _)| i >= solution.values.len())
        {
            return None;
        }
        Some(self.internal_value(solution) / self.scale)
    }

    /// Evaluate on a known point. Use [Self::get] for an external point.
    #[track_caller]
    pub fn value(&self, solution: &LpSolution) -> f64 {
        self.get(solution)
            .expect("metric does not belong to this solution")
    }

    fn internal_value(&self, solution: &LpSolution) -> f64 {
        assert_eq!(
            self.owner, solution.space,
            "metric and solution belong to different models"
        );
        let mut sum = Sum::default();
        for &(i, c) in &self.terms {
            sum.add(c * solution.values[i]);
        }
        sum.value()
    }

    /// Rescale the entire observable once, including any equality used to
    /// pin a frontier vertex. Scaling individual terms would change the LP.
    fn from_terms(owner: Space, mut terms: Vec<(usize, f64)>) -> Self {
        let scale = metric_scale(terms.iter().map(|&(_, c)| c));
        if scale != 1. {
            for (_, c) in &mut terms {
                *c *= scale;
            }
        }
        Self {
            terms,
            scale,
            owner,
            objective: false,
        }
    }
}

pub struct Study {
    base: PreparedLp,
    reduction: Reduction,
    limits_start: usize,
    limit_scales: Vec<f64>,
    cost_bounded: bool,
}

/// A primal point and its own duals, in the original model's coordinates.
/// The point cannot be swapped to rebind the prices to a different model.
///
/// ```compile_fail
/// use metatorio_solver::{LpSolution, study::Sensitivity};
/// fn relabel(mut s: Sensitivity, unrelated: LpSolution) {
///     s.solution = unrelated;
/// }
/// ```
#[derive(Debug)]
pub struct Sensitivity {
    solution: LpSolution,
    prices: Vec<f64>,
    reduced: Vec<f64>,
    limits: Vec<f64>,
    dual_cost: f64,
}

impl Sensitivity {
    pub fn solution(&self) -> &LpSolution {
        &self.solution
    }

    /// Signed shadow prices of the extra canonical rows in insertion order.
    pub fn limits(&self) -> &[f64] {
        &self.limits
    }

    pub fn dual_cost(&self) -> f64 {
        self.dual_cost
    }

    /// After inspecting row and column prices, take the point, prices of
    /// additional constraints and dual objective without cloning them.
    pub fn into_parts(self) -> (LpSolution, Vec<f64>, f64) {
        (self.solution, self.limits, self.dual_cost)
    }

    /// The sign is positive for a binding lower bound, negative for an
    /// upper bound. A nonbinding row can have a zero marginal.
    pub fn price(&self, id: RowId) -> Option<f64> {
        if id.space() != self.solution.space {
            return None;
        }
        self.prices.get(id.index()).copied()
    }

    /// c − Aᵀπ, including all the additional linear restrictions.
    pub fn reduced(&self, id: ColumnId) -> Option<f64> {
        if id.space() != self.solution.space {
            return None;
        }
        self.reduced.get(id.index()).copied()
    }
}

/// Large homogeneous balances (notably power in W) can reach 2e10. At a
/// vertex, HiGHS can reject an otherwise optimal basis during postsolve on an
/// absolute residual of a few 1e-5 W. Use MW-sized units, recording the row
/// factors so that dual prices can be returned in the original units. Never
/// shrink a nonzero coefficient through the solver's small-entry cutoff.
#[cfg(feature = "highs")]
fn scale_balances(rows: &mut [ParsedRow]) -> Vec<(usize, f64)> {
    let mut changes = Vec::new();
    for (i, row) in rows.iter_mut().enumerate() {
        if row.rhs != 0. || !row.terms.iter().any(|(_, v)| v.abs() >= 1e6) {
            continue;
        }
        let smallest = row
            .terms
            .iter()
            .map(|(_, v)| v.abs())
            .filter(|v| *v > 0.)
            .fold(f64::INFINITY, f64::min);
        let scale = (1e-7 / smallest).clamp(1e-6, 1.);
        if scale == 1. {
            continue;
        }
        changes.push((i, scale));
        for (_, term) in &mut row.terms {
            *term *= scale;
        }
    }
    changes
}

fn cancelled() -> Result<(), Error> {
    crate::control::check_cancelled().map_err(Error::Str)
}

// Normalising a soft limit changes the unit of its excess variable. A small
// but valuable price (e.g. 1e-9 per unit at 1e9/s) must remain distinguishable
// from zero. Apply one factor to the entire objective, never a price floor.
fn cost_units(terms: &[(usize, f64)]) -> f64 {
    let (mut min, mut max) = (f64::INFINITY, 0_f64);
    for &(_, value) in terms {
        if value != 0. {
            min = min.min(value.abs());
            max = max.max(value.abs());
        }
    }
    if min < 1e-7 { scale_up(min, max) } else { 1. }
}

fn scale_objective(lp: &mut PreparedLp, factor: f64) {
    for (_, c) in &mut lp.objective {
        *c *= factor;
    }
    // The offset is not part of optimization. Scaling it may overflow
    // even when the original cost and every native price are finite.
    lp.constant = 0.;
}

fn solve_primal(
    lp: Cow<'_, PreparedLp>,
    session: Option<&EditSession>,
    manual_scaling: bool,
) -> Result<LpSolution, Error> {
    let solve = |trial: Cow<'_, PreparedLp>| {
        if manual_scaling {
            #[cfg(feature = "highs")]
            return trial.solve_highs_with_duals(true).map(|(point, _)| point);
            #[cfg(not(feature = "highs"))]
            unreachable!("manual scaling is only used with HiGHS")
        }
        PreparedLp::solve_trial(trial, session)
    };
    let factor = cost_units(&lp.objective);
    if factor == 1. {
        return solve(lp);
    }
    let mut scaled = lp.as_ref().clone();
    scale_objective(&mut scaled, factor);
    let mut solution = solve(Cow::Owned(scaled))?;
    solution.cost = lp.objective_value(&solution.values)?;
    Ok(solution)
}

impl Study {
    pub fn new(mut matrix: Matrix, solver: crate::LpSolver) -> Result<Self, Error> {
        Ok(Self {
            reduction: Reduction::apply(&mut matrix.rows)?,
            limits_start: matrix.rows.len(),
            base: matrix.prepare(solver)?,
            limit_scales: Vec::new(),
            cost_bounded: false,
        })
    }

    pub fn num_columns(&self) -> usize {
        self.base.defs.len()
    }
    pub fn num_rows(&self) -> usize {
        self.base.images.len() + self.limit_scales.len()
    }

    /// Snapshot of the current linear objective, including penalties but
    /// excluding the constant. To bound it together with new soft limits,
    /// use [Self::constrain_all] with [Limit::Cost].
    pub fn cost(&self) -> Metric {
        Metric {
            terms: self.base.objective.clone(),
            objective: true,
            scale: 1.,
            owner: self.base.space,
        }
    }

    pub fn metric(
        &self,
        terms: impl IntoIterator<Item = (ColumnId, f64)>,
    ) -> Result<Metric, Error> {
        Ok(Metric::from_terms(
            self.base.space,
            self.base.collect_terms(terms)?,
        ))
    }

    /// For streaming or fallible input, accumulate terms directly in the
    /// compressed coordinate system of this study.
    pub fn sparse_row(&self) -> SparseRow {
        self.base.sparse_row()
    }

    pub fn metric_from_row(&self, row: SparseRow) -> Result<Metric, Error> {
        Ok(Metric::from_terms(
            self.base.space,
            self.base.coalesce_row(row)?,
        ))
    }

    fn observe(&self, i: usize, solution: &LpSolution) -> Measure {
        let row = self.reduction.original(i).unwrap_or(&self.base.rows[i]);
        let mut net = Measure::default();
        for &(j, c) in &row.terms {
            net.add(c * solution.values[j]);
        }
        net
    }

    /// Signed activity of a submitted constraint, with the original
    /// coefficients even after exact presolve. A free row has no image.
    pub fn net(&self, row: RowId, solution: &LpSolution) -> Option<f64> {
        use crate::matrix::Image;
        if row.space() != self.base.space || self.base.space != solution.space {
            return None;
        }
        let value = match *self.base.images.get(row.index())? {
            Image::Free => return None,
            Image::Same(i) | Image::Band(i) => self.observe(i, solution).value(),
            Image::Negated(i) => -self.observe(i, solution).value(),
        };
        value.is_finite().then_some(value)
    }

    /// Test whether an original row is both binding and active at the point.
    pub fn binding(&self, row: RowId, solution: &LpSolution) -> Option<bool> {
        if row.space() != self.base.space || self.base.space != solution.space {
            return None;
        }
        let active = |i: usize| {
            let row = self.reduction.original(i).unwrap_or(&self.base.rows[i]);
            let net = self.observe(i, solution);
            net.volume > 0. && Row::Equal(row.rhs).accepts(net.value(), net.volume)
        };
        use crate::matrix::Image;
        Some(match *self.base.images.get(row.index())? {
            Image::Free => false,
            Image::Same(i) | Image::Negated(i) => active(i),
            Image::Band(i) => active(i) || active(i + 1),
        })
    }

    fn validate(&self, metric: &Metric) -> Result<(), Error> {
        if metric.owner != self.base.space
            || metric
                .terms
                .iter()
                .any(|&(i, c)| i >= self.base.defs.len() || !c.is_finite())
        {
            return Err(Error::Other("invalid linear metric or foreign column"));
        }
        if self.base.solver == crate::LpSolver::Highs
            && metric
                .terms
                .iter()
                .any(|&(_, c)| c != 0. && (c.abs() <= 1e-9 || c.abs() >= 1e15))
        {
            return Err(Error::Other(
                "linear metric outside the supported HiGHS coefficient range",
            ));
        }
        Ok(())
    }

    pub fn constrain(
        &mut self,
        metric: &Metric,
        bound: Row,
        penalty: Option<f64>,
    ) -> Result<(), Error> {
        self.validate(metric)?;
        // Only soft rows append objective terms. A snapshot can still be
        // evaluated on an older point, but must never silently cap a prefix.
        if metric.objective && metric.terms.len() != self.base.objective.len() {
            return Err(Error::Other("cost metric predates an added penalty"));
        }
        if penalty.is_some() && (self.cost_bounded || metric.objective) {
            return Err(Error::Other(
                "add penalties before bounding cost or use constrain_all",
            ));
        }
        if matches!(bound, Row::Equal(_)) && penalty.is_some() {
            return Err(Error::Other(
                "soft equality requires separate lower and upper penalties",
            ));
        }
        let value = bound.rhs() * metric.scale;
        let penalty = metric_penalty(penalty, metric.scale)?;
        if !value.is_finite() {
            return Err(Error::Other("limit must be finite"));
        }
        let sign = if matches!(bound, Row::AtLeast(_)) {
            -1.0
        } else {
            1.0
        };
        let mut terms: Vec<_> = metric.terms.iter().map(|&(i, c)| (i, sign * c)).collect();
        if let Some(p) = penalty {
            let i = self.base.defs.len();
            self.base.defs.push(Bounds::NONNEGATIVE);
            self.base.objective.push((i, p));
            terms.push((i, -1.0));
        }
        self.base.rows.push(ParsedRow {
            terms,
            is_equality: matches!(bound, Row::Equal(_)),
            rhs: sign * value,
        });
        self.limit_scales.push(metric.scale);
        self.cost_bounded |= metric.objective;
        Ok(())
    }

    /// Keep the ordinary basis whenever it solves. On numerical errors try
    /// scaled balance rows, then disable simplex scaling and presolve. In
    /// particular a binding Pareto cap can leave a degenerate postsolve.
    /// Never change user bounds, targets or costs, or retry infeasibility.
    fn with_balance_retry<T>(
        &self,
        solve: impl Fn(&PreparedLp, bool) -> Result<T, Error>,
    ) -> Result<(T, Vec<(usize, f64)>), Error> {
        match solve(&self.base, false) {
            Ok(result) => Ok((result, Vec::new())),
            #[cfg(feature = "highs")]
            Err(error @ (Error::Str(_) | Error::Other(_)))
                if self.base.solver == crate::LpSolver::Highs =>
            {
                cancelled()?;
                let mut scaled = self.base.clone();
                let mut factors = scale_balances(&mut scaled.rows[..self.limits_start]);
                let bounds = crate::lp::BoundScale::for_lp(&scaled.defs, &scaled.rows);
                for (i, row) in scaled.rows.iter_mut().enumerate().skip(self.limits_start) {
                    let f = bounds.limit_unit([row.rhs], row.terms.iter().map(|&(_, c)| c));
                    if f != 1. {
                        // Includes the coefficient of a soft-limit excess
                        // column. Its price and physical unit stay unchanged.
                        for (_, c) in &mut row.terms {
                            *c *= f;
                        }
                        row.rhs *= f;
                        factors.push((i, f));
                    }
                }
                let result = if factors.is_empty() {
                    Err(error)
                } else {
                    solve(&scaled, false)
                };
                match result {
                    Err(Error::Str(_) | Error::Other(_)) => {
                        cancelled()?;
                        Ok((solve(&scaled, true)?, factors))
                    }
                    other => other.map(|solution| (solution, factors)),
                }
            }
            Err(error) => Err(error),
        }
    }

    // Evaluate reported values and values clipped to actual column bounds.
    // A tiny excursion weighted by a large coefficient can be material.
    fn activity(&self, terms: &[(usize, f64)], solution: &LpSolution) -> LimitValue {
        let mut value = LimitValue::default();
        for &(i, a) in terms {
            let x = solution.values[i];
            let def = &self.base.defs[i];
            value.add(a, x, x.max(def.get_min()).min(def.get_max()));
        }
        value
    }

    fn check_limits(&self, sol: &LpSolution) -> Result<(), Error> {
        self.reduction.verify(sol)?;
        for (index, row) in self.base.rows[self.limits_start..].iter().enumerate() {
            let value = self.activity(&row.terms, sol);
            let violation = value.excess(row.rhs, 1.).or_else(|| {
                if row.is_equality {
                    value.excess(row.rhs, -1.)
                } else {
                    None
                }
            });
            if let Some(violation) = violation {
                return Err(Error::Str(format!(
                    "unverified constraint {} (residual {})",
                    index + 1,
                    violation / self.limit_scales[index]
                )));
            }
        }
        Ok(())
    }

    pub fn solve(&self, session: Option<&EditSession>) -> Result<LpSolution, Error> {
        self.with_balance_retry(|lp, skip| {
            let solution = solve_primal(Cow::Borrowed(lp), session, skip)?;
            self.check_limits(&solution)?;
            Ok(solution)
        })
        .map(|(s, _)| s)
    }

    /// An explicit dual also supports backends that only expose primal solutions.
    fn dual_rows(&self) -> Result<Vec<f64>, Error> {
        match self.explicit_dual(false) {
            // The primal already has a feasible point, so weak duality rules
            // out an unbounded dual. A tight MW cap in a W balance can make
            // microlp report exactly that after we normalise the budget row.
            // Retry in the units in which the user expressed each limit.
            Err(Error::Unbounded)
                if self.base.solver == crate::LpSolver::Microlp
                    && self.limit_scales.iter().any(|&scale| scale != 1.) =>
            {
                cancelled()?;
                self.explicit_dual(true)
            }
            other => other,
        }
    }

    // Construct the dual in the same checked matrix language. Shift a
    // half-bounded x by its finite endpoint. For l < u both finite, the
    // upper endpoint of z = x − l contributes (u−l)λ, λ ≤ 0. A free x
    // has an equality in the dual. Fixed x contributes to the RHS only.
    fn explicit_dual(&self, native_limits: bool) -> Result<Vec<f64>, Error> {
        let mut dual = Matrix::new();
        let mut transpose = vec![Vec::new(); self.base.defs.len()];
        let mut ids = Vec::with_capacity(self.base.rows.len());
        for (index, row) in self.base.rows.iter().enumerate() {
            if index.is_multiple_of(4096) {
                cancelled()?;
            }
            let scale = if native_limits && index >= self.limits_start {
                self.limit_scales[index - self.limits_start]
            } else {
                1.
            };
            let mut b = Sum::default();
            b.add(row.rhs);
            for &(i, c) in &row.terms {
                let d = self.base.defs[i];
                if d.lower.is_finite() {
                    b.add(-d.lower * c);
                } else if d.upper.is_finite() {
                    b.add(-d.upper * c);
                }
            }
            let v = dual.column(
                if row.is_equality {
                    Bounds::FREE
                } else {
                    Bounds::at_most(0.)
                },
                -b.value() / scale,
            )?;
            ids.push((v, scale));
            for &(i, c) in &row.terms {
                let d = self.base.defs[i];
                if d.lower != d.upper {
                    transpose[i].push((v, c / scale));
                }
            }
        }
        let factor = cost_units(&self.base.objective);
        let mut costs = vec![0.; self.base.defs.len()];
        for &(i, c) in &self.base.objective {
            costs[i] = c * factor;
        }
        for (i, mut terms) in transpose.into_iter().enumerate() {
            if i.is_multiple_of(4096) {
                cancelled()?;
            }
            let d = self.base.defs[i];
            if d.lower == d.upper {
                continue;
            }
            let cost = costs[i];
            if !cost.is_finite() {
                return Err(Error::Other("dual objective overflow"));
            }
            let bound = if d.lower.is_finite() {
                if d.upper.is_finite() {
                    let upper = dual.column(Bounds::at_most(0.), d.lower - d.upper)?;
                    terms.push((upper, 1.));
                }
                Bounds::at_most(cost)
            } else if d.upper.is_finite() {
                Bounds::at_least(cost)
            } else {
                Bounds::fixed(cost)
            };
            dual.row(bound, terms)?;
        }
        let solution = dual.solve(self.base.solver)?;
        Ok(ids
            .into_iter()
            .map(|(v, scale)| solution.value(v) / factor / scale)
            .collect())
    }

    pub fn sensitivity(&self) -> Result<Sensitivity, Error> {
        cancelled()?;
        let (solution, mut rows) = match self.base.solver {
            #[cfg(feature = "highs")]
            crate::LpSolver::Highs => {
                let ((solution, mut rows), factors) = self.with_balance_retry(|lp, skip| {
                    let factor = cost_units(&lp.objective);
                    let mut scaled = Cow::Borrowed(lp);
                    if factor != 1. {
                        scale_objective(scaled.to_mut(), factor);
                    }
                    let mut result = scaled.solve_highs_with_duals(skip)?;
                    if factor != 1. {
                        result.0.cost = lp.objective_value(&result.0.values)?;
                    }
                    for p in &mut result.1 {
                        *p /= factor;
                    }
                    self.check_limits(&result.0)?;
                    Ok(result)
                })?;
                // (s_i A_i)' y'_i = A_i' (s_i y'_i). Reduced costs below
                // must always use the original matrix and these original prices.
                for (index, scale) in factors {
                    rows[index] *= scale;
                }
                (solution, rows)
            }
            _ => (self.solve(None)?, self.dual_rows()?),
        };
        cancelled()?;

        if rows.len() != self.base.rows.len() || rows.iter().any(|pi| !pi.is_finite()) {
            return Err(Error::Other("incomplete or non-finite row prices"));
        }
        // Work in original units. Computing bᵀπ alone misses fixed variables
        // and a binding *column* bound. In particular r_j < 0 is correct
        // when the primal variable is at its finite upper endpoint.
        let mut rc = vec![Sum::default(); self.num_columns()];
        let mut magnitudes = vec![0.; self.num_columns()];
        for &(i, c) in &self.base.objective {
            rc[i].add(c);
            magnitudes[i] = c.abs();
        }
        let mut value = Sum::default();
        value.add(self.base.constant);
        for (index, (row, &pi)) in self.base.rows.iter().zip(&rows).enumerate() {
            if index.is_multiple_of(4096) {
                cancelled()?;
            }
            if !row.is_equality && pi > 1e-7 {
                return Err(Error::Str(format!("wrong multiplier sign at row {index}")));
            }
            value.add(row.rhs * pi);
            for &(i, c) in &row.terms {
                rc[i].add(-c * pi);
                magnitudes[i] += (c * pi).abs();
            }
        }
        let mut reduced = Vec::with_capacity(rc.len());
        for (i, sum) in rc.into_iter().enumerate() {
            let cost = sum.value();
            if !cost.is_finite() || !magnitudes[i].is_finite() {
                return Err(Error::Other("non-finite reduced cost"));
            }
            let b = self.base.defs[i];
            if cost != 0. {
                let endpoint = if cost > 0. { b.lower } else { b.upper };
                if endpoint.is_finite() {
                    value.add(cost * endpoint);
                } else if cost.abs() > 1e-7 + 64. * f64::EPSILON * magnitudes[i] {
                    return Err(Error::Str(format!(
                        "reduced cost {cost} points to an infinite endpoint at column {i}"
                    )));
                }
            }
            reduced.push(cost);
        }
        let dual_cost = value.value();
        if !dual_cost.is_finite()
            || !solution.cost.is_finite()
            || (dual_cost - solution.cost).abs() > 1e-6 * solution.cost.abs().max(1.)
        {
            return Err(Error::Str(format!(
                "primal and dual objective disagree ({} / {})",
                solution.cost, dual_cost
            )));
        }
        self.reduction.restore_prices(&mut rows);
        let prices = self.base.declared_prices(&rows);
        let limits = rows[self.limits_start..]
            .iter()
            .zip(&self.limit_scales)
            .map(|(p, s)| p * s)
            .collect::<Vec<_>>();
        if prices.iter().chain(&limits).any(|p| !p.is_finite()) {
            return Err(Error::Other("price outside representable range"));
        }
        Ok(Sensitivity {
            solution,
            prices,
            reduced,
            dual_cost,
            limits,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::LpSolver;
    fn close(a: f64, b: f64) {
        assert!((a - b).abs() < 1e-5, "{a} != {b}");
    }
    #[cfg(feature = "highs")]
    #[test]
    fn a_large_binding_limit_retains_the_price_of_a_real_or_paid_unit_after_retry() {
        let required = 2f64.powi(34);
        let trace = 2f64.powi(-22);
        for (penalty, price) in [(None, 1.5), (Some(2.), 1.5), (Some(1.), 1.)] {
            let mut m = Matrix::new();
            let x = m.column(Bounds::NONNEGATIVE, 0.).unwrap();
            let y = m.column(Bounds::NONNEGATIVE, 3.).unwrap();
            m.row(Bounds::fixed(trace), [(x, 1.)]).unwrap();
            let mut model = Study::new(m, LpSolver::Highs).unwrap();
            let metric = model.metric([(y, 2.)]).unwrap();
            model
                .constrain(&metric, Row::AtLeast(required), penalty)
                .unwrap();
            let ((solution, duals), factors) = model
                .with_balance_retry(|lp, skip| {
                    if std::ptr::eq(lp, &model.base) {
                        return Err(Error::Other("force the same retry as a failed witness"));
                    }
                    lp.solve_highs_with_duals(skip)
                })
                .unwrap();
            model.check_limits(&solution).unwrap();
            assert_eq!(solution.cost, required * price);
            assert_eq!(
                metric.value(&solution),
                if price == 1. { 0. } else { required }
            );
            let &(index, unit) = factors.last().unwrap();
            assert_eq!(index, model.limits_start);
            assert!(unit < 1.);
            assert_eq!(duals[index] * unit, -price);
        }
    }

    #[cfg(feature = "highs")]
    #[test]
    fn fallback_preserves_duals_and_never_retries_mathematical_status() {
        let mut m = Matrix::new();
        let ore = m.column(Bounds::NONNEGATIVE, 3.).unwrap();
        let watts = m.column(Bounds::NONNEGATIVE, 1e-5).unwrap();
        let lines = [(1., 5.), (2., 2.), (4., 1.), (4., 8.)]
            .map(|(o, c)| (m.column(Bounds::NONNEGATIVE, c).unwrap(), o, c));
        m.row(
            Bounds::fixed(0.),
            lines.iter().map(|&(v, o, _)| (v, -o)).chain([(ore, 1.)]),
        )
        .unwrap();
        let row = m
            .row(
                Bounds::fixed(0.),
                lines
                    .iter()
                    .map(|&(v, _, c)| (v, -1e9 * c))
                    .chain([(watts, 1.)]),
            )
            .unwrap();
        m.row(Bounds::fixed(1.), lines.iter().map(|&(v, _, _)| (v, 1.)))
            .unwrap();
        let model = Study::new(m, LpSolver::Highs).unwrap();
        let prices = model.sensitivity().unwrap();
        // Exercise the fallback independently of which version of HiGHS rejects
        // the unscaled basis. Prices are per watt even when the retry used MW.
        let ((solution, duals), factors) = model
            .with_balance_retry(|lp, skip| {
                if std::ptr::eq(lp, &model.base) {
                    return Err(Error::Other("numerical failure"));
                }
                lp.solve_highs_with_duals(skip)
            })
            .unwrap();
        close(solution.cost, 10013.);
        let original = prices.price(row).unwrap();
        let row = row.index();
        assert_eq!(factors, [(row, 1e-6)]);
        assert!((duals[row] * factors[0].1 - original).abs() < 1e-10);

        let ((retry, retry_duals), retry_factors) = model
            .with_balance_retry(|lp, skip| {
                if !skip {
                    return Err(Error::Other("numerical failure after internal scaling"));
                }
                lp.solve_highs_with_duals(skip)
            })
            .unwrap();
        assert_eq!(retry_factors, factors);
        close(retry.cost, prices.solution().cost);
        assert!((retry_duals[row] * factors[0].1 - original).abs() < 1e-10);

        for error in [
            Error::Infeasible,
            Error::Unbounded,
            Error::UnsupportedModel("test".into()),
        ] {
            let result = model.with_balance_retry::<()>(|lp, skip| {
                assert!(!skip);
                assert!(std::ptr::eq(lp, &model.base));
                Err(error.clone())
            });
            assert_eq!(result.unwrap_err(), error);
        }
    }

    #[cfg(feature = "microlp")]
    #[test]
    fn a_native_dual_limit_prices_both_the_alternative_and_the_excess_column() {
        let mw = 1e-6;
        for (penalty, avoided_cost) in [(None, 3.), (Some(5.), 3.), (Some(2.), 2.)] {
            let mut lp = Matrix::new();
            let a = lp.column(Bounds::NONNEGATIVE, 1.).unwrap();
            let b = lp.column(Bounds::NONNEGATIVE, 4.).unwrap();
            lp.row(Bounds::fixed(100.), [(a, 1.), (b, 1.)]).unwrap();
            let mut m = Study::new(lp, LpSolver::Microlp).unwrap();
            let power = m.metric([(a, mw)]).unwrap();
            m.constrain(&power, Row::AtMost(60. * mw), penalty.map(|p| p / mw))
                .unwrap();
            assert_ne!(power.scale, 1.);
            let rows = m.explicit_dual(true).unwrap();
            close(-rows[m.limits_start] * power.scale * mw, avoided_cost);
            let dual: f64 = m.base.rows.iter().zip(rows).map(|(r, p)| r.rhs * p).sum();
            close(dual, 100. + 40. * avoided_cost);
            close(m.solve(None).unwrap().cost, dual);
        }
    }
}
