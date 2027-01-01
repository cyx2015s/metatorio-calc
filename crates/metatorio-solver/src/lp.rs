//! Backend adapters for the canonical sparse matrix.
//!
//! 保留所选后端的不可行、无界和中断状态。HiGHS 装载时检查可表示性，
//! 交付最优点前再按调用者的单位复核约束。
#[cfg(any(feature = "clarabel", feature = "highs", feature = "microlp"))]
use crate::lp_model::VariableDefinition;
use crate::lp_model::{Constraint, Expression, ProblemVariables, ResolutionError, Variable};
use crate::lp_solver::LpSolver;
use crate::matrix::{Matrix, Space};

#[cfg(feature = "highs")]
mod bound_scale;
#[cfg(feature = "clarabel")]
mod closed;
#[cfg(feature = "highs")]
pub(crate) mod native;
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

/// Counts refer to the submitted matrix in the caller's coordinates,
/// including boundary and auxiliary columns. No tolerance is applied.
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct ColumnCounts {
    pub total: usize,
    pub nonzero: usize,
}

#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct SolveReport {
    pub columns: ColumnCounts,
    /// 本次实际选用的后端。
    pub solver: LpSolver,
}

/// 求解结果（原问题空间）。
#[derive(Debug)]
pub struct LpSolution {
    pub(crate) space: Space,
    pub(crate) values: Vec<f64>,
    pub cost: f64,
    pub report: SolveReport,
}

impl LpSolution {
    /// Returns None for a different model, even if it has the same dimensions.
    pub fn get(&self, var: Variable) -> Option<f64> {
        if self.space != var.space() {
            return None;
        }
        self.values.get(var.index()).copied()
    }

