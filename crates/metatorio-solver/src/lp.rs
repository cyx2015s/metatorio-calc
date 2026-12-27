//! 连续 LP 的应用适配：项目级后端选择与直接错误透出。
//!
//! 保留所选后端的不可行、无界和中断状态。HiGHS 的最优点在交付前复核原始约束。
//! 仅当最优点缺少可用的生产见证时，尝试按同一 LP 的新单位复算并重新检查。
use crate::lp_model::{
    Constraint, Expression, ProblemVariables, ResolutionError, Variable, VariableDefinition,
};
use crate::lp_solver::LpSolver;

#[cfg(feature = "highs")]
mod bound_scale;
#[cfg(feature = "clarabel")]
mod closed;
#[cfg(any(feature = "highs", feature = "microlp"))]
mod witness;
#[cfg(feature = "highs")]
pub(crate) use bound_scale::BoundScale;
#[cfg(feature = "highs")]
mod edits;
#[cfg(feature = "highs")]
pub use edits::EditSession;
#[cfg(not(feature = "highs"))]
#[derive(Debug, Default)]
pub struct EditSession;

/// 一次求解的记录（随结果返回给上层）。
#[derive(Debug, Clone, Default, PartialEq)]
pub struct SolveReport {
    /// 参与求解的变量数。
    pub variables_before: usize,
    /// 解里非零的变量数（顶点解下就是支撑集大小）。
    pub variables_after: usize,
    /// 本次实际选用的后端。
    pub solver: LpSolver,
}

/// 求解结果（原问题空间）。
pub struct LpSolution {
    values: Vec<f64>,
    /// 上层按约束下标读取还原比例；两个后端都已还原原问题空间，恒为 1.0。
    pub dual_scales: Vec<f64>,
    pub cost: f64,
    /// 与 dual_scales 同理，恒为 1.0（保留给上层的取值还原路径）。
    pub global_scale: f64,
    /// 本次求解的记录（见 SolveReport）。
    pub report: SolveReport,
}

impl LpSolution {
    /// 变量在原问题空间的取值；没有记录（变量不存在）的为 0。
    pub fn value(&self, var: Variable) -> f64 {
        self.values.get(var.0).copied().unwrap_or(0.0)
    }

    /// 后端已经还原原问题空间的值，恒为 1.0。
    pub fn prim_scale(&self, _var: Variable) -> f64 {
        1.0
    }
}

/// 解析后的一行约束：sum(coeff * x) {==,<=} rhs（rhs = -表达式常数项）。
#[derive(Debug, Clone)]
pub(crate) struct ParsedRow {
    pub(crate) is_equality: bool,
    pub(crate) rhs: f64,
    /// (变量下标, 系数)
    pub(crate) terms: Vec<(usize, f64)>,
}

#[cfg(any(feature = "clarabel", feature = "highs", feature = "microlp"))]
mod good_lp_backend {
    use super::*;
    #[cfg(feature = "microlp")]
    use good_lp::Solution;
    use good_lp::SolverModel;
    #[cfg(feature = "clarabel")]
    use good_lp::solvers::clarabel::clarabel;
    #[cfg(feature = "highs")]
    use good_lp::solvers::highs::highs;
    #[cfg(feature = "microlp")]
    use good_lp::solvers::microlp::microlp;

    /// 由解析后的 LP 构建出的 good_lp 问题。
    pub(super) struct BuiltProblem {
        pub(super) variables: good_lp::ProblemVariables,
        #[cfg(feature = "microlp")]
        pub(super) vars_in_order: Vec<good_lp::Variable>,
        pub(super) objective: good_lp::Expression,
        pub(super) constraints: Vec<good_lp::Constraint>,
        /// 出现「不含任何变量、又不可能满足」的约束（例如目标物品根本不在任何流里，
        /// 目标约束退化成 0 == 1）→ 原问题不可行，不必交给后端。
        pub(super) trivially_infeasible: bool,
    }

