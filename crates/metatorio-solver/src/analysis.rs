//! Read-only queries over the same sparse LP as an ordinary factory solve.
//! No variable is inferred from a net balance. In particular, an external supply
//! is its own non-negative column even if the item is recycled in the factory.

mod exclusive;
mod frontier;
pub use frontier::{Frontier, FrontierOptions, FrontierPoint};

use crate::activities::Row;
use crate::lp::{EditSession, LpSolution, ParsedRow, PreparedLp};
use crate::lp_model::{Expression, ResolutionError as Error, Variable, variable};
use crate::numerics::{LimitValue, Sum, scale_up};
use crate::solver::{FlowSpec, SolverData, SolverSolution, decode_solution};
use crate::{AIndexMap, Flow, ItemIdent};
use std::sync::Arc;

/// A linear observable with the model's column numbering. Only the LP sees
/// internal units. Public values, penalties and shadow prices are native.
#[derive(Clone, Debug)]
pub struct Metric {
    terms: Vec<(usize, f64)>,
    scale: f64,
    // An offset has no meaning in another model, even with the same width.
    owner: Arc<()>,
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

impl Metric {
    /// Evaluate on a solution of the same model that produced this metric.
    pub fn value(&self, solution: &LpSolution) -> f64 {
        self.internal_value(solution) / self.scale
    }

    fn internal_value(&self, solution: &LpSolution) -> f64 {
        let mut sum = Sum::default();
        for &(i, c) in &self.terms {
            sum.add(c * solution.value(Variable(i)));
        }
        sum.value()
    }

    /// Rescale the entire observable once, including any equality used to
    /// pin a frontier vertex. Scaling individual terms would change the LP.
    fn from_terms(owner: Arc<()>, mut terms: Vec<(usize, f64)>) -> Self {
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
        }
    }
}

pub struct Model<I: ItemIdent, R: ItemIdent> {
    identity: Arc<()>,
    data: SolverData<I, R>,
    base: PreparedLp,
    activities: AIndexMap<R, Variable>,
    supplies: AIndexMap<I, Variable>,
    balances: AIndexMap<I, usize>,
    target_start: usize,
    limits_start: usize,
    limit_scales: Vec<f64>,
}

pub struct Sensitivity<I, R> {
    pub solution: LpSolution,
    /// Marginal cost of a unit demand, including all overlapping target expressions.
    pub prices: Flow<I>,
    pub targets: Vec<f64>,
    /// Marginal costs for the upper-bound rows, in insertion order.
    pub limits: Vec<f64>,
    /// c - A'π for every mechanism. Includes the contributions of extra bounds.
    pub reduced: Flow<R>,
    pub dual_cost: f64,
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
    if factor != 1. {
        for (_, c) in &mut lp.objective {
            *c *= factor;
        }
        lp.constant *= factor;
    }
}

fn solve_primal(
    mut lp: PreparedLp,
    session: Option<&EditSession>,
    manual_scaling: bool,
) -> Result<LpSolution, Error> {
    let factor = cost_units(&lp.objective);
    scale_objective(&mut lp, factor);
    let mut solution = if manual_scaling {
        #[cfg(feature = "highs")]
        {
            lp.solve_highs_with_duals(true)?.0
        }
        #[cfg(not(feature = "highs"))]
        unreachable!("manual scaling is only used with HiGHS")
    } else {
        lp.solve(session)?
    };
    solution.cost /= factor;
    Ok(solution)
}

impl<I: ItemIdent, R: ItemIdent> Model<I, R> {
    pub fn new(data: SolverData<I, R>) -> Result<Self, Error> {
        cancelled()?;
        if data.target.is_empty() {
            return Err(Error::Other("没有目标物品"));
        }
        let built = data.assemble(|_, _| {}).map_err(Error::Str)?;
        let limits_start = built.constraints.len();
        let target_start = limits_start - data.target.len();
        let base = PreparedLp::parse(
            built.objective,
            built.constraints,
            built.variables,
            data.solver,
        )?;
        Ok(Self {
            identity: Arc::new(()),
            data,
            base,
            activities: built.flow_vars,
            supplies: built.source_vars,
            balances: built.item_to_constraint,
            target_start,
            limits_start,
            limit_scales: Vec::new(),
        })
    }

