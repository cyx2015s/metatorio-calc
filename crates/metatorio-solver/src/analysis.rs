//! Read-only queries over the same sparse LP as an ordinary factory solve.
//! No variable is inferred from a net balance. In particular, an external supply
//! is its own non-negative column even if the item is recycled in the factory.

mod frontier;
pub use frontier::{Frontier, FrontierOptions, FrontierPoint};

use crate::lp::{EditSession, LpSolution, ParsedRow, PreparedLp};
use crate::lp_model::{Expression, ResolutionError as Error, Variable, variable};
use crate::solver::{FlowSpec, SolverData, SolverSolution, decode_solution};
use crate::{AIndexMap, Flow, ItemIdent};

/// A linear observable in original units, with the model's column numbering.
#[derive(Clone, Debug)]
pub struct Metric(pub(super) Vec<(usize, f64)>);

impl Metric {
    pub fn value(&self, solution: &LpSolution) -> f64 {
        self.0
            .iter()
            .map(|&(i, c)| c * solution.value(Variable(i)))
            .sum()
    }
}

pub struct Model<I: ItemIdent, R: ItemIdent> {
    data: SolverData<I, R>,
    base: PreparedLp,
    activities: AIndexMap<R, Variable>,
    supplies: AIndexMap<I, Variable>,
    balances: AIndexMap<I, usize>,
    target_start: usize,
    limits_start: usize,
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

fn solve_primal(
    lp: PreparedLp,
    session: Option<&EditSession>,
    manual_scaling: bool,
) -> Result<LpSolution, Error> {
    #[cfg(feature = "highs")]
    if manual_scaling {
        return lp.solve_highs_with_duals(true).map(|(sol, _)| sol);
    }
    #[cfg(not(feature = "highs"))]
    debug_assert!(!manual_scaling);
    lp.solve(session)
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
            data,
            base,
            activities: built.flow_vars,
            supplies: built.source_vars,
            balances: built.item_to_constraint,
            target_start,
            limits_start,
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
        Metric(self.base.objective.clone())
    }

    pub fn metric(
        &self,
        activity: impl Fn(&R, &FlowSpec<I>) -> f64,
        supply: impl Fn(&I, f64) -> f64,
    ) -> Metric {
        let terms = self
            .activities
            .iter()
            .map(|(r, v)| (v.0, activity(r, &self.data.flows[r])))
            .chain(
                self.supplies
                    .iter()
                    .map(|(i, v)| (v.0, supply(i, self.data.sources[i]))),
            )
            .filter(|&(_, c)| c != 0.0)
            .collect();
        Metric(terms)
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
        if metric
            .0
            .iter()
            .any(|&(i, c)| i >= self.base.defs.len() || !c.is_finite())
        {
            return Err(Error::Other("指标系数无效或变量不属于当前模型"));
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
        self.validate(metric)?;
        if !value.is_finite() || penalty.is_some_and(|p| !p.is_finite() || p <= 0.) {
            return Err(Error::Other("预算必须有限，松弛罚值必须为正有限数"));
        }
        let sign = if lower { -1.0 } else { 1.0 };
        let mut terms: Vec<_> = metric.0.iter().map(|&(i, c)| (i, sign * c)).collect();
        if let Some(p) = penalty {
            let i = self.base.defs.len();
            self.base.defs.push(variable().min(0.));
            self.base.objective.push((i, p));
            terms.push((i, -1.0));
        }
        self.base.rows.push(ParsedRow {
            terms,
            is_equality: false,
            rhs: sign * value,
        });
        Ok(())
    }

    /// Keep the ordinary basis whenever it solves. On numerical errors try
    /// scaled balance rows, then disable automatic simplex scaling. In
    /// particular a binding Pareto cap can leave a degenerate postsolve.
    /// Never change user bounds, targets or costs, or retry infeasibility.
    fn with_balance_retry<T>(
        &self,
        solve: impl Fn(&PreparedLp, bool) -> Result<T, Error>,
    ) -> Result<(T, Vec<(usize, f64)>), Error> {
        match solve(&self.base, false) {
            Ok(result) => Ok((result, Vec::new())),
            Err(error @ (Error::Str(_) | Error::Other(_)))
                if cfg!(feature = "highs") && self.base.solver == crate::LpSolver::Highs =>
            {
                cancelled()?;
                let mut scaled = self.base.clone();
                let factors = scale_balances(&mut scaled.rows[..self.target_start]);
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

    pub fn solve(&self, session: Option<&EditSession>) -> Result<LpSolution, Error> {
        self.with_balance_retry(|lp, skip| solve_primal(lp.clone(), session, skip))
            .map(|(s, _)| s)
    }

    /// An explicit dual also supports backends that only expose primal solutions.
    /// Eliminate fixed columns before transposing. With min c'x, Ax<=b the
    /// multiplier is nonpositive. Equalities have unrestricted multipliers.
    fn dual_rows(&self) -> Result<Vec<f64>, Error> {
        let mut vars = crate::lp_model::ProblemVariables::new();
        let mut transpose = vec![Expression::default(); self.base.defs.len()];
        let mut objective = Expression::default();
        let mut indices = Vec::with_capacity(self.base.rows.len());
        for row in &self.base.rows {
            let v = vars.add(if row.is_equality {
                variable()
            } else {
                variable().max(0.)
            });
            indices.push(v);
            let mut b = row.rhs;
            for &(i, c) in &row.terms {
                let d = &self.base.defs[i];
                if d.get_min() == d.get_max() {
                    b -= d.get_min() * c;
                } else {
                    transpose[i].add_term(v, c);
                }
            }
            objective.add_term(v, -b);
        }
        let mut costs = vec![0.; self.base.defs.len()];
        for &(i, c) in &self.base.objective {
            costs[i] = c;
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
        Ok(indices.into_iter().map(|v| solution.value(v)).collect())
    }

    pub fn sensitivity(&self) -> Result<Sensitivity<I, R>, Error> {
        cancelled()?;
        let (solution, rows) = match self.base.solver {
            #[cfg(feature = "highs")]
            crate::LpSolver::Highs => {
                let ((solution, mut rows), factors) =
                    self.with_balance_retry(PreparedLp::solve_highs_with_duals)?;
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
            limits: rows[self.limits_start..].to_vec(),
            reduced,
            dual_cost,
        })
    }
}

#[cfg(test)]
mod tests;