    pub(super) fn build_problem(
        defs: &[VariableDefinition],
        objective: &[(usize, f64)],
        rows: &[ParsedRow],
        units: Option<&[f64]>,
        block_factors: Option<&[f64]>,
    ) -> BuiltProblem {
        let factor = |i: usize| block_factors.map_or(1., |f| f[i]);
        let mut variables = good_lp::ProblemVariables::new();
        let vars_in_order: Vec<_> = defs
            .iter()
            .enumerate()
            .map(|(i, d)| {
                variables.add(
                    good_lp::variable()
                        .min(d.get_min() * factor(i))
                        .max(d.get_max() * factor(i))
                        .name(d.get_name()),
                )
            })
            .collect();
        let fold = |terms: &[(usize, f64)]| -> good_lp::Expression {
            terms
                .iter()
                .map(|&(index, coeff)| {
                    vars_in_order[index] * (coeff * units.map_or(1., |u| u[index]))
                })
                .fold(good_lp::Expression::from(0.0), |acc, term| acc + term)
        };
        let objective_expr = fold(objective);
        let mut constraints = Vec::new();
        let mut trivially_infeasible = false;
        for row in rows {
            if row.terms.is_empty() {
                if (row.is_equality && row.rhs != 0.) || (!row.is_equality && row.rhs < 0.0) {
                    trivially_infeasible = true;
                }
                continue;
            }
            let expr = fold(&row.terms);
            let rhs = row.rhs * factor(row.terms[0].0);
            let constraint = if row.is_equality {
                expr.eq(rhs)
            } else {
                expr.leq(rhs)
            };
            constraints.push(constraint);
        }
        BuiltProblem {
            #[cfg(feature = "microlp")]
            vars_in_order,
            variables,
            objective: objective_expr,
            constraints,
            trivially_infeasible,
        }
    }

    #[cfg(feature = "highs")]
    pub(super) fn highs_model(
        defs: &[VariableDefinition],
        objective: &[(usize, f64)],
        rows: &[ParsedRow],
    ) -> Result<highs::Model, ResolutionError> {
        highs_model_in_units(
            defs,
            objective,
            rows,
            None,
            BoundScale::for_lp(defs, rows),
            None,
        )
    }

    #[cfg(feature = "highs")]
    pub(super) fn highs_model_in_units(
        defs: &[VariableDefinition],
        objective: &[(usize, f64)],
        rows: &[ParsedRow],
        units: Option<&[f64]>,
        scale: BoundScale,
        block_factors: Option<&[f64]>,
    ) -> Result<highs::Model, ResolutionError> {
        let full = build_problem(defs, objective, rows, units, block_factors);
        if full.trivially_infeasible {
            return Err(ResolutionError::Infeasible);
        }
        let mut model = full
            .variables
            .minimise(full.objective)
            .using(highs)
            .with_all(full.constraints)
            .try_into_inner()
            .map_err(map_error)?;
        model.make_quiet();
        scale.apply(&mut model)?;
        if block_factors.is_some() && scale.exponent() == 0 {
            model
                .try_set_option("primal_feasibility_tolerance", 1e-10_f64)
                .map_err(|e| {
                    ResolutionError::Str(format!("HiGHS primal_feasibility_tolerance: {e:?}"))
                })?;
        }
        Ok(model)
    }

    /// Only a reported optimum with an invalid physical witness is
    /// retried. An infeasible, unbounded or interrupted LP stays so.
    #[cfg(feature = "highs")]
    pub(super) fn checked_highs(
        defs: &[VariableDefinition],
        objective: &[(usize, f64)],
        rows: &[ParsedRow],
        units: Option<&[f64]>,
        manual_scaling: bool,
        activity: bool,
    ) -> Result<(Vec<f64>, highs::Solution), ResolutionError> {
        let mut scale = BoundScale::for_lp(defs, rows);
        let mut invalid = None;
        let mut skip_presolve = manual_scaling;
        let mut blocks: Option<Vec<f64>> = None;
        loop {
            crate::control::check_cancelled().map_err(ResolutionError::Str)?;
            let mut model =
                highs_model_in_units(defs, objective, rows, units, scale, blocks.as_deref())?;
            if activity {
                set_activity_tolerances(&mut model)?;
            }
            if manual_scaling {
                // Final analysis retry after row and column conditioning.
                model.set_option("simplex_scale_strategy", 0_i32);
            }
            if skip_presolve {
                model.set_option("presolve", "off");
            }
            // An initial optimum with an invalid witness followed by a
            // contradictory status is a numerical failure. Do not certify
            // infeasibility from the retry.
            let point = match highs_optimum(model) {
                Err(conflict @ (ResolutionError::Infeasible | ResolutionError::Unbounded))
                    if invalid.is_some() =>
                {
                    return Err(ResolutionError::Str(format!(
                        "HiGHS 的原始最优解与重试状态 {conflict} 冲突，{}",
                        invalid.unwrap()
                    )));
                }
                result => result?.get_solution(),
            };
            let mut values = point.columns().to_vec();
            if let Some(factors) = &blocks {
                for (v, f) in values.iter_mut().zip(factors) {
                    *v /= *f;
                }
            }
            // Activity programs have their own validation in native units
            // including reduced costs and the dual gap.
            if !activity
                && let Err(error) = witness::certify(defs, rows, &mut values, units, objective)
            {
                if invalid.is_some() {
                    return Err(error);
                }
                let refined = scale.refine();
                blocks = scale.independent_units(defs, rows)?;
                if !refined && blocks.is_none() {
                    if skip_presolve {
                        return Err(error);
                    }
                    // A large demand may leave no useful change of units.
                    // Postsolve can lose a small upstream balance. Retry the
                    // original matrix once, retaining native simplex scaling.
                    skip_presolve = true;
                }
                invalid = Some(error);
                continue;
            }
            return Ok((values, point));
        }
    }