    pub fn data(&self) -> &SolverData<I, R> {
        &self.data
    }

    pub fn size(&self) -> crate::ProblemSize {
        crate::ProblemSize {
            variables: self.base.defs.len(),
            constraints: self.base.rows.len(),
        }
    }

    pub fn cost(&self) -> Metric {
        Metric {
            terms: self.base.objective.clone(),
            scale: 1.,
            owner: self.identity.clone(),
        }
    }

    pub fn metric(
        &self,
        activity: impl Fn(&R, &FlowSpec<I>) -> f64,
        supply: impl Fn(&I, f64) -> f64,
    ) -> Metric {
        let Ok(metric) = self.try_metric::<std::convert::Infallible>(
            |r, spec| Ok(activity(r, spec)),
            |i, cost| Ok(supply(i, cost)),
        );
        metric
    }

    /// Compile a sparse observable in one pass. Failed or cancelled
    /// evaluations cannot publish a partially compiled row.
    pub fn try_metric<E>(
        &self,
        mut activity: impl FnMut(&R, &FlowSpec<I>) -> Result<f64, E>,
        mut supply: impl FnMut(&I, f64) -> Result<f64, E>,
    ) -> Result<Metric, E> {
        let mut terms = Vec::new();
        for (r, v) in &self.activities {
            let c = activity(r, &self.data.flows[r])?;
            if c != 0. {
                terms.push((v.0, c));
            }
        }
        for (i, v) in &self.supplies {
            let c = supply(i, self.data.sources[i])?;
            if c != 0. {
                terms.push((v.0, c));
            }
        }
        Ok(Metric::from_terms(self.identity.clone(), terms))
    }

    /// Attach a hard row without visiting unrelated activities. Keys refer
    /// to this model's activity columns, never to implicit sources. Return
    /// the exact observable for reporting the row in its declared units.
    pub fn activity_row(
        &mut self,
        bound: Row,
        coefficients: impl IntoIterator<Item = (R, f64)>,
    ) -> Result<Metric, Error> {
        let mut terms = Vec::new();
        for (n, (id, weight)) in coefficients.into_iter().enumerate() {
            if n.is_multiple_of(4096) {
                cancelled()?;
            }
            let v = self
                .activities
                .get(&id)
                .ok_or_else(|| Error::Str(format!("约束引用了不存在的活动 {id:?}")))?;
            if !weight.is_finite() {
                return Err(Error::Other("活动约束权重必须是有限数"));
            }
            if weight != 0. {
                terms.push((v.0, weight));
            }
        }
        // Matrix backends do not agree on repeated column indices.
        terms.sort_unstable_by_key(|&(i, _)| i);
        if terms.windows(2).any(|pair| pair[0].0 == pair[1].0) {
            return Err(Error::Other("约束重复指定活动，请先合并权重"));
        }
        let metric = Metric::from_terms(self.identity.clone(), terms);
        self.add_bound(&metric, bound, None)?;
        Ok(metric)
    }