    /// Index a known column. For an external handle use [Self::get].
    #[track_caller]
    pub fn value(&self, var: Variable) -> f64 {
        self.get(var)
            .expect("LP column does not belong to this solution")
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

impl ParsedRow {
    pub(crate) fn bound(&self) -> crate::matrix::Row {
        if self.is_equality {
            crate::matrix::Row::Equal(self.rhs)
        } else {
            crate::matrix::Row::AtMost(self.rhs)
        }
    }
}

#[cfg(any(feature = "clarabel", feature = "highs", feature = "microlp"))]
mod backend {
    use super::*;
    #[cfg(feature = "microlp")]
    use good_lp::Solution;
    #[cfg(any(feature = "microlp", feature = "clarabel"))]
    use good_lp::SolverModel;
    #[cfg(feature = "clarabel")]
    use good_lp::solvers::clarabel::clarabel;
    #[cfg(feature = "microlp")]
    use good_lp::solvers::microlp::microlp;

    #[cfg(any(feature = "microlp", feature = "clarabel"))]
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

    #[cfg(any(feature = "microlp", feature = "clarabel"))]
    pub(super) fn build_problem(
        defs: &[VariableDefinition],
        objective: &[(usize, f64)],
        rows: &[ParsedRow],
    ) -> BuiltProblem {
        build_with_negative_parts(defs, objective, rows, &mut [])
    }

    #[cfg(any(feature = "microlp", feature = "clarabel"))]
    fn build_with_negative_parts(
        defs: &[VariableDefinition],
        objective: &[(usize, f64)],
        rows: &[ParsedRow],
        negative: &mut [Option<good_lp::Variable>],
    ) -> BuiltProblem {
        let mut variables = good_lp::ProblemVariables::new();
        let vars_in_order: Vec<_> = defs
            .iter()
            .enumerate()
            .map(|(i, d)| {
                if !negative.is_empty() && *d == VariableDefinition::FREE {
                    let positive = variables.add(good_lp::variable().min(0.));
                    negative[i] = Some(variables.add(good_lp::variable().min(0.)));
                    positive
                } else {
                    variables.add(good_lp::variable().min(d.get_min()).max(d.get_max()))
                }
            })
            .collect();
        let fold = |terms: &[(usize, f64)]| -> good_lp::Expression {
            let mut expr = good_lp::Expression::default();
            for &(i, coeff) in terms {
                expr.add_mul(coeff, vars_in_order[i]);
                if let Some(&Some(part)) = negative.get(i) {
                    expr.add_mul(-coeff, part);
                }
            }
            expr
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
            let rhs = row.rhs;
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
        let mut model = native::model(defs, objective, rows, units, block_factors)?;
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

    /// Adapt unrepresentable columns at import. A rejection without a
    /// primal point needs confirmation on the original, unreduced matrix.
    /// A regular infeasible solve, unboundedness or cancellation is final.
    #[cfg(feature = "highs")]
    pub(super) fn checked_highs(
        defs: &[VariableDefinition],
        objective: &[(usize, f64)],
        rows: &[ParsedRow],
        manual_scaling: bool,
        activity: bool,
    ) -> Result<(Vec<f64>, highs::Solution), ResolutionError> {
        let mut units =
            manual_scaling.then(|| bound_scale::manual_column_units(defs, rows, objective));
        let mut adapted = false;
        let mut scale = BoundScale::for_lp(defs, rows);
        let mut invalid = None;
        let mut skip_presolve = manual_scaling;
        let mut confirming_rejection = false;
        let mut simplex_scaling = !manual_scaling;
        let mut blocks: Option<Vec<f64>> = None;
        loop {
            crate::control::check_cancelled().map_err(ResolutionError::Str)?;
            let mut model = match highs_model_in_units(
                defs,
                objective,
                rows,
                units.as_deref(),
                scale,
                blocks.as_deref(),
            ) {
                Err(reason @ ResolutionError::UnsupportedModel(_)) if !adapted && !activity => {
                    let Some(u) = native::larger_units(defs.len(), objective, rows)? else {
                        return Err(reason);
                    };
                    scale = BoundScale::for_bounds(
                        rows.iter().map(|r| r.rhs).chain(
                            defs.iter()
                                .zip(&u)
                                .flat_map(|(b, &k)| [b.lower / k, b.upper / k]),
                        ),
                    );
                    units = Some(u);
                    blocks = None;
                    adapted = true;
                    continue;
                }
                other => other?,
            };
            if activity || adapted {
                set_activity_tolerances(&mut model)?;
            }
            if !simplex_scaling {
                model.set_option("simplex_scale_strategy", 0_i32);
            }
            if skip_presolve {
                model.set_option("presolve", "off");
            }
            let solved = crate::control::run_highs(model)?;
            if !skip_presolve && rejected_without_point(&solved) {
                // Presolve can eliminate a tiny positive link in an equality
                // chain. Retain every term and price, and give the unreduced
                // solve the same headroom as a failed primal certificate.
                skip_presolve = true;
                confirming_rejection = true;
                scale.refine();
                blocks = scale.independent_units(defs, rows)?;
                continue;
            }
            if confirming_rejection
                && simplex_scaling
                && solved.status() == highs::HighsModelStatus::Unknown
            {
                // In a fixed-cost frontier a dual-feasible basis can still
                // violate the original primal bounds after simplex scaling.
                // Keep the bound units and ask once without equilibration.
                // Unknown itself never proves infeasibility.
                simplex_scaling = false;
                continue;
            }
            // An initial optimum with an invalid witness followed by a
            // contradictory status is a numerical failure. Do not certify
            // infeasibility from the retry.
            let point = match highs_optimum(solved) {
                Err(ResolutionError::Unbounded) if confirming_rejection => {
                    return Err(ResolutionError::Other(
                        "HiGHS reported infeasibility in presolve and an unbounded original LP",
                    ));
                }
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
                && let Err(error) =
                    witness::certify(defs, rows, &mut values, units.as_deref(), objective)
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
            if let Some(units) = units {
                for (v, u) in values.iter_mut().zip(units) {
                    *v *= u;
                }
            }
            return Ok((values, point));
        }
    }

    #[cfg(feature = "highs")]
    pub(super) fn rejected_without_point(solved: &highs::SolvedModel) -> bool {
        solved.status() == highs::HighsModelStatus::Infeasible
            && solved.primal_solution_status() == highs::HighsSolutionStatus::None
    }

    #[cfg(feature = "highs")]
    pub(super) fn highs_optimum(
        solved: highs::SolvedModel,
    ) -> Result<highs::SolvedModel, ResolutionError> {
        use highs::{HighsModelStatus, HighsSolutionStatus};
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
        // microlp 0.6 can keep pivoting on a free column at zero reduced
        // cost, including a price for an equality with zero RHS. Submit
        // x = p - n with both parts nonnegative, preserving both rays.
        let mut negative = Vec::new();
        let full = if defs.contains(&VariableDefinition::FREE) {
            negative.resize(defs.len(), None);
            build_with_negative_parts(defs, objective, rows, &mut negative)
        } else {
            build_problem(defs, objective, rows)
        };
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
        for (i, part) in negative.into_iter().enumerate() {
            if let Some(part) = part {
                values[i] -= solution.value(part);
            }
        }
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
        let full = build_problem(defs, objective, rows);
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

    #[cfg(any(feature = "microlp", feature = "clarabel"))]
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
                return Ok(checked_highs(defs, objective, rows, false, false)?.0);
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

fn assemble(
    space: Space,
    values: Vec<f64>,
    cost: f64,
    report: SolveReport,
) -> Result<LpSolution, ResolutionError> {
    if !cost.is_finite() || values.iter().any(|v| !v.is_finite()) {
        return Err(ResolutionError::Other("non-finite LP solution"));
    }
    Ok(LpSolution {
        space,
        values,
        cost,
        report,
    })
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

#[derive(Debug)]
pub(crate) struct PreparedLp {
    pub(crate) matrix: Matrix,
    pub(crate) solver: LpSolver,
}

impl std::ops::Deref for PreparedLp {
    type Target = Matrix;
    fn deref(&self) -> &Matrix {
        &self.matrix
    }
}

impl std::ops::DerefMut for PreparedLp {
    fn deref_mut(&mut self) -> &mut Matrix {
        &mut self.matrix
    }
}

impl Clone for PreparedLp {
    fn clone(&self) -> Self {
        Self {
            matrix: self.matrix.copy_for_trial(),
            solver: self.solver,
        }
    }
}

/// Point of a non-negative continuous program. Prices are in the declared
/// row order when the selected backend supplies a dual solution.
pub struct PrimalDual {
    pub cost: f64,
    pub values: Vec<f64>,
    /// In the order and sign of the declared matrix rows.
    pub prices: Option<Vec<f64>>,
}

/// Applied after model creation. This cannot rescue coefficients lost at
/// import. Use only for conditioned matrices, not ordinary warm starts.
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
    pub(crate) fn solve_nonnegative(self) -> Result<PrimalDual, ResolutionError> {
        crate::control::check_cancelled().map_err(ResolutionError::Str)?;
        if !self.solver.is_available() {
            return Err(ResolutionError::Str(self.solver.unavailable_reason()));
        }
        #[cfg(feature = "clarabel")]
        if self.solver == LpSolver::Clarabel {
            let mut prices = Vec::with_capacity(self.rows.len());
            let values = backend::solve_clarabel(
                &self.defs,
                &self.objective,
                &self.rows,
                Some(&mut prices),
            )?;
            crate::control::check_cancelled().map_err(ResolutionError::Str)?;
            let cost = self.objective_value(&values)?;
            return Ok(PrimalDual {
                cost,
                values,
                prices: Some(self.declared_prices(&prices)),
            });
        }
        #[cfg(feature = "highs")]
        if self.solver == LpSolver::Highs {
            let (sol, prices) = self.solve_highs(false, true)?;
            return Ok(PrimalDual {
                cost: sol.cost,
                values: sol.values,
                prices: Some(self.declared_prices(&prices)),
            });
        }
        let solution = self.solve_cold()?;
        Ok(PrimalDual {
            cost: solution.cost,
            values: solution.values,
            prices: None,
        })
    }
    /// Keep the primal and dual of the same optimal basis, with the original
    /// row numbering (native loading omits satisfied empty rows).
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
            return Ok((self.solve_cold()?, vec![0.; self.rows.len()]));
        }
        let (values, point) = backend::checked_highs(
            &self.defs,
            &self.objective,
            &self.rows,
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
        Ok((self.finish(values)?, rows))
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
        variables.minimise(minimise, constraints)?.prepare(solver)
    }
    #[cfg(feature = "highs")]
    pub(crate) fn editable(&self) -> bool {
        // Native row indices are only stable if no row will be omitted.
        self.solver == LpSolver::Highs
            && !self.defs.is_empty()
            && self.rows.iter().all(|r| !r.terms.is_empty())
    }

    pub(crate) fn solve(
        mut self,
        session: Option<&EditSession>,
    ) -> Result<LpSolution, ResolutionError> {
        let changes = crate::matrix::parallel::Reduction::apply(&mut self.rows)?;
        let point = Self::solve_trial(std::borrow::Cow::Owned(self), session)?;
        changes.verify(&point)?;
        Ok(point)
    }

    pub(crate) fn solve_trial(
        lp: std::borrow::Cow<'_, Self>,
        _session: Option<&EditSession>,
    ) -> Result<LpSolution, ResolutionError> {
        #[cfg(feature = "highs")]
        if let Some(session) = _session
            && lp.editable()
        {
            return session.solve(lp.into_owned());
        }
        lp.solve_cold()
    }

    fn finish(&self, values: Vec<f64>) -> Result<LpSolution, ResolutionError> {
        crate::control::check_cancelled().map_err(ResolutionError::Str)?;
        let cost = self.objective_value(&values)?;
        let report = SolveReport {
            columns: ColumnCounts {
                total: values.len(),
                nonzero: values.iter().filter(|value| **value != 0.).count(),
            },
            solver: self.solver,
        };
        assemble(self.space, values, cost, report)
    }

    /// A read-only solve need not create a second copy of the matrix.
    pub(crate) fn solve_cold(&self) -> Result<LpSolution, ResolutionError> {
        crate::control::check_cancelled().map_err(ResolutionError::Str)?;
        if self.defs.is_empty() {
            for row in &self.rows {
                if (row.is_equality && row.rhs != 0.) || (!row.is_equality && row.rhs < 0.) {
                    return Err(ResolutionError::Infeasible);
                }
            }
            return self.finish(Vec::new());
        }
        #[cfg(any(
            feature = "highs",
            feature = "microlp",
            feature = "clarabel",
            feature = "soplex"
        ))]
        {
            let values = match self.solver {
                #[cfg(feature = "soplex")]
                LpSolver::Soplex => {
                    crate::soplex_backend::solve(&self.defs, &self.objective, &self.rows)?
                }
                #[cfg(any(feature = "clarabel", feature = "highs", feature = "microlp"))]
                _ => backend::solve(self.solver, &self.defs, &self.objective, &self.rows)?,
                #[cfg(not(any(feature = "clarabel", feature = "highs", feature = "microlp")))]
                _ => return Err(ResolutionError::Str(self.solver.unavailable_reason())),
            };
            self.finish(values)
        }
        #[cfg(not(any(
            feature = "highs",
            feature = "microlp",
            feature = "clarabel",
            feature = "soplex"
        )))]
        Err(ResolutionError::Str(self.solver.unavailable_reason()))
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
    fn small_feeds_survive_reordering_and_reopening_a_fixed_bill() {
        // Reduced from a 162-column plan. On HiGHS 1.15 presolve can
        // declare this feasible chain infeasible before a single pivot.
        let batch = 2f64.powi(33);
        for order in [[0, 1, 2, 3, 4], [4, 1, 3, 0, 2]] {
            let session = EditSession::default();
            for (demand, edit) in [(2., None), (2., Some(&session)), (4., Some(&session))] {
                let mut vars = ProblemVariables::new();
                let columns: [_; 5] = std::array::from_fn(|_| vars.add(variable().min(0.)));
                let [first, output, mix, run, second] = order.map(|i| columns[i]);
                let rows = vec![
                    (mix - first - run).eq(0.),
                    (batch * run - output).eq(0.),
                    (first - run).eq(0.),
                    (mix - run - second).eq(0.),
                    output.into_expression().eq(demand),
                ];
                let solved = solve_for_edit(
                    first + output + mix + run + second,
                    rows,
                    vars,
                    LpSolver::Highs,
                    edit,
                )
                .unwrap();
                let lots = demand / batch;
                for feed in [first, second, run] {
                    assert!((solved.value(feed) - lots).abs() <= lots * 1e-8);
                }
                assert!((solved.value(mix) - 2. * lots).abs() <= lots * 1e-8);
                assert!((solved.cost - demand - 5. * lots).abs() < 1e-13);
            }
        }
    }

    #[cfg(feature = "highs")]
    #[test]
    fn absolute_tolerance_cannot_make_an_unavailable_feed_feasible() {
        let mut vars = ProblemVariables::new();
        let [run, unused] = std::array::from_fn(|_| vars.add(variable().min(0.)));
        let answer = solve_lp_with_solver(
            run + unused,
            vec![(run + unused).eq(0.), (2f64.powi(35) * run).eq(2.)],
            vars,
            LpSolver::Highs,
        );
        assert!(
            matches!(answer, Err(ResolutionError::Infeasible)),
            "{answer:?}"
        );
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
        assert_eq!(solution.report.columns.nonzero, 1);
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