    #[cfg(feature = "highs")]
    pub(super) fn highs_optimum(
        model: highs::Model,
    ) -> Result<highs::SolvedModel, ResolutionError> {
        use highs::{HighsModelStatus, HighsSolutionStatus};
        let solved = crate::control::run_highs(model)?;
        match solved.status() {
            HighsModelStatus::Optimal
                if solved.primal_solution_status() == HighsSolutionStatus::Feasible =>
            {
                Ok(solved)
            }
            HighsModelStatus::Infeasible => Err(ResolutionError::Infeasible),
            HighsModelStatus::Unbounded => Err(ResolutionError::Unbounded),
            status => Err(ResolutionError::Str(format!("HiGHS: {status:?}"))),
        }
    }

    #[cfg(feature = "microlp")]
    fn solve_microlp(
        defs: &[VariableDefinition],
        objective: &[(usize, f64)],
        rows: &[ParsedRow],
    ) -> Result<Vec<f64>, ResolutionError> {
        let full = build_problem(defs, objective, rows, None, None);
        if full.trivially_infeasible {
            return Err(ResolutionError::Infeasible);
        }
        let model = full.variables.minimise(full.objective).using(microlp);
        let solution = model
            .with_all(full.constraints)
            .solve()
            .map_err(map_error)?;
        let mut values: Vec<_> = full
            .vars_in_order
            .iter()
            .map(|var| solution.value(*var))
            .collect();
        // A roundoff-sized positive orbital drop with no supplier in
        // space would otherwise become a durable entry in the user's plan.
        witness::certify(defs, rows, &mut values, None, objective)?;
        Ok(values)
    }

    #[cfg(feature = "clarabel")]
    pub(super) fn solve_clarabel(
        defs: &[VariableDefinition],
        objective: &[(usize, f64)],
        rows: &[ParsedRow],
        prices: Option<&mut Vec<f64>>,
    ) -> Result<Vec<f64>, ResolutionError> {
        use ::clarabel::solver::SolverStatus;
        let full = build_problem(defs, objective, rows, None, None);
        if full.trivially_infeasible {
            return Err(ResolutionError::Infeasible);
        }
        let mut model = full.variables.minimise(full.objective).using(clarabel);
        let tight = prices.is_some();
        if tight {
            // Continuous equipment reports are checked in the original units,
            // including nearly idle columns on capacity breakpoints.
            model
                .settings()
                .tol_feas(1e-12)
                .tol_gap_abs(1e-12)
                .tol_gap_rel(1e-12);
        }
        let mut references = Vec::new();
        for row in full.constraints {
            let reference = model.add_constraint(row);
            if tight {
                references.push(reference);
            }
        }
        let mut solution = model.solve().map_err(map_error)?;
        // good_lp::Solution::status reports Optimal even for the ray returned
        // on dual infeasibility. Never publish that ray as a primal plan.
        let mut values = match solution.inner().status {
            SolverStatus::DualInfeasible
                if objective.iter().all(|&(i, c)| {
                    if c < 0. {
                        defs[i].get_max().is_finite()
                    } else {
                        c == 0. || defs[i].get_min().is_finite()
                    }
                }) =>
            {
                return Err(ResolutionError::Other(
                    "Clarabel: invalid ray for a bounded objective",
                ));
            }
            SolverStatus::DualInfeasible => return Err(ResolutionError::Unbounded),
            SolverStatus::Solved | SolverStatus::AlmostSolved => {
                if let Some(prices) = prices {
                    use good_lp::{DualValues, SolutionWithDual};
                    let dual = solution.compute_dual();
                    let mut references = references.into_iter();
                    for row in rows {
                        prices.push(if row.terms.is_empty() {
                            0.
                        } else {
                            dual.dual(
                                references
                                    .next()
                                    .ok_or(ResolutionError::Other("missing Clarabel row"))?,
                            )
                        });
                    }
                }
                solution.into_inner().x
            }
            status => return Err(ResolutionError::Str(format!("Clarabel: {status:?}"))),
        };
        recover_clarabel_point(defs, objective, rows, &mut values, tight);
        Ok(values)
    }