    pub fn activities<'a>(&'a self, sol: &'a LpSolution) -> impl Iterator<Item = (&'a R, f64)> {
        self.activities.iter().map(|(r, &v)| (r, sol.value(v)))
    }

    pub fn supplies<'a>(&'a self, sol: &'a LpSolution) -> impl Iterator<Item = (&'a I, f64)> {
        self.supplies.iter().map(|(i, &v)| (i, sol.value(v)))
    }

    /// Tight, non-idle balance rows only. Exclude zero-activity equalities and
    /// untouched commodities in the full candidate model.
    pub fn binding<'a>(&'a self, sol: &'a LpSolution) -> impl Iterator<Item = &'a I> {
        self.balances.iter().filter_map(|(key, &index)| {
            let row = &self.base.rows[index];
            let (mut net, mut gross) = (0., 0.);
            for &(i, c) in &row.terms {
                let v = sol.value(Variable(i)) * c;
                net += v;
                gross += v.abs();
            }
            (gross > 1e-10 && (net - row.rhs).abs() <= 1e-7 * gross.max(1.)).then_some(key)
        })
    }

    pub fn decode(&self, sol: LpSolution) -> SolverSolution<I, R> {
        decode_solution(sol, &self.activities, &self.balances, &self.data.flows)
    }

    fn validate(&self, metric: &Metric) -> Result<(), Error> {
        if !Arc::ptr_eq(&metric.owner, &self.identity)
            || metric
                .terms
                .iter()
                .any(|&(i, c)| i >= self.base.defs.len() || !c.is_finite())
        {
            return Err(Error::Other("指标系数无效或变量不属于当前模型"));
        }
        if self.base.solver == crate::LpSolver::Highs
            && metric
                .terms
                .iter()
                .any(|&(_, c)| c != 0. && (c.abs() <= 1e-9 || c.abs() >= 1e15))
        {
            return Err(Error::Other(
                "指标系数跨度过大，HiGHS 无法完整保留约束，请调整单位或求解后端",
            ));
        }
        Ok(())
    }

    /// The multiplier is +1 for an upper bound and -1 for a lower bound.
    /// A positive penalty creates an independent nonnegative excess column.
    pub fn limit(
        &mut self,
        metric: &Metric,
        lower: bool,
        value: f64,
        penalty: Option<f64>,
    ) -> Result<(), Error> {
        let bound = if lower {
            Row::AtLeast(value)
        } else {
            Row::AtMost(value)
        };
        self.add_bound(metric, bound, penalty)
    }

    fn add_bound(
        &mut self,
        metric: &Metric,
        bound: Row,
        penalty: Option<f64>,
    ) -> Result<(), Error> {
        self.validate(metric)?;
        let value = bound.rhs() * metric.scale;
        let penalty = penalty.map(|p| p / metric.scale);
        if !value.is_finite() || penalty.is_some_and(|p| !p.is_finite() || p <= 0.) {
            return Err(Error::Other("预算必须有限，松弛罚值必须为正有限数"));
        }
        let sign = if matches!(bound, Row::AtLeast(_)) {
            -1.0
        } else {
            1.0
        };
        let mut terms: Vec<_> = metric.terms.iter().map(|&(i, c)| (i, sign * c)).collect();
        if let Some(p) = penalty {
            let i = self.base.defs.len();
            self.base.defs.push(variable().min(0.));
            self.base.objective.push((i, p));
            terms.push((i, -1.0));
        }
        self.base.rows.push(ParsedRow {
            terms,
            is_equality: matches!(bound, Row::Equal(_)),
            rhs: sign * value,
        });
        self.limit_scales.push(metric.scale);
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
                let mut factors = scale_balances(&mut scaled.rows[..self.target_start]);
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

    /// A tiny negative column times a large coefficient is not usable
    /// capacity. Check both the submitted row and the physical, nonnegative
    /// plan, including any paid excess variable. Large totals only receive a
    /// rounding allowance, not a percentage of a potentially huge budget.
    fn check_limits(&self, sol: &LpSolution) -> Result<(), Error> {
        for (index, row) in self.base.rows[self.limits_start..].iter().enumerate() {
            let mut value = LimitValue::default();
            for &(i, a) in &row.terms {
                let x = sol.value(Variable(i));
                let def = &self.base.defs[i];
                value.add(a, x, x.max(def.get_min()).min(def.get_max()));
            }
            let violation = value.excess(row.rhs, 1.).or_else(|| {
                if row.is_equality {
                    value.excess(row.rhs, -1.)
                } else {
                    None
                }
            });
            if let Some(violation) = violation {
                return Err(Error::Str(format!(
                    "预算约束 {} 数值残差超限（{}），请检查指标单位和求解精度",
                    index + 1,
                    violation / self.limit_scales[index]
                )));
            }
        }
        Ok(())
    }

    pub fn solve(&self, session: Option<&EditSession>) -> Result<LpSolution, Error> {
        self.with_balance_retry(|lp, skip| {
            let solution = solve_primal(lp.clone(), session, skip)?;
            self.check_limits(&solution)?;
            Ok(solution)
        })
        .map(|(s, _)| s)
    }

    /// An explicit dual also supports backends that only expose primal solutions.
    /// Eliminate fixed columns before transposing. With min c'x, Ax<=b the
    /// multiplier is nonpositive. Equalities have unrestricted multipliers.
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

    fn explicit_dual(&self, native_limits: bool) -> Result<Vec<f64>, Error> {
        let mut vars = crate::lp_model::ProblemVariables::new();
        let mut transpose = vec![Expression::default(); self.base.defs.len()];
        let mut objective = Expression::default();
        let mut indices = Vec::with_capacity(self.base.rows.len());
        for (index, row) in self.base.rows.iter().enumerate() {
            // Changing the unit of one dual variable divides its whole
            // column (including soft excess) and its objective by s. Map
            // it back before checking reduced costs in the original LP.
            let scale = if native_limits && index >= self.limits_start {
                self.limit_scales[index - self.limits_start]
            } else {
                1.
            };
            let v = vars.add(if row.is_equality {
                variable()
            } else {
                variable().max(0.)
            });
            indices.push((v, scale));
            let mut b = row.rhs;
            for &(i, c) in &row.terms {
                let d = &self.base.defs[i];
                if d.get_min() == d.get_max() {
                    b -= d.get_min() * c;
                } else {
                    transpose[i].add_term(v, c / scale);
                }
            }
            objective.add_term(v, -b / scale);
        }
        let factor = cost_units(&self.base.objective);
        let mut costs = vec![0.; self.base.defs.len()];
        for &(i, c) in &self.base.objective {
            costs[i] = c * factor;
        }
        let rows = transpose
            .into_iter()
            .enumerate()
            .filter_map(|(i, e)| {
                let d = &self.base.defs[i];
                (d.get_min() != d.get_max()).then(|| e.leq(costs[i]))
            })
            .collect();
        let solution = PreparedLp::parse(objective, rows, vars, self.base.solver)?.solve(None)?;
        Ok(indices
            .into_iter()
            .map(|(v, scale)| solution.value(v) / factor / scale)
            .collect())
    }

    pub fn sensitivity(&self) -> Result<Sensitivity<I, R>, Error> {
        cancelled()?;
        let (solution, rows) = match self.base.solver {
            #[cfg(feature = "highs")]
            crate::LpSolver::Highs => {
                let ((solution, mut rows), factors) = self.with_balance_retry(|lp, skip| {
                    let factor = cost_units(&lp.objective);
                    let mut scaled = std::borrow::Cow::Borrowed(lp);
                    if factor != 1. {
                        scale_objective(scaled.to_mut(), factor);
                    }
                    let mut result = scaled.solve_highs_with_duals(skip)?;
                    result.0.cost /= factor;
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
        let mut prices = Flow::default();
        for (item, &index) in &self.balances {
            let row = &self.base.rows[index];
            // geq(0) was negated when parsed into <= form.
            prices.insert(
                item.clone(),
                if row.is_equality {
                    rows[index]
                } else {
                    -rows[index]
                },
            );
        }
        let targets = rows[self.target_start..self.limits_start].to_vec();
        for (target, &price) in self.data.target.iter().zip(&targets) {
            for (item, &weight) in &target.coefficients {
                *prices.entry(item.clone()).or_default() += price * weight;
            }
        }
        let mut rc = vec![0.; self.base.defs.len()];
        for &(i, c) in &self.base.objective {
            rc[i] = c;
        }
        let mut dual_cost = self.base.constant;
        for (row, &pi) in self.base.rows.iter().zip(&rows) {
            dual_cost += row.rhs * pi;
            for &(i, c) in &row.terms {
                rc[i] -= c * pi;
            }
        }
        for (i, d) in self.base.defs.iter().enumerate() {
            if d.get_min() == d.get_max() {
                dual_cost += rc[i] * d.get_min();
            }
        }
        if !dual_cost.is_finite()
            || !solution.cost.is_finite()
            || (dual_cost - solution.cost).abs() > 1e-6 * solution.cost.abs().max(1.)
            || rows.iter().chain(&rc).any(|v| !v.is_finite())
        {
            return Err(Error::Str(format!(
                "原始与对偶解不一致，无法定价（{} / {}）",
                solution.cost, dual_cost
            )));
        }
        let reduced = self
            .activities
            .iter()
            .map(|(r, v)| (r.clone(), rc[v.0]))
            .collect();
        Ok(Sensitivity {
            solution,
            prices,
            targets,
            limits: rows[self.limits_start..]
                .iter()
                .zip(&self.limit_scales)
                .map(|(price, scale)| price * scale)
                .collect(),
            reduced,
            dual_cost,
        })
    }
}

#[cfg(test)]
mod tests;
