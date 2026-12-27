//! 基于 HiGHS 原生增量加列的列生成主问题（RMP）封装。
//!
//! 直接操作 `highs::Model`，支持：
//! - 保留单纯形基热启动的 `add_col` / `add_row`；
//! - 从 `SolvedModel::get_solution().dual_rows()` 提取每个物品/目标的有效影子价格；
//! - 当初始种子集不可行时，自动构造 Phase I（人工松弛变量 + Farkas 对偶价格）辅助问题。

use highs::{ColProblem, HighsModelStatus, Model, Row, Sense};

use crate::concept::{AIndexMap, AIndexSet, Flow, ItemIdent};
use crate::control::run_highs;
use crate::lp_model::ResolutionError;
use crate::numerics::LimitValue;
use crate::solver::SolverData;

const FRESH_PRESOLVE_COLS: usize = 60_000;

fn check_cancelled() -> Result<(), ResolutionError> {
    crate::control::check_cancelled().map_err(ResolutionError::Str)
}

// HiGHS can finish a degenerate basis with Unknown well before the time
// limit. Neither outcome supplies prices. Reuse the bounded retries on the
// very same master. A conclusive status or cancellation must propagate.
fn retry_presolve(status: HighsModelStatus) -> bool {
    matches!(
        status,
        HighsModelStatus::ReachedTimeLimit | HighsModelStatus::Unknown
    )
}

/// An independent constraint on activities and external supplies. These rows
/// never alias resource balances, conversion flows or target expressions.
/// Coefficients are in the same units for the seed and all later columns.
pub struct SideRow<I: ItemIdent, F: ItemIdent> {
    pub min: Option<f64>,
    pub max: Option<f64>,
    pub activities: Flow<F>,
    pub supplies: Flow<I>,
}

fn representable(value: f64) -> bool {
    value == 0. || (value.abs() > 1e-9 && value.abs() < 1e15)
}

/// Sparse only over columns actually inserted. A tolerance on a resource
/// balance must not authorize publishing an independently violated limit.
struct MasterLimit {
    row: Row,
    index: usize,
    // Only HiGHS sees scaled coefficients. Check the original numbers.
    unit: f64,
    min: Option<f64>,
    max: Option<f64>,
    terms: Vec<(usize, f64)>,
}

impl MasterLimit {
    fn verify(&self, primal: &[f64]) -> Result<(), ResolutionError> {
        let mut value = LimitValue::default();
        for &(col, weight) in &self.terms {
            let x = primal[col];
            value.add(weight, x, x.max(0.));
        }
        for (bound, direction) in [(self.min, -1.), (self.max, 1.)] {
            if let Some(excess) = bound.and_then(|rhs| value.excess(rhs, direction)) {
                return Err(ResolutionError::Str(format!(
                    "cannot verify restricted master row {} (residual {excess})",
                    self.index
                )));
            }
        }
        Ok(())
    }
}

/// 主问题一次 Phase II 求解后的状态。
#[derive(Debug)]
pub enum MasterSolveState<I, F>
where
    I: ItemIdent,
    F: ItemIdent,
{
    Optimal {
        cost: f64,
        primal_flows: AIndexMap<F, f64>,
        effective_duals: AIndexMap<I, f64>,
        /// Signed prices in the declaration order of independent constraints.
        side_duals: Vec<f64>,
        num_cols: usize,
        num_rows: usize,
    },
    Infeasible,
    Unbounded,
}

/// Phase I 辅助问题求解结果（永远可行且下界为 0）。
#[derive(Debug)]
pub struct Phase1State<I>
where
    I: ItemIdent,
{
    /// 人工变量之和；`<= 1e-9` 表示当前列集已可行。
    pub artificial_sum: f64,
    /// 各物品/流对应的 Phase I（Farkas）有效影子价格。
    pub effective_duals: AIndexMap<I, f64>,
    pub side_duals: Vec<f64>,
}

/// HiGHS 增量列生成主问题（Restricted Master Problem）。
pub struct HighsColumnGenMaster<I, F>
where
    I: ItemIdent,
    F: ItemIdent,
{
    model: Option<Model>,
    scale: crate::lp::BoundScale,
    strict_sink: bool,
    has_nonzero_target: bool,
    has_positive_fixed: bool,
    compact_phase_one: bool,
    repair_ids: Vec<F>,
    unconstrained: AIndexSet<I>,
    exact_balance: AIndexSet<I>,
    /// 当 `!strict_sink` 时，若给定精确后向依赖锥 `useful_rows`，任何不在其中的物品
    /// 都不会在任何可行列中作为消耗项出现，其正系数盈余项可安全省略以消除退化死行。
    useful_rows: Option<AIndexSet<I>>,
    targets_by_item: AIndexMap<I, Vec<(usize, f64)>>,
    /// 定价过程中只追加行列，使热启动、预求解和 Phase I 共用相同的行号。
    problem: ColProblem,
    /// 物品 -> (HiGHS Row 句柄, 行在 dual_rows 中的下标)
    item_to_row: AIndexMap<I, (Row, usize)>,
    /// 每个目标表达式 -> (HiGHS Row 句柄, 行在 dual_rows 中的下标)
    target_rows: Vec<(Row, usize)>,
    side_rows: Vec<MasterLimit>,
    /// 来源、汇列在前，机制流列按加入顺序紧随其后。
    flow_ids: Vec<F>,
    prefer_fresh_presolve: bool,
    primal_reoptimization: bool,
    activity_tolerances: bool,
}