    // A barrier method may split an arbitrary amount among interchangeable
    // columns. Choose a reproducible representative without perturbing the
    // objective. Compare all entries exactly, including any extra budget row.
    // A finite upper bound or nonzero lower bound invalidates the transfer.
    #[cfg(feature = "clarabel")]
    fn recover_clarabel_point(
        defs: &[VariableDefinition],
        objective: &[(usize, f64)],
        rows: &[ParsedRow],
        values: &mut [f64],
        nonnegative_activities: bool,
    ) {
        let mut columns = vec![Vec::new(); defs.len()];
        for (r, terms) in rows
            .iter()
            .map(|r| r.terms.as_slice())
            .chain([objective])
            .enumerate()
        {
            for &(j, a) in terms {
                if a != 0. {
                    columns[j].push((r, a.to_bits()));
                }
            }
        }
        if nonnegative_activities {
            super::closed::restore(rows, &columns, values);
        }
        let mut first = ahash::AHashMap::new();
        for (i, col) in columns.into_iter().enumerate() {
            if defs[i].get_min() == 0. && defs[i].get_max() == f64::INFINITY && values[i] > 0. {
                let j = *first.entry(col).or_insert(i);
                if i != j && (values[j] + values[i]).is_finite() {
                    values[j] += values[i];
                    values[i] = 0.;
                }
            }
        }
    }

    pub(super) fn map_error(error: good_lp::ResolutionError) -> ResolutionError {
        match error {
            good_lp::ResolutionError::Infeasible => ResolutionError::Infeasible,
            good_lp::ResolutionError::Unbounded => ResolutionError::Unbounded,
            good_lp::ResolutionError::Other(message) => ResolutionError::Other(message),
            good_lp::ResolutionError::Str(message) => ResolutionError::Str(message),
        }
    }

    pub(super) fn solve(
        solver: LpSolver,
        defs: &[VariableDefinition],
        objective: &[(usize, f64)],
        rows: &[ParsedRow],
    ) -> Result<Vec<f64>, ResolutionError> {
        match solver {
            LpSolver::Clarabel => {
                #[cfg(feature = "clarabel")]
                return solve_clarabel(defs, objective, rows, None);
                #[cfg(not(feature = "clarabel"))]
                return Err(ResolutionError::Str(solver.unavailable_reason()));
            }
            LpSolver::Highs => {
                #[cfg(feature = "highs")]
                return Ok(checked_highs(defs, objective, rows, None, false, false)?.0);
                #[cfg(not(feature = "highs"))]
                return Err(ResolutionError::Str(solver.unavailable_reason()));
            }
            LpSolver::Microlp => {
                #[cfg(feature = "microlp")]
                return solve_microlp(defs, objective, rows);
                #[cfg(not(feature = "microlp"))]
                return Err(ResolutionError::Str(solver.unavailable_reason()));
            }
            LpSolver::Soplex => Err(ResolutionError::Str(solver.unavailable_reason())),
        }
    }
}

/// 把求解结果装入应用变量表。
fn assemble(values: Vec<f64>, dual_scales: Vec<f64>, cost: f64, report: SolveReport) -> LpSolution {
    LpSolution {
        values,
        dual_scales,
        cost,
        global_scale: 1.0,
        report,
    }
}

pub fn solve_lp(
    minimise: Expression,
    constraints: Vec<Constraint>,
    variables: ProblemVariables,
) -> Result<LpSolution, ResolutionError> {
    solve_lp_with_solver(minimise, constraints, variables, LpSolver::default())
}

/// 用显式后端求解，供测试、回放和诊断工具使用。
pub fn solve_lp_with_solver(
    minimise: Expression,
    constraints: Vec<Constraint>,
    variables: ProblemVariables,
    solver: LpSolver,
) -> Result<LpSolution, ResolutionError> {
    solve_for_edit(minimise, constraints, variables, solver, None)
}

