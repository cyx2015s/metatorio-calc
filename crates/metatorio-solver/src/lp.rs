//! 连续 LP 的应用适配：项目级后端选择与直接错误透出。
//!
//! 这里不再做求解后的原问题复核、证书拒绝或回退重试。所选后端返回什么
//! 状态就向调用方暴露什么状态：不可行、无界、数值失败、超时都由后端原样
//! 报告。
use crate::lp_model::{
    Constraint, Expression, ProblemVariables, ResolutionError, Variable, VariableDefinition,
};
use crate::lp_solver::LpSolver;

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
    #[cfg(feature = "clarabel")]
    use good_lp::solvers::clarabel::clarabel;
    #[cfg(feature = "highs")]
    use good_lp::solvers::highs::highs;
    #[cfg(feature = "microlp")]
    use good_lp::solvers::microlp::microlp;
    use good_lp::{Solution, Solver, SolverModel};

    /// 由解析后的 LP 构建出的 good_lp 问题。
    pub(super) struct BuiltProblem {
        pub(super) variables: good_lp::ProblemVariables,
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
    ) -> BuiltProblem {
        let mut variables = good_lp::ProblemVariables::new();
        let vars_in_order: Vec<_> = defs
            .iter()
            .map(|d| {
                variables.add(
                    good_lp::variable()
                        .min(d.get_min())
                        .max(d.get_max())
                        .name(d.get_name()),
                )
            })
            .collect();
        let fold = |terms: &[(usize, f64)]| -> good_lp::Expression {
            terms
                .iter()
                .map(|(index, coeff)| vars_in_order[*index] * *coeff)
                .fold(good_lp::Expression::from(0.0), |acc, term| acc + term)
        };
        let objective_expr = fold(objective);
        let mut constraints = Vec::new();
        let mut trivially_infeasible = false;
        for row in rows {
            if row.terms.is_empty() {
                if (row.is_equality && row.rhs.abs() > 1e-12) || (!row.is_equality && row.rhs < 0.0)
                {
                    trivially_infeasible = true;
                }
                continue;
            }
            let expr = fold(&row.terms);
            let constraint = if row.is_equality {
                expr.eq(row.rhs)
            } else {
                expr.leq(row.rhs)
            };
            constraints.push(constraint);
        }
        BuiltProblem {
            vars_in_order,
            variables,
            objective: objective_expr,
            constraints,
            trivially_infeasible,
        }
    }

    pub(super) fn solve_with<S>(
        defs: &[VariableDefinition],
        objective: &[(usize, f64)],
        rows: &[ParsedRow],
        solver: S,
    ) -> Result<Vec<f64>, ResolutionError>
    where
        S: Solver,
        S::Model: SolverModel<Error = good_lp::ResolutionError>,
    {
        let full = build_problem(defs, objective, rows);
        if full.trivially_infeasible {
            return Err(ResolutionError::Infeasible);
        }
        let model = full.variables.minimise(full.objective).using(solver);
        let solution = model
            .with_all(full.constraints)
            .solve()
            .map_err(map_error)?;
        Ok(full
            .vars_in_order
            .iter()
            .map(|var| solution.value(*var))
            .collect())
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
                return solve_with(defs, objective, rows, clarabel);
                #[cfg(not(feature = "clarabel"))]
                return Err(ResolutionError::Str(solver.unavailable_reason()));
            }
            LpSolver::Highs => {
                #[cfg(feature = "highs")]
                return solve_with(defs, objective, rows, highs);
                #[cfg(not(feature = "highs"))]
                return Err(ResolutionError::Str(solver.unavailable_reason()));
            }
            LpSolver::Microlp => {
                #[cfg(feature = "microlp")]
                return solve_with(defs, objective, rows, microlp);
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

impl PreparedLp {
    /// Keep the primal and dual of the same optimal basis, with the original
    /// row numbering (good_lp omits trivially satisfied empty rows).
    #[cfg(feature = "highs")]
    pub(crate) fn solve_highs_with_duals(
        &self,
        manual_scaling: bool,
    ) -> Result<(LpSolution, Vec<f64>), ResolutionError> {
        use good_lp::{SolverModel, solvers::highs::highs};
        use highs::{HighsModelStatus, HighsSolutionStatus};
        if self.defs.is_empty() {
            return Ok((self.clone().solve(None)?, vec![0.; self.rows.len()]));
        }
        let full = good_lp_backend::build_problem(&self.defs, &self.objective, &self.rows);
        if full.trivially_infeasible {
            return Err(ResolutionError::Infeasible);
        }
        let mut model = full
            .variables
            .minimise(full.objective)
            .using(highs)
            .with_all(full.constraints)
            .try_into_inner()
            .map_err(good_lp_backend::map_error)?;
        model.make_quiet();
        if manual_scaling {
            // The caller has already scaled the large homogeneous rows.
            // Check feasibility in those units, avoiding a second scaling
            // on degenerate, very tight power budgets.
            model.set_option("simplex_scale_strategy", 0_i32);
        }
        let solved = model
            .try_solve()
            .map_err(|e| ResolutionError::Str(format!("HiGHS: {e:?}")))?;
        match solved.status() {
            HighsModelStatus::Optimal
                if solved.primal_solution_status() == HighsSolutionStatus::Feasible =>
            {}
            HighsModelStatus::Infeasible => return Err(ResolutionError::Infeasible),
            HighsModelStatus::Unbounded => return Err(ResolutionError::Unbounded),
            status => return Err(ResolutionError::Str(format!("HiGHS: {status:?}"))),
        }
        let point = solved.get_solution();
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
        let values = point.columns().to_vec();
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
                if (row.is_equality && row.rhs.abs() > 1e-12) || (!row.is_equality && row.rhs < 0.0)
                {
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