impl<I, F> HighsColumnGenMaster<I, F>
where
    I: ItemIdent,
    F: ItemIdent,
{
    /// 从初始种子 `SolverData` 构建 HiGHS 受限主问题。
    ///
    /// 为确保 Phase I 与延迟列生成不丢失行，本构造函数**不做** `no_providers` 行删除，
    /// 所有非目标受约束物品均保留平衡行（`strict_sink` 决定 `== 0` 还是 `>= 0`）。
    pub fn from_seed(data: &SolverData<I, F>) -> Result<Self, ResolutionError> {
        Self::from_seed_with_useful_rows(data, None)
    }

    /// 从初始种子 `SolverData` 构建 HiGHS 受限主问题；
    /// 若 `!data.strict_sink` 且提供精确后向依赖锥 `useful_rows`，则跳过不在锥内的纯盈余行。
    pub fn from_seed_with_useful_rows(
        data: &SolverData<I, F>,
        useful_rows: Option<AIndexSet<I>>,
    ) -> Result<Self, ResolutionError> {
        Self::compile(data, useful_rows, &[])
    }

    /// Do not apply an ordinary material dependency cone when an independent
    /// lower bound or negative coefficient can require an unrelated activity.
    pub fn from_seed_with_side_rows(
        data: &SolverData<I, F>,
        rows: &[SideRow<I, F>],
    ) -> Result<Self, ResolutionError> {
        Self::compile(data, None, rows)
    }

    fn compile(
        data: &SolverData<I, F>,
        useful_rows: Option<AIndexSet<I>>,
        limits: &[SideRow<I, F>],
    ) -> Result<Self, ResolutionError> {
        let useful_rows = if data.strict_sink { None } else { useful_rows };
        let targets_by_item = data.target_terms();
        // An indicator has no *implicit* balance. If the user explicitly
        // targets it, its coefficients still belong to the target expression.
        let mut unconstrained = data.unconstrained.clone();
        unconstrained.retain(|item| !targets_by_item.contains_key(item));

        let keep_positive_item = |item: &I| {
            useful_rows.as_ref().is_none_or(|u| u.contains(item))
                || data.exact_balance.contains(item)
        };

        let mut balance_items: AIndexSet<I> = AIndexSet::default();
        for spec in data.flows.values() {
            for (item, &coef) in &spec.coefficients {
                if coef != 0.0
                    && !unconstrained.contains(item)
                    && !targets_by_item.contains_key(item)
                    && (coef < 0.0 || keep_positive_item(item))
                {
                    balance_items.insert(item.clone());
                }
            }
        }
        for item in data.sources.keys() {
            if !unconstrained.contains(item)
                && !targets_by_item.contains_key(item)
                && keep_positive_item(item)
            {
                balance_items.insert(item.clone());
            }
        }
        for item in data.sinks.keys() {
            if !unconstrained.contains(item) && !targets_by_item.contains_key(item) {
                balance_items.insert(item.clone());
            }
        }

        let mut pb = ColProblem::new();
        let mut total_rows = 0usize;

        // 1) 添加非目标物品平衡行
        let mut item_to_row: AIndexMap<I, (Row, usize)> = AIndexMap::default();
        for item in &balance_items {
            let row = if data.strict_sink || data.exact_balance.contains(item) {
                pb.add_row(0.0..=0.0)
            } else {
                pb.add_row(0.0..)
            };
            item_to_row.insert(item.clone(), (row, total_rows));
            total_rows += 1;
        }

        // 2) 添加目标约束行
        let mut target_rows: Vec<(Row, usize)> = Vec::with_capacity(data.target.len());
        for target in &data.target {
            let row = pb.add_row(target.constant..=target.constant);
            target_rows.push((row, total_rows));
            total_rows += 1;
        }
        let mut side_rows = Vec::with_capacity(limits.len());
        let mut excludes_zero = data.target.iter().any(|t| t.constant != 0.);
        let bounds = || {
            data.target
                .iter()
                .map(|t| t.constant)
                .chain(data.flows.values().filter_map(|f| f.fixed))
        };
        let mut scale = crate::lp::BoundScale::for_bounds(
            bounds().chain(limits.iter().flat_map(|r| r.min.into_iter().chain(r.max))),
        );
        for limit in limits {
            let lo = limit.min.unwrap_or(f64::NEG_INFINITY);
            let hi = limit.max.unwrap_or(f64::INFINITY);
            if (limit.min.is_none() && limit.max.is_none())
                || lo > hi
                || limit
                    .min
                    .into_iter()
                    .chain(limit.max)
                    .any(|v| !v.is_finite() || v.abs() >= 1e20)
                || limit
                    .activities
                    .iter()
                    .any(|(k, &c)| !data.flows.contains_key(k) || !representable(c))
                || limit
                    .supplies
                    .iter()
                    .any(|(k, &c)| !data.sources.contains_key(k) || !representable(c))
            {
                return Err(ResolutionError::Other(
                    "invalid side row or unrepresentable coefficient",
                ));
            }
            let unit = scale.limit_unit(
                limit.min.into_iter().chain(limit.max),
                limit
                    .activities
                    .values()
                    .chain(limit.supplies.values())
                    .copied(),
            );
            side_rows.push(MasterLimit {
                row: pb.add_row(lo * unit..=hi * unit),
                index: total_rows,
                unit,
                min: limit.min,
                max: limit.max,
                terms: Vec::new(),
            });
            excludes_zero |= lo > 0. || hi < 0.;
            total_rows += 1;
        }
        if side_rows.iter().any(|r| r.unit != 1.) {
            scale = crate::lp::BoundScale::for_bounds(
                bounds().chain(
                    side_rows
                        .iter()
                        .flat_map(|r| r.min.into_iter().chain(r.max).map(|v| v * r.unit)),
                ),
            );
        }

        let collect_item_factors = |item: &I, sign: f64| -> Vec<(Row, f64)> {
            if unconstrained.contains(item) {
                return Vec::new();
            }
            if let Some(terms) = targets_by_item.get(item) {
                terms
                    .iter()
                    .map(|&(idx, coef)| (target_rows[idx].0, sign * coef))
                    .collect()
            } else if let Some(&(row, _)) = item_to_row.get(item) {
                vec![(row, sign)]
            } else {
                Vec::new()
            }
        };

        // 3) 外部源列
        for (item, &cost) in &data.sources {
            let mut factors = collect_item_factors(item, 1.0);
            for (limit, side) in limits.iter().zip(&mut side_rows) {
                if let Some(&c) = limit.supplies.get(item)
                    && c != 0.
                {
                    factors.push((side.row, c * side.unit));
                    side.terms.push((pb.num_cols(), c));
                }
            }
            pb.add_column(cost, 0.0.., factors);
        }

        // 4) 外部汇列
        for (item, &cost) in &data.sinks {
            let factors = collect_item_factors(item, -1.0);
            pb.add_column(cost, 0.0.., factors);
        }

        // 5) 初始种子流列
        let mut flow_ids = Vec::with_capacity(data.flows.len());
        for (flow_id, spec) in &data.flows {
            let mut acc: AIndexMap<usize, (Row, f64)> = AIndexMap::default();
            for (item, &coef) in &spec.coefficients {
                if coef == 0.0 || unconstrained.contains(item) {
                    continue;
                }
                if let Some(terms) = targets_by_item.get(item) {
                    for &(idx, weight) in terms {
                        let (row, r_idx) = target_rows[idx];
                        acc.entry(r_idx).or_insert((row, 0.0)).1 += weight * coef;
                    }
                } else if let Some(&(row, r_idx)) = item_to_row.get(item) {
                    let entry = acc.entry(r_idx).or_insert((row, 0.0));
                    entry.1 += coef;
                }
            }
            let mut factors: Vec<(Row, f64)> =
                acc.into_values().filter(|(_, v)| *v != 0.0).collect();
            for (limit, side) in limits.iter().zip(&mut side_rows) {
                if let Some(&c) = limit.activities.get(flow_id)
                    && c != 0.
                {
                    factors.push((side.row, c * side.unit));
                    side.terms.push((pb.num_cols(), c));
                }
            }
            if let Some(fixed) = spec.fixed {
                if !fixed.is_finite() || fixed < 0.0 {
                    return Err(ResolutionError::Other("invalid fixed flow"));
                }
                pb.add_column(spec.cost, fixed..=fixed, factors);
            } else {
                pb.add_column(spec.cost, 0.0.., factors);
            }
            flow_ids.push(flow_id.clone());
        }

        Ok(Self {
            // Build once on first solve, after the caller chooses the presolve policy.
            model: None,
            scale,
            strict_sink: data.strict_sink,
            has_nonzero_target: excludes_zero,
            repair_ids: Vec::new(),
            compact_phase_one: false,
            has_positive_fixed: data
                .flows
                .values()
                .any(|spec| spec.fixed.is_some_and(|x| x > 0.0)),
            unconstrained,
            exact_balance: data.exact_balance.clone(),
            useful_rows,
            targets_by_item,
            problem: pb,
            item_to_row,
            target_rows,
            side_rows,
            flow_ids,
            prefer_fresh_presolve: false,
            primal_reoptimization: false,
            activity_tolerances: !limits.is_empty(),
        })
    }

    /// Strict universe plans have two artificial columns per balance.
    /// Ordinary plans keep balance slacks to localize missing inputs.
    pub fn use_compact_phase_one(&mut self) {
        self.compact_phase_one = self.strict_sink && !self.has_positive_fixed;
    }

    /// Alternatives from the last strict, sparse optimum. Use before adding
    /// more columns, to recover a numerically fragile writeback.
    pub fn zero_reduced_cost_flows(&self) -> &[F] {
        &self.repair_ids
    }

    pub fn num_cols(&self) -> usize {
        self.problem.num_cols()
    }

    pub fn num_rows(&self) -> usize {
        self.problem.num_rows()
    }

    pub fn set_prefer_fresh_presolve(&mut self, value: bool) {
        self.prefer_fresh_presolve = value;
    }

    /// 大批追加列时，从已原始可行的最优基启动原始单纯形。
    pub fn use_primal_reoptimization(&mut self) {
        self.primal_reoptimization = true;
    }

    /// If a compact writeback failed verification, change units once and
    /// restart from the entire restricted matrix, including priced columns.
    /// The caller must run ordinary feasibility recovery and pricing again.
    pub fn refine_bound_scale(&mut self) -> bool {
        let changed = self.scale.refine();
        if changed {
            self.model = None;
        }
        changed
    }

    pub(crate) fn use_activity_tolerances(&mut self) {
        self.model = None;
        self.activity_tolerances = true;
    }

    /// Add a column to a master without side rows. Use
    /// [`Self::add_flow_with_side_rows`] for a master with independent constraints.
    pub fn add_flow(
        &mut self,
        flow_id: F,
        coefficients: Flow<I>,
        cost: f64,
    ) -> Result<(), ResolutionError> {
        self.add_flow_with_side_rows(flow_id, coefficients, cost, &[])
    }

    /// Validate the entire row vector before changing the restricted master.
    pub fn add_flow_with_side_rows(
        &mut self,
        flow_id: F,
        coefficients: Flow<I>,
        cost: f64,
        side: &[f64],
    ) -> Result<(), ResolutionError> {
        if side.len() != self.side_rows.len()
            || side
                .iter()
                .zip(&self.side_rows)
                .any(|(&c, row)| !representable(c) || !representable(c * row.unit))
        {
            return Err(ResolutionError::Other(
                "missing or invalid side coefficients",
            ));
        }
        // 冷启动会批量载入整个矩阵，只有热启动才需要同步修改原生模型。
        if self.prefer_fresh_presolve || self.num_cols() + 1 >= FRESH_PRESOLVE_COLS {
            self.model = None;
        }

        let mut row_factors: AIndexMap<usize, (Row, f64)> = AIndexMap::default();

        for (item, &coef) in &coefficients {
            if coef == 0.0 || self.unconstrained.contains(item) {
                continue;
            }
            if let Some(terms) = self.targets_by_item.get(item) {
                for &(idx, weight) in terms {
                    let (row, r_idx) = self.target_rows[idx];
                    row_factors.entry(r_idx).or_insert((row, 0.0)).1 += weight * coef;
                }
            } else {
                let (row, r_idx) = if let Some(&existing) = self.item_to_row.get(item) {
                    existing
                } else if coef > 0.0
                    && !self.strict_sink
                    && self.useful_rows.as_ref().is_some_and(|u| !u.contains(item))
                    && !self.exact_balance.contains(item)
                {
                    continue;
                } else {
                    let upper = if self.strict_sink || self.exact_balance.contains(item) {
                        0.0
                    } else {
                        f64::INFINITY
                    };
                    let idx = self.problem.num_rows();
                    let new_row = self.problem.add_row(0.0..=upper);
                    if let Some(model) = &mut self.model {
                        let native = model.add_row(0.0..=upper, []);
                        debug_assert_eq!(native, new_row);
                    }
                    self.item_to_row.insert(item.clone(), (new_row, idx));
                    (new_row, idx)
                };
                let entry = row_factors.entry(r_idx).or_insert((row, 0.0));
                entry.1 += coef;
            }
        }

        let mut factors: Vec<(Row, f64)> = row_factors
            .into_values()
            .filter(|(_, v)| *v != 0.0)
            .collect();
        for (limit, &c) in self.side_rows.iter_mut().zip(side) {
            if c != 0. {
                factors.push((limit.row, c * limit.unit));
                limit.terms.push((self.problem.num_cols(), c));
            }
        }

        self.problem.add_column(cost, 0.0.., &factors);
        if let Some(model) = &mut self.model {
            model.add_col(cost, 0.0.., factors);
        }
        self.flow_ids.push(flow_id);
        Ok(())
    }

    fn rebuild_model(&self) -> Result<Model, ResolutionError> {
        check_cancelled()?;
        let mut model = self
            .problem
            .clone()
            .try_optimise(Sense::Minimise)
            .map_err(|e| ResolutionError::Str(format!("HiGHS rebuild failed: {e:?}")))?;
        model.make_quiet();
        self.scale.apply(&mut model)?;
        if self.activity_tolerances {
            crate::lp::set_activity_tolerances(&mut model)?;
        }
        Ok(model)
    }

    fn solve_fresh_presolved(&self) -> Result<highs::SolvedModel, ResolutionError> {
        let mut model = self.rebuild_model()?;
        if self.strict_sink && !self.activity_tolerances {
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

    pub fn solve_phase2(&mut self) -> Result<MasterSolveState<I, F>, ResolutionError> {
        self.solve_phase2_inner(false)
    }

    /// Planning only needs the support. Keep even tiny nonzero values since
    /// they can be essential upstream inputs.
    pub fn solve_phase2_sparse(&mut self) -> Result<MasterSolveState<I, F>, ResolutionError> {
        self.solve_phase2_inner(true)
    }

    fn solve_phase2_inner(
        &mut self,
        sparse: bool,
    ) -> Result<MasterSolveState<I, F>, ResolutionError> {
        check_cancelled()?;
        self.repair_ids.clear();
        // HiGHS calls a zero-column model ModelEmpty, even with 0 = b != 0.
        // The restricted LP can start empty after dependency pruning. Enter
        // Phase I for nonzero targets so delayed producers get a price.
        if self.num_cols() == 0 {
            return Ok(if self.has_nonzero_target {
                MasterSolveState::Infeasible
            } else {
                MasterSolveState::Optimal {
                    cost: 0.,
                    primal_flows: AIndexMap::default(),
                    effective_duals: AIndexMap::default(),
                    side_duals: vec![0.; self.side_rows.len()],
                    num_cols: 0,
                    num_rows: self.num_rows(),
                }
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
                if self.strict_sink { 2.0_f64 } else { 8.0_f64 },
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
        let result = match status {
            HighsModelStatus::Optimal => {
                let cost = solved.objective_value();
                let sol = solved.get_solution();
                let col_vals = sol.columns();
                let row_duals = sol.dual_rows();
                for limit in &self.side_rows {
                    limit.verify(col_vals)?;
                }

                let first_flow = self.num_cols() - self.flow_ids.len();
                if sparse && self.strict_sink {
                    self.repair_ids.extend(
                        self.flow_ids
                            .iter()
                            .zip(&sol.dual_columns()[first_flow..])
                            .filter(|(_, rc)| rc.abs() <= 1e-7)
                            .map(|(id, _)| id.clone()),
                    );
                }
                let primal_flows = self
                    .flow_ids
                    .iter()
                    .zip(col_vals[first_flow..].iter().copied())
                    .filter(|&(_, value)| !sparse || value != 0.0)
                    .map(|(id, value)| (id.clone(), value))
                    .collect();
                let effective_duals = self.extract_effective_duals(row_duals);
                Ok(MasterSolveState::Optimal {
                    cost,
                    primal_flows,
                    effective_duals,
                    side_duals: self.side_duals(row_duals)?,
                    num_cols: self.num_cols(),
                    num_rows: self.num_rows(),
                })
            }
            HighsModelStatus::Infeasible => Ok(MasterSolveState::Infeasible),
            HighsModelStatus::Unbounded => Ok(MasterSolveState::Unbounded),
            other => Err(ResolutionError::Str(format!(
                "HiGHS returned status: {other:?}"
            ))),
        };
        if !use_fresh_presolve && status == HighsModelStatus::Optimal {
            let mut model = Model::from(solved);
            if self.primal_reoptimization {
                // 新列取零后旧解仍原始可行，优先用原始单纯形从旧基继续。
                let _ = model.try_set_option("simplex_strategy", 4_i32);
            }
            self.model = Some(model);
        }
        result
    }

    /// Minimize the sum of artificial variables with zero cost on real columns.
    pub fn solve_phase1(&self) -> Result<Phase1State<I>, ResolutionError> {
        check_cancelled()?;
        let mut pb = self.problem.clone();
        // All balances have zero RHS. Unless a positive fixed flow prevents
        // the all-zero solution, relaxing just the targets guarantees Phase I
        // feasibility. Its optimum is zero iff the original LP is feasible.
        if !self.compact_phase_one {
            for (item, &(row, _)) in &self.item_to_row {
                pb.add_column(1.0, 0.0.., [(row, 1.0)]);
                // A fixed producer may need a consumer not yet priced in.
                // Every equality needs relief in both directions in Phase I.
                if self.strict_sink || self.exact_balance.contains(item) {
                    pb.add_column(1.0, 0.0.., [(row, -1.0)]);
                }
            }
        }
        // Keep the Phase I cost per unit of *original* shortage, too.
        for (row, unit) in self
            .target_rows
            .iter()
            .map(|r| (r.0, 1.))
            .chain(self.side_rows.iter().map(|r| (r.row, r.unit)))
        {
            pb.add_column(1.0, 0.0.., [(row, unit)]);
            pb.add_column(1.0, 0.0.., [(row, -unit)]);
        }

        let mut model = pb
            .try_optimise(Sense::Minimise)
            .map_err(|e| ResolutionError::Str(format!("HiGHS Phase I init failed: {e:?}")))?;
        model.make_quiet();
        self.scale.apply(&mut model)?;
        if self.activity_tolerances {
            crate::lp::set_activity_tolerances(&mut model)?;
        }
        let real_cols = self.num_cols();
        if real_cols > 0 {
            let zero_costs = vec![0.0; real_cols];
            // SAFETY: the exclusive model handle is live, both endpoints are inclusive,
            // and zero_costs contains one value for each real (non-artificial) column.
            let last = (real_cols - 1)
                .try_into()
                .map_err(|_| ResolutionError::Str("too many HiGHS columns".into()))?;
            let status = unsafe {
                highs_sys::Highs_changeColsCostByRange(
                    model.as_mut_ptr(),
                    0,
                    last,
                    zero_costs.as_ptr(),
                )
            };
            if status != highs_sys::STATUS_OK {
                return Err(ResolutionError::Str(format!(
                    "HiGHS Phase I zero costs: {status}"
                )));
            }
        }
        // Use a pivot count to choose a basis for the primal fallback.
        // A wall-clock cutoff here made the same Phase I switch at a
        // different basis under load, occasionally adding minutes of work.
        let trace = std::env::var_os("METATORIO_CG_TRACE").is_some();
        let started = std::time::Instant::now();
        model
            .try_set_option("simplex_iteration_limit", 4096_i32)
            .map_err(|e| ResolutionError::Str(format!("HiGHS Phase I iteration limit: {e:?}")))?;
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
                .map_err(|e| ResolutionError::Str(format!("HiGHS Phase I retry: {e:?}")))?;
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
            return Err(ResolutionError::Str(format!(
                "HiGHS Phase I unexpected status: {:?}",
                solved.status()
            )));
        }
        let artificial_sum = solved.objective_value();
        let sol = solved.get_solution();
        Ok(Phase1State {
            artificial_sum,
            effective_duals: self.extract_effective_duals(sol.dual_rows()),
            side_duals: self.side_duals(sol.dual_rows())?,
        })
    }

    fn side_duals(&self, prices: &[f64]) -> Result<Vec<f64>, ResolutionError> {
        self.side_rows
            .iter()
            .map(|limit| {
                prices
                    .get(limit.index)
                    .map(|p| p * limit.unit)
                    .filter(|p| p.is_finite())
                    .ok_or(ResolutionError::Other("incomplete side row prices"))
            })
            .collect()
    }

    fn extract_effective_duals(&self, row_duals: &[f64]) -> AIndexMap<I, f64> {
        let mut effective: AIndexMap<I, f64> = AIndexMap::default();
        for (item, &(_, r_idx)) in &self.item_to_row {
            let d = row_duals.get(r_idx).copied().unwrap_or(0.0);
            if d != 0.0 {
                effective.insert(item.clone(), d);
            }
        }
        for (item, terms) in &self.targets_by_item {
            let mut value = None;
            for &(idx, coef) in terms {
                let dual = row_duals[self.target_rows[idx].1];
                if dual != 0.0 {
                    *value.get_or_insert(0.0) += coef * dual;
                }
            }
            if let Some(value) = value {
                effective.insert(item.clone(), value);
            }
        }
        effective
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

    #[test]
    fn tiny_independent_requirements_cannot_pass_on_an_empty_or_balanced_row() {
        let seed = SolverData::new_simple(
            Flow::from_iter([("first", 1.), ("second", 1.)]),
            AIndexMap::from_iter([
                (0, (Flow::from_iter([("first", 1.)]), 1.)),
                (1, (Flow::from_iter([("second", 1.)]), 1.)),
            ]),
        );
        for rhs in [1e-7, 1e-8, 1e-13] {
            for sign in [1., -1.] {
                for activities in [Flow::default(), Flow::from_iter([(0, 1.), (1, -1.)])] {
                    let row = SideRow {
                        min: (sign > 0.).then_some(rhs),
                        max: (sign < 0.).then_some(-rhs),
                        activities,
                        supplies: Flow::default(),
                    };
                    let mut master =
                        HighsColumnGenMaster::from_seed_with_side_rows(&seed, &[row]).unwrap();
                    match master.solve_phase2() {
                        Ok(MasterSolveState::Infeasible) => (),
                        Err(ResolutionError::Str(reason)) if rhs < 1e-10 => {
                            assert!(reason.contains("cannot verify"), "{reason}");
                        }
                        other => panic!("false feasible optimum for {rhs} ({sign}): {other:?}"),
                    }
                }
            }
        }
    }

    #[test]
    fn cancelled_master_cannot_report_a_terminal_status_in_either_phase() {
        let seed = SolverData::new_simple(
            Flow::from_iter([("product", 1.)]),
            AIndexMap::<usize, _>::default(),
        );
        let mut master = HighsColumnGenMaster::from_seed(&seed).unwrap();
        let token = crate::control::CancellationToken::default();
        token.cancel();
        token.scope(|| {
            assert!(
                master
                    .solve_phase1()
                    .unwrap_err()
                    .to_string()
                    .contains("cancelled")
            );
            assert!(
                master
                    .solve_phase2()
                    .unwrap_err()
                    .to_string()
                    .contains("cancelled")
            );
        });
        assert!(matches!(
            master.solve_phase2().unwrap(),
            MasterSolveState::Infeasible
        ));
    }

    #[test]
    fn side_rows_price_supplies_and_all_delayed_columns_in_both_phases() {
        let data = SolverData::new_simple(
            Flow::from_iter([("gear", 1.)]),
            AIndexMap::from_iter([
                ("target", (Flow::from_iter([("gear", 1.)]), 2.)),
                ("fast", (Flow::from_iter([("ore", -2.)]), 0.)),
            ]),
        )
        .with_strict_source(true)
        .with_sources(Flow::from_iter([("ore", 1.)]));
        let rows = [
            SideRow {
                min: Some(1.),
                max: None,
                activities: Flow::from_iter([("fast", 1.)]),
                supplies: Flow::default(),
            },
            SideRow {
                min: None,
                max: Some(1.5),
                activities: Flow::default(),
                supplies: Flow::from_iter([("ore", 1.)]),
            },
        ];
        let mut master = HighsColumnGenMaster::from_seed_with_side_rows(&data, &rows).unwrap();
        assert!(matches!(
            master.solve_phase2().unwrap(),
            MasterSolveState::Infeasible
        ));
        let phase = master.solve_phase1().unwrap();
        assert!(phase.artificial_sum > 0.);
        assert!(phase.effective_duals["ore"] - phase.side_duals[0] < 0.);
        let size = (master.num_cols(), master.num_rows());
        let flow = Flow::from_iter([("ore", -1.), ("new-output", 2.)]);
        assert!(master.add_flow("bad", flow.clone(), 0.).is_err());
        assert_eq!(size, (master.num_cols(), master.num_rows()));
        for invalid in [&[1.][..], &[1., f64::NAN], &[1., 1e-13]] {
            assert!(
                master
                    .add_flow_with_side_rows("bad", flow.clone(), 0., invalid)
                    .is_err()
            );
            assert_eq!(size, (master.num_cols(), master.num_rows()));
        }
        master
            .add_flow_with_side_rows("slow", flow, 0., &[1., 0.])
            .unwrap();
        assert_eq!(master.num_rows(), size.1 + 1);
        let MasterSolveState::Optimal {
            cost,
            primal_flows,
            side_duals,
            ..
        } = master.solve_phase2().unwrap()
        else {
            panic!()
        };
        assert_eq!(cost, 3.);
        assert_eq!(primal_flows["slow"], 1.);
        assert_eq!(side_duals, [1., 0.]);
    }

    #[test]
    fn a_rescaled_budget_keeps_both_phase_prices_in_requested_units() {
        let required = 2f64.powi(34);
        let seed = SolverData::new_simple(
            Flow::from_iter([("trace", 2f64.powi(-22))]),
            AIndexMap::from_iter([(0, (Flow::from_iter([("trace", 1.)]), 0.))]),
        );
        let rows = [SideRow {
            min: Some(required),
            max: None,
            activities: Flow::default(),
            supplies: Flow::default(),
        }];
        let mut master = HighsColumnGenMaster::from_seed_with_side_rows(&seed, &rows).unwrap();
        assert!(master.side_rows[0].unit < 1.);
        let phase = master.solve_phase1().unwrap();
        assert_eq!(phase.artificial_sum, required);
        assert_eq!(phase.side_duals, [1.]);

        // Do not partially insert a column that HiGHS would truncate.
        let shape = (master.num_cols(), master.num_rows());
        let late = Flow::from_iter([("late", 1.)]);
        assert!(
            master
                .add_flow_with_side_rows(1, late, 3., &[1e-8])
                .is_err()
        );
        assert_eq!(shape, (master.num_cols(), master.num_rows()));
        for (id, factor, price) in [(1, 2., 3.), (2, 4., 5.)] {
            master
                .add_flow_with_side_rows(id, Flow::default(), price, &[factor])
                .unwrap();
            let MasterSolveState::Optimal {
                cost,
                primal_flows,
                side_duals,
                ..
            } = master.solve_phase2().unwrap()
            else {
                panic!()
            };
            assert_eq!(primal_flows[&0], 2f64.powi(-22));
            assert_eq!(primal_flows[&id], required / factor);
            assert_eq!(cost, required * price / factor);
            assert_eq!(side_duals, [price / factor]);
        }
    }

    #[test]
    fn an_empty_master_may_need_a_column_for_a_side_row_alone() {
        let data = SolverData::new_simple(Flow::<usize>::default(), AIndexMap::default());
        let rows = [SideRow {
            min: None,
            max: Some(-2.),
            activities: Flow::default(),
            supplies: Flow::default(),
        }];
        let mut master = HighsColumnGenMaster::from_seed_with_side_rows(&data, &rows).unwrap();
        master.use_compact_phase_one();
        assert!(matches!(
            master.solve_phase2().unwrap(),
            MasterSolveState::Infeasible
        ));
        assert_eq!(master.solve_phase1().unwrap().side_duals, [-1.]);
        master
            .add_flow_with_side_rows(1, Flow::default(), 6., &[-2.])
            .unwrap();
        let MasterSolveState::Optimal {
            cost, side_duals, ..
        } = master.solve_phase2().unwrap()
        else {
            panic!()
        };
        assert_eq!(cost, 6.);
        assert_eq!(side_duals, [-3.]);
    }

    #[test]
    fn an_exact_coproduct_needs_its_consumer_even_when_both_columns_arrive_late() {
        let outputs = Flow::from_iter([("product", 1.), ("link", 2.), ("surplus", 3.)]);
        let use_link = Flow::from_iter([("link", -1.)]);
        let mut data =
            SolverData::new_simple(Flow::from_iter([("product", 1.)]), AIndexMap::default())
                .with_strict_source(true);
        data.exact_balance.extend(["link", "product"]);
        // Even a caller-supplied free-surplus filter cannot drop an exact row.
        let mut master = HighsColumnGenMaster::from_seed_with_useful_rows(
            &data,
            Some(AIndexSet::from_iter(["product"])),
        )
        .unwrap();
        assert!(matches!(
            master.solve_phase2().unwrap(),
            MasterSolveState::Infeasible
        ));
        master.add_flow(1, outputs, 5.).unwrap();
        assert!(matches!(
            master.solve_phase2().unwrap(),
            MasterSolveState::Infeasible
        ));
        master.add_flow(2, use_link, 3.).unwrap();
        let MasterSolveState::Optimal { cost, .. } = master.solve_phase2().unwrap() else {
            panic!("a consumer is now available");
        };
        assert_eq!(cost, 11.);
    }

    #[test]
    fn empty_seed_prices_the_first_delayed_producer() {
        for demand in [0., 3.] {
            let data = SolverData::new_simple(
                Flow::from_iter([("product", demand)]),
                AIndexMap::default(),
            )
            .with_strict_source(true);
            let mut master = HighsColumnGenMaster::from_seed(&data).unwrap();
            let result = master.solve_phase2().unwrap();
            if demand == 0. {
                assert!(matches!(result, MasterSolveState::Optimal { cost: 0., .. }));
            } else {
                assert!(matches!(result, MasterSolveState::Infeasible));
                let phase = master.solve_phase1().unwrap();
                assert_eq!(phase.artificial_sum, demand);
                assert_eq!(phase.effective_duals["product"], 1.);
            }
            master
                .add_flow(0, Flow::from_iter([("product", 1.)]), 2.)
                .unwrap();
            let MasterSolveState::Optimal { cost, .. } = master.solve_phase2().unwrap() else {
                panic!("delayed producer was not admitted");
            };
            assert_eq!(cost, 2. * demand);
        }
    }

    #[test]
    fn explicit_targets_override_the_absence_of_a_balance_row() {
        // Indicators are not balanced by default. Once explicitly targeted,
        // they must also be priced on columns entering after the first solve.
        let mut data = SolverData::new_simple(
            Flow::from_iter([("pollution", 6.)]),
            AIndexMap::from_iter([(0, (Flow::from_iter([("pollution", 2.)]), 8.))]),
        )
        .with_strict_source(true);
        data.unconstrained.insert("pollution");
        assert_eq!(data.clone().solve().get_cost(), Some(24.));
        let mut master = HighsColumnGenMaster::from_seed(&data).unwrap();
        let MasterSolveState::Optimal {
            cost,
            effective_duals,
            ..
        } = master.solve_phase2().unwrap()
        else {
            panic!("explicit target was dropped from seed");
        };
        assert_eq!(cost, 24.);
        assert_eq!(effective_duals["pollution"], 4.);
        master
            .add_flow(1, Flow::from_iter([("pollution", 3.)]), 3.)
            .unwrap();
        let MasterSolveState::Optimal {
            cost, primal_flows, ..
        } = master.solve_phase2().unwrap()
        else {
            panic!("explicit target was dropped from added column");
        };
        assert_eq!(cost, 6.);
        assert_eq!(primal_flows[&1], 2.);
    }

    #[test]
    fn explicit_indicators_can_be_supplied_and_disposed_of() {
        for target in [-2., 3.] {
            let mut data = SolverData::<_, usize>::new_simple(
                Flow::from_iter([("emission", target)]),
                AIndexMap::default(),
            )
            .with_strict_source(true);
            data.unconstrained.insert("emission");
            data.sources.insert("emission", 5.);
            data.sinks.insert("emission", 7.);
            let reference = data.clone().solve().get_cost().unwrap();
            let mut master = HighsColumnGenMaster::from_seed(&data).unwrap();
            let MasterSolveState::Optimal { cost, .. } = master.solve_phase2().unwrap() else {
                panic!("source/sink did not contribute to target");
            };
            assert_eq!(cost, reference);
        }
    }

    #[test]
    fn zero_weight_members_have_the_same_semantics_as_full_assembly() {
        // Existing documents use membership, even with a zero coefficient,
        // to replace the ordinary item balance with an expression.
        let mut data = SolverData::new_simple(
            Flow::from_iter([("product", 1.)]),
            AIndexMap::from_iter([(0, (Flow::from_iter([("product", 1.), ("input", -1.)]), 7.))]),
        )
        .with_strict_source(true);
        data.target[0].coefficients.insert("input", 0.);
        assert_eq!(data.clone().solve().get_cost(), Some(7.));
        let mut master = HighsColumnGenMaster::from_seed(&data).unwrap();
        assert_eq!(master.num_rows(), 1);
        let MasterSolveState::Optimal { cost, .. } = master.solve_phase2().unwrap() else {
            panic!("unexpected extra balance");
        };
        assert_eq!(cost, 7.);
    }

    #[test]
    fn phase_one_prices_a_forced_exact_coproduct_with_free_surplus_elsewhere() {
        let mut data = SolverData::new_simple(
            AIndexMap::from_iter([("target", 1.)]),
            AIndexMap::from_iter([(
                1,
                (
                    Flow::from_iter([("target", 1.), ("link", 1.), ("surplus", 3.)]),
                    2.,
                ),
            )]),
        );
        data.flows[&1].fixed = Some(1.);
        data.strict_sink = false;
        data.exact_balance.insert("link");
        let mut master = HighsColumnGenMaster::from_seed(&data).unwrap();
        master.use_compact_phase_one();
        let state = master.solve_phase1().unwrap();
        assert!((state.artificial_sum - 1.).abs() < 1e-9);
        assert!(state.effective_duals["link"] < 0.);
        master
            .add_flow(2, Flow::from_iter([("link", -1.)]), 5.)
            .unwrap();
        assert!(master.solve_phase1().unwrap().artificial_sum < 1e-9);
        let MasterSolveState::Optimal { cost, .. } = master.solve_phase2().unwrap() else {
            panic!("the consumer must allow the fixed producer to run");
        };
        assert_eq!(cost, 7.);
    }

    #[test]
    fn phase_one_can_repair_forced_imbalance() {
        let mut data = SolverData::new_simple(
            AIndexMap::from_iter([("target", 1.0)]),
            AIndexMap::from_iter([(1, (Flow::from_iter([("target", 1.0), ("waste", 1.0)]), 1.0))]),
        );
        data.strict_sink = true;
        for fixed in [None, Some(1.0)] {
            data.flows[&1].fixed = fixed;
            let mut master = HighsColumnGenMaster::from_seed(&data).unwrap();
            master.use_compact_phase_one();
            let state = master.solve_phase1().unwrap();
            assert!((state.artificial_sum - 1.0).abs() < 1e-9);
            assert!(state.effective_duals["waste"] < 0.0);
            master
                .add_flow(2, Flow::from_iter([("waste", -1.0)]), 1.0)
                .unwrap();
            assert!(master.solve_phase1().unwrap().artificial_sum < 1e-9);
        }
    }

    #[test]
    fn fixed_seed_survives_reoptimization_with_overlapping_targets() {
        let mut data = SolverData::new_simple(
            AIndexMap::from_iter([("a", 5.0), ("b", 1.0)]),
            AIndexMap::from_iter([
                (1, (Flow::from_iter([("a", 1.0)]), 8.0)),
                (2, (Flow::from_iter([("b", 1.0)]), 2.0)),
                (3, (Flow::from_iter([("a", 1.0)]), 4.0)),
            ]),
        );
        data.target[0].coefficients.insert("b", 1.0);
        data.flows[&1].fixed = Some(1.0);
        let mut master = HighsColumnGenMaster::from_seed(&data).unwrap();
        master.use_primal_reoptimization();
        let MasterSolveState::Optimal { cost, .. } = master.solve_phase2().unwrap() else {
            panic!()
        };
        assert!((cost - 22.0).abs() < 1e-9);
        master
            .add_flow(4, Flow::from_iter([("a", 1.0), ("b", 1.0)]), 1.0)
            .unwrap();
        for fresh in [false, true] {
            master.set_prefer_fresh_presolve(fresh);
            let MasterSolveState::Optimal {
                cost, primal_flows, ..
            } = master.solve_phase2().unwrap()
            else {
                panic!()
            };
            assert!((cost - 17.0).abs() < 1e-9);
            assert_eq!(primal_flows[&1], 1.0);
        }
        data.flows[&1].fixed = Some(-1.0);
        assert!(HighsColumnGenMaster::from_seed(&data).is_err());
    }

    #[test]
    fn phase2_dual_sign_and_incremental_add_col() {
        let mut flows: AIndexMap<u32, (Flow<&'static str>, f64)> = AIndexMap::default();
        let mut slow: Flow<&'static str> = AIndexMap::default();
        slow.insert("A", -1.0);
        slow.insert("B", 1.0);
        flows.insert(1, (slow, 10.0));

        let mut target: Flow<&'static str> = AIndexMap::default();
        target.insert("B", 1.0);

        let mut data = SolverData::new_simple(target, flows);
        data.sources.insert("A", 1.0);
        data.strict_source = true;

        let mut master = HighsColumnGenMaster::from_seed(&data).unwrap();
        let state = master.solve_phase2().unwrap();
        let MasterSolveState::Optimal {
            cost,
            effective_duals,
            ..
        } = state
        else {
            panic!("expected Optimal");
        };
        assert!((cost - 11.0).abs() < 1e-9, "cost={cost}");
        let pi_a = effective_duals.get(&"A").copied().unwrap_or(0.0);
        let pi_b = effective_duals.get(&"B").copied().unwrap_or(0.0);
        assert!((pi_a - 1.0).abs() < 1e-9, "pi_a={pi_a}");
        assert!((pi_b - 11.0).abs() < 1e-9, "pi_b={pi_b}");

        let rc = 2.0 - (pi_b * 1.0 + pi_a * (-1.0));
        assert!((rc - (-8.0)).abs() < 1e-9, "rc={rc}");

        let mut fast: Flow<&'static str> = AIndexMap::default();
        fast.insert("A", -1.0);
        fast.insert("B", 1.0);
        master.add_flow(2, fast, 2.0).unwrap();

        let state2 = master.solve_phase2_sparse().unwrap();
        let MasterSolveState::Optimal {
            cost: cost2,
            primal_flows,
            ..
        } = state2
        else {
            panic!("expected Optimal after add_flow");
        };
        assert_eq!(primal_flows.len(), 1);
        assert_eq!(primal_flows[&2], 1.0);
        assert!((cost2 - 3.0).abs() < 1e-9, "cost2={cost2}");
    }

    #[test]
    fn fresh_presolve_preserves_duals_of_rows_discovered_after_targets() {
        let flows = [(1, ([("target", 1.0)].into_iter().collect(), 20.0))]
            .into_iter()
            .collect();
        let target = [("target", 1.0)].into_iter().collect();
        let data = SolverData::new_simple(target, flows);
        let mut master = HighsColumnGenMaster::from_seed(&data).unwrap();
        master.set_prefer_fresh_presolve(true);
        master
            .add_flow(
                2,
                [("new", -1.0), ("target", 1.0)].into_iter().collect(),
                3.0,
            )
            .unwrap();
        master
            .add_flow(3, [("new", 1.0)].into_iter().collect(), 2.0)
            .unwrap();

        for fresh in [true, false] {
            master.set_prefer_fresh_presolve(fresh);
            let MasterSolveState::Optimal {
                cost,
                effective_duals,
                primal_flows,
                ..
            } = master.solve_phase2().unwrap()
            else {
                panic!("expected an optimum")
            };
            assert!((cost - 5.0).abs() < 1e-9);
            assert!((effective_duals["target"] - 5.0).abs() < 1e-9);
            assert!((effective_duals["new"] - 2.0).abs() < 1e-9);
            assert!((primal_flows[&2] - 1.0).abs() < 1e-9);
        }
    }

    #[test]
    fn phase1_recovers_missing_quality_tier_like_1000_percent_mod() {
        let mut flows: AIndexMap<u32, (Flow<&'static str>, f64)> = AIndexMap::default();
        let mut empty_slot: Flow<&'static str> = AIndexMap::default();
        empty_slot.insert("raw", -1.0);
        empty_slot.insert("A", 1.0);
        flows.insert(1, (empty_slot, 1.0));

        let mut pure_qual: Flow<&'static str> = AIndexMap::default();
        pure_qual.insert("raw", -1.0);
        pure_qual.insert("C", 1.0);
        flows.insert(2, (pure_qual, 1.0));

        let mut target: Flow<&'static str> = AIndexMap::default();
        target.insert("B", 1.0);

        let mut data = SolverData::new_simple(target, flows);
        data.sources.insert("raw", 1.0);
        data.strict_source = true;

        let mut master = HighsColumnGenMaster::from_seed(&data).unwrap();
        assert!(matches!(
            master.solve_phase2().unwrap(),
            MasterSolveState::Infeasible
        ));

        let p1 = master.solve_phase1().unwrap();
        assert!((p1.artificial_sum - 1.0).abs() < 1e-9);
        let y_b = p1.effective_duals.get(&"B").copied().unwrap_or(0.0);
        assert!((y_b - 1.0).abs() < 1e-9, "y_b={y_b}");

        let y_raw = p1.effective_duals.get(&"raw").copied().unwrap_or(0.0);
        let y_c = p1.effective_duals.get(&"C").copied().unwrap_or(0.0);
        let rc_p1 = 0.0 - (y_b * 0.1 + y_c * 0.9 + y_raw * (-1.0));
        assert!(
            rc_p1 < -1e-6,
            "Phase I reduced cost should be negative: {rc_p1}"
        );

        let mut mixed: Flow<&'static str> = AIndexMap::default();
        mixed.insert("raw", -1.0);
        mixed.insert("B", 0.1);
        mixed.insert("C", 0.9);
        master.add_flow(3, mixed, 1.0).unwrap();

        let p1_after = master.solve_phase1().unwrap();
        assert!(p1_after.artificial_sum < 1e-9, "now feasible");

        let state2 = master.solve_phase2().unwrap();
        let MasterSolveState::Optimal { cost, .. } = state2 else {
            panic!("expected Optimal");
        };
        assert!((cost - 20.0).abs() < 1e-9, "cost={cost}");
    }

    #[test]
    fn useful_rows_skips_surplus_only_rows_and_preserves_optimum() {
        let mut flows: AIndexMap<u32, (Flow<&'static str>, f64)> = AIndexMap::default();
        flows.insert(
            1,
            (
                [("raw", -1.0), ("target", 1.0), ("unused_byproduct", 5.0)]
                    .into_iter()
                    .collect(),
                4.0,
            ),
        );
        let mut data = SolverData::new_simple([("target", 1.0)].into_iter().collect(), flows);
        data.sources.insert("raw", 2.0);
        data.strict_source = true;
        data.strict_sink = false;

        let useful: AIndexSet<&'static str> = ["target", "raw"].into_iter().collect();
        let mut master =
            HighsColumnGenMaster::from_seed_with_useful_rows(&data, Some(useful)).unwrap();
        // 仅保留 raw + target 两行，跳过 unused_byproduct 纯盈余行
        assert_eq!(master.num_rows(), 2);

        master
            .add_flow(
                2,
                [("raw", -1.0), ("target", 1.0), ("another_unused", 3.0)]
                    .into_iter()
                    .collect(),
                1.0,
            )
            .unwrap();
        assert_eq!(master.num_rows(), 2);

        let MasterSolveState::Optimal {
            cost,
            effective_duals,
            ..
        } = master.solve_phase2().unwrap()
        else {
            panic!("expected Optimal");
        };
        assert!((cost - 3.0).abs() < 1e-9, "cost={cost}");
        assert!((effective_duals["target"] - 3.0).abs() < 1e-9);
        assert!((effective_duals["raw"] - 2.0).abs() < 1e-9);
    }
}