pub(crate) fn solve_for_edit(
    minimise: Expression,
    constraints: Vec<Constraint>,
    variables: ProblemVariables,
    solver: LpSolver,
    _session: Option<&EditSession>,
) -> Result<LpSolution, ResolutionError> {
    PreparedLp::parse(minimise, constraints, variables, solver)?.solve(_session)
}

#[derive(Debug, Clone)]
pub(crate) struct PreparedLp {
    pub(crate) defs: Vec<VariableDefinition>,
    pub(crate) objective: Vec<(usize, f64)>,
    pub(crate) constant: f64,
    pub(crate) rows: Vec<ParsedRow>,
    pub(crate) solver: LpSolver,
}

pub(crate) struct ActivityPoint {
    pub cost: f64,
    pub values: Vec<f64>,
    /// In the order and sign of the submitted ParsedRows.
    pub prices: Option<Vec<f64>>,
}

/// Only for compiled finite activity sets, whose row units we control.
/// Keep existing Factorio numerical settings and warm starts independent.
#[cfg(feature = "highs")]
pub(crate) fn set_activity_tolerances(model: &mut highs::Model) -> Result<(), ResolutionError> {
    model
        .try_set_option("small_matrix_value", 1e-12_f64)
        .map_err(|e| ResolutionError::Str(format!("HiGHS small_matrix_value: {e:?}")))?;
    for option in ["dual_feasibility_tolerance", "primal_feasibility_tolerance"] {
        model
            .try_set_option(option, 1e-10_f64)
            .map_err(|e| ResolutionError::Str(format!("HiGHS {option}: {e:?}")))?;
    }
    Ok(())
}

impl PreparedLp {
    /// The activity compiler already has contiguous row and column numbers.
    /// Avoid rebuilding a hash map per variable or retaining a second LP.
    pub(crate) fn solve_activities(self) -> Result<ActivityPoint, ResolutionError> {
        crate::control::check_cancelled().map_err(ResolutionError::Str)?;
        if !self.solver.is_available() {
            return Err(ResolutionError::Str(self.solver.unavailable_reason()));
        }
        #[cfg(feature = "clarabel")]
        if self.solver == LpSolver::Clarabel {
            let mut prices = Vec::with_capacity(self.rows.len());
            let values = good_lp_backend::solve_clarabel(
                &self.defs,
                &self.objective,
                &self.rows,
                Some(&mut prices),
            )?;
            crate::control::check_cancelled().map_err(ResolutionError::Str)?;
            let cost = self
                .objective
                .iter()
                .map(|&(i, c)| c * values[i])
                .sum::<f64>()
                + self.constant;
            return Ok(ActivityPoint {
                cost,
                values,
                prices: Some(prices),
            });
        }
        #[cfg(feature = "highs")]
        if self.solver == LpSolver::Highs {
            let (sol, prices) = self.solve_highs(false, true)?;
            return Ok(ActivityPoint {
                cost: sol.cost,
                values: sol.values,
                prices: Some(prices),
            });
        }
        let solution = self.solve(None)?;
        Ok(ActivityPoint {
            cost: solution.cost,
            values: solution.values,
            prices: None,
        })
    }
    /// Keep the primal and dual of the same optimal basis, with the original
    /// row numbering (good_lp omits trivially satisfied empty rows).
    #[cfg(feature = "highs")]
    pub(crate) fn solve_highs_with_duals(
        &self,
        manual_scaling: bool,
    ) -> Result<(LpSolution, Vec<f64>), ResolutionError> {
        self.solve_highs(manual_scaling, false)
    }
    #[cfg(feature = "highs")]
    fn solve_highs(
        &self,
        manual_scaling: bool,
        activity: bool,
    ) -> Result<(LpSolution, Vec<f64>), ResolutionError> {
        if self.defs.is_empty() {
            return Ok((self.clone().solve(None)?, vec![0.; self.rows.len()]));
        }
        let units = manual_scaling
            .then(|| bound_scale::manual_column_units(&self.defs, &self.rows, &self.objective));
        let (mut values, point) = good_lp_backend::checked_highs(
            &self.defs,
            &self.objective,
            &self.rows,
            units.as_deref(),
            manual_scaling,
            activity,
        )?;
        let mut prices = point.dual_rows().iter();
        let rows = self
            .rows
            .iter()
            .map(|r| {
                if r.terms.is_empty() {
                    Ok(0.)
                } else {
                    prices
                        .next()
                        .copied()
                        .ok_or(ResolutionError::Other("missing row dual"))
                }
            })
            .collect::<Result<Vec<_>, _>>()?;
        if let Some(units) = units {
            for (x, unit) in values.iter_mut().zip(units) {
                *x *= unit;
            }
        }
        let cost = self
            .objective
            .iter()
            .map(|&(i, c)| c * values[i])
            .sum::<f64>()
            + self.constant;
        let report = SolveReport {
            variables_before: values.len(),
            variables_after: values.iter().filter(|v| **v != 0.).count(),
            solver: self.solver,
        };
        Ok((assemble(values, vec![1.; rows.len()], cost, report), rows))
    }

    pub(crate) fn parse(
        minimise: Expression,
        constraints: Vec<Constraint>,
        variables: ProblemVariables,
        solver: LpSolver,
    ) -> Result<Self, ResolutionError> {
        crate::control::check_cancelled().map_err(ResolutionError::Str)?;
        if !solver.is_available() {
            return Err(ResolutionError::Str(solver.unavailable_reason()));
        }
        let defs = variables.into_definitions();
        for (i, def) in defs.iter().enumerate() {
            let (lo, hi) = (def.get_min(), def.get_max());
            if lo.is_nan() || hi.is_nan() || lo == f64::INFINITY || hi == f64::NEG_INFINITY {
                return Err(ResolutionError::Str(format!(
                    "invalid LP bounds on variable {i}: [{lo}, {hi}]"
                )));
            }
            if lo > hi {
                return Err(ResolutionError::Infeasible);
            }
        }
        for expression in
            std::iter::once(&minimise).chain(constraints.iter().map(|c| c.expression()))
        {
            if !expression.constant().is_finite()
                || expression
                    .linear_coefficients()
                    .any(|(v, a)| v.0 >= defs.len() || !a.is_finite())
            {
                return Err(ResolutionError::Other(
                    "invalid LP expression: nonfinite value or undeclared variable",
                ));
            }
        }
        // 后端无关的变量编号按声明顺序分配。
        let objective: Vec<(usize, f64)> = minimise
            .linear_coefficients()
            .map(|(var, coeff)| (var.0, coeff))
            .collect();
        let rows: Vec<ParsedRow> = constraints
            .into_iter()
            .map(|constraint| ParsedRow {
                is_equality: constraint.is_equality(),
                rhs: -constraint.expression().constant(),
                terms: constraint
                    .expression()
                    .linear_coefficients()
                    .map(|(var, coeff)| (var.0, coeff))
                    .collect(),
            })
            .collect();

        Ok(Self {
            defs,
            objective,
            rows,
            solver,
            constant: minimise.constant(),
        })
    }
    pub(crate) fn with_targets(&self, targets: &[f64]) -> Option<Self> {
        let start = self.rows.len().checked_sub(targets.len())?;
        let mut next = self.clone();
        for (row, &rhs) in next.rows[start..].iter_mut().zip(targets) {
            if !row.is_equality || !rhs.is_finite() {
                return None;
            }
            row.rhs = rhs;
        }
        Some(next)
    }
    pub(crate) fn solve(
        self,
        _session: Option<&EditSession>,
    ) -> Result<LpSolution, ResolutionError> {
        crate::control::check_cancelled().map_err(ResolutionError::Str)?;
        let Self {
            defs,
            objective,
            rows,
            solver,
            constant,
        } = self;
        if defs.is_empty() {
            for row in &rows {
                if (row.is_equality && row.rhs != 0.) || (!row.is_equality && row.rhs < 0.0) {
                    return Err(ResolutionError::Infeasible);
                }
            }
            return Ok(assemble(
                Vec::new(),
                vec![1.0; rows.len()],
                constant,
                SolveReport {
                    solver,
                    ..SolveReport::default()
                },
            ));
        }

        #[cfg(any(
            feature = "clarabel",
            feature = "highs",
            feature = "microlp",
            feature = "soplex"
        ))]
        {
            let row_count = rows.len();
            let (values, linear_cost) = match (solver, _session) {
                #[cfg(feature = "highs")]
                (LpSolver::Highs, Some(session)) if rows.iter().all(|r| !r.terms.is_empty()) => {
                    session.solve(edits::Matrix {
                        defs,
                        objective,
                        rows,
                    })?
                }
                _ => {
                    let values = match solver {
                        #[cfg(feature = "soplex")]
                        LpSolver::Soplex => crate::soplex_backend::solve(&defs, &objective, &rows)?,
                        #[cfg(any(feature = "clarabel", feature = "highs", feature = "microlp"))]
                        _ => good_lp_backend::solve(solver, &defs, &objective, &rows)?,
                        #[cfg(not(any(
                            feature = "clarabel",
                            feature = "highs",
                            feature = "microlp"
                        )))]
                        _ => return Err(ResolutionError::Str(solver.unavailable_reason())),
                    };
                    let cost = objective.iter().map(|&(i, c)| c * values[i]).sum::<f64>();
                    (values, cost)
                }
            };
            crate::control::check_cancelled().map_err(ResolutionError::Str)?;
            let report = SolveReport {
                variables_before: values.len(),
                variables_after: values.iter().filter(|value| **value != 0.0).count(),
                solver,
            };
            Ok(assemble(
                values,
                vec![1.0; row_count],
                linear_cost + constant,
                report,
            ))
        }
        #[cfg(not(any(
            feature = "clarabel",
            feature = "highs",
            feature = "microlp",
            feature = "soplex"
        )))]
        {
            let _ = objective;
            Err(ResolutionError::Str(solver.unavailable_reason()))
        }
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    use crate::lp_model::*;

    #[test]
    fn backend_names_round_trip_and_availability_matches_features() {
        for solver in LpSolver::ALL {
            assert_eq!(solver.to_string(), solver.as_str());
            assert_eq!(
                solver.is_available(),
                match solver {
                    LpSolver::Clarabel => cfg!(feature = "clarabel"),
                    LpSolver::Highs => cfg!(feature = "highs"),
                    LpSolver::Microlp => cfg!(feature = "microlp"),
                    LpSolver::Soplex => cfg!(feature = "soplex"),
                }
            );
        }
    }

    #[cfg(feature = "highs")]
    #[test]
    fn large_product_target_retains_a_small_upstream_balance() {
        // Plastic consumes gas. The power plant needs acid made with
        // sulfur, so all five production rates are coupled. On HiGHS
        // 1.15 the presolved optimum missed the acid row by 7.1e-7.
        let mut vars = ProblemVariables::new();
        let [gas, plastic, sulfur, acid, power] =
            std::array::from_fn(|_| vars.add(variable().min(0.)));
        let rows = vec![
            (0.31 * gas + 0.02 * plastic + 0.02 * sulfur + 0.02 * acid - power).leq(0.),
            (-72. * gas + 20. * plastic + 30. * sulfur).leq(0.),
            (-2. * sulfur + 5. * acid).leq(0.),
            (-50. * acid + 0.375 * power).leq(0.),
            (2. * plastic).eq(1e9),
        ];
        let solution = solve_lp_with_solver(
            gas + plastic + sulfur + acid + power,
            rows,
            vars,
            LpSolver::Highs,
        )
        .unwrap();

        // Every unit costs one, so every balance is tight at the minimum.
        // Eliminate acid = 3e/400, sulfur = 3e/160, gas = 5p/18 + e/128.
        let p = 5e8;
        let e = (0.31 * 5. / 18. + 0.02) * p / (1. - 0.31 / 128. - 0.02 * (3. / 160. + 3. / 400.));
        let expected = p + 5. * p / 18. + e * (1. + 1. / 128. + 3. / 160. + 3. / 400.);
        assert!((solution.cost - expected).abs() < 1e-12 * expected);
        assert!((50. * solution.value(acid) - 0.375 * solution.value(power)).abs() < 1e-7);
    }

    #[test]
    fn objective_constant_and_invalid_expression_are_preserved() {
        let mut vars = ProblemVariables::new();
        let x = vars.add(variable().min(0));
        let solution = solve_lp(2.0 * x + 7.0, vec![x.into_expression().eq(3.0)], vars).unwrap();
        assert_eq!(solution.cost, 13.0);
        assert!(matches!(
            solve_lp(Expression::from(f64::NAN), vec![], ProblemVariables::new()),
            Err(ResolutionError::Other(_))
        ));
        assert!(matches!(
            solve_lp(x.into_expression(), vec![], ProblemVariables::new()),
            Err(ResolutionError::Other(_))
        ));
    }

    #[test]
    fn malformed_variable_bounds_never_turn_into_unbounded_domains() {
        for solver in LpSolver::ALL.into_iter().filter(|s| s.is_available()) {
            let check = |lo: f64, hi: f64| {
                let mut vars = ProblemVariables::new();
                let x = vars.add(variable().min(lo).max(hi));
                solve_lp_with_solver(x.into_expression(), vec![], vars, solver)
            };
            for (lo, hi) in [
                (f64::NAN, 1.),
                (0., f64::NAN),
                (f64::INFINITY, f64::INFINITY),
                (f64::NEG_INFINITY, f64::NEG_INFINITY),
            ] {
                assert!(
                    matches!(check(lo,hi),Err(ResolutionError::Str(e)) if e.contains("bounds"))
                );
            }
            assert!(matches!(check(2., 1.), Err(ResolutionError::Infeasible)));
        }
    }

    #[test]
    fn degenerate_optimal_face_collapses_to_one_column() {
        let mut vars = ProblemVariables::new();
        let xs: Vec<Variable> = (0..50).map(|_| vars.add(variable().min(0.0))).collect();
        let mut sum = Expression::from(0.0);
        for &x in &xs {
            sum += x;
        }
        let solution = solve_lp(sum.clone(), vec![sum.eq(1.0)], vars).expect("应可解");
        let support: Vec<f64> = xs
            .iter()
            .map(|&x| solution.value(x))
            .filter(|value| value.abs() > 0.0)
            .collect();
        assert_eq!(support.len(), 1, "退化最优面应只留一个顶点列：{support:?}");
        assert!(
            (support[0] - 1.0).abs() < 1e-6,
            "该列取值应为 1：{support:?}"
        );
        assert_eq!(solution.report.variables_after, 1);
    }

    #[test]
    fn every_compiled_backend_solves_a_simple_model() {
        for solver in LpSolver::ALL {
            if !solver.is_available() {
                continue;
            }
            let mut vars = ProblemVariables::new();
            let x = vars.add(variable().min(0));
            let solution = solve_lp_with_solver(
                x.into_expression(),
                vec![x.into_expression().geq(1.0)],
                vars,
                solver,
            )
            .unwrap_or_else(|error| panic!("{solver}: {error}"));
            assert!((solution.value(x) - 1.0).abs() < 1e-7, "{solver}");
            assert_eq!(solution.report.solver, solver);
        }
    }

    #[cfg(feature = "highs")]
    #[test]
    fn infeasible_and_unbounded_are_not_rewritten_as_other_errors() {
        let mut vars = ProblemVariables::new();
        let x = vars.add(variable().min(0));
        let infeasible = solve_lp_with_solver(
            x.into_expression(),
            vec![x.into_expression().eq(1.0), x.into_expression().eq(2.0)],
            vars,
            LpSolver::Highs,
        );
        assert!(matches!(infeasible, Err(ResolutionError::Infeasible)));

        let mut vars = ProblemVariables::new();
        let x = vars.add(variable().min(0));
        let unbounded = solve_lp_with_solver(-1.0 * x, vec![], vars, LpSolver::Highs);
        assert!(matches!(unbounded, Err(ResolutionError::Unbounded)));
    }

    #[test]
    fn zero_variable_lp_rejects_infeasible_empty_rows() {
        for solver in LpSolver::ALL {
            if !solver.is_available() {
                continue;
            }
            let eq_infeasible = solve_lp_with_solver(
                Expression::from(0.0),
                vec![Expression::from(0.0).eq(1.0)],
                ProblemVariables::new(),
                solver,
            );
            assert!(
                matches!(eq_infeasible, Err(ResolutionError::Infeasible)),
                "{solver} should reject 0 == 1"
            );

            let tiny = solve_lp_with_solver(
                Expression::from(0.),
                vec![Expression::from(0.).eq(1e-15)],
                ProblemVariables::new(),
                solver,
            );
            assert!(matches!(tiny, Err(ResolutionError::Infeasible)));

            let leq_infeasible = solve_lp_with_solver(
                Expression::from(0.0),
                vec![Expression::from(0.0).leq(-1.0)],
                ProblemVariables::new(),
                solver,
            );
            assert!(
                matches!(leq_infeasible, Err(ResolutionError::Infeasible)),
                "{solver} should reject 0 <= -1"
            );

            let trivial_feasible = solve_lp_with_solver(
                Expression::from(3.5),
                vec![
                    Expression::from(0.0).eq(0.0),
                    Expression::from(0.0).leq(1.0),
                ],
                ProblemVariables::new(),
                solver,
            )
            .unwrap_or_else(|e| panic!("{solver}: {e}"));
            assert!((trivial_feasible.cost - 3.5).abs() < 1e-12);
        }
    }
}
