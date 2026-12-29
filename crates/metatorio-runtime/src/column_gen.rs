//! 延迟列生成（Delayed Column Generation）自动规划引擎。
//!
//! 将原本一次性全量枚举全部 `配方 × 机器 × 插件组合 × 插件塔 × 品质` 的做法改为：
//! 1. **种子集**：每个 `(配方/采矿, 机器, 品质)` 优先选取无塔空槽列，
//!    补齐不同温度转换所必需的代表列。反馈回边和纯耗散列可退回定价组。
//! 2. **截断后效应去重**：同一分组下，经 `restrict_effect` / `maximum_productivity` / `clamped`
//!    后产生完全相同有效效应时，缓存表只保留一个代表。大组按需重放全部组合；
//! 3. **Phase I（Farkas 定价）+ Phase II（对偶定价）**：
//!    - 若初始种子集不可行（例如高倍率品质模组跳过相邻品质，必须混插速度插件降品），
//!      自动切入 Phase I 取 Farkas 影子价格拉入可行混合列；
//!    - Phase II 从 HiGHS 提取行对偶。普通配方用标量检验数，有回流、动态热级或采矿时用完整展开，
//!      只把检验数 `< 0` 的组合实例化并通过 `HighsColumnGenMaster::add_flow` 热启动追加。

use std::collections::HashSet;
use std::time::Instant;

use metatorio_core::{DualVar, LocalActivity};
#[cfg(test)]
use metatorio_data::store::PrototypeStore;
use metatorio_production::column_gen::{HighsColumnGenMaster, MasterSolveState, Phase1State};
use metatorio_production::{BalanceModel, FailureReason, FlowSpec};
use metatorio_solver::{AIndexMap, IndexKey, LpSolver, matrix::Phase};

use crate::analysis::Budget;
use crate::analysis::metrics::Origin;
use crate::id::MechanicId;
use crate::solve::{ExpandedVarId, planning::PlanSource};

mod cone;
mod failure;
use failure::Failure;
mod limits;
mod pricing;
pub use pricing::{Algorithm, Decision, Expanded, Fast, Offer, Pricing, Proposal, Round, Scan};
mod transport;
use crate::universe::cargo::CargoRoutes;
use cone::{prune_single_factory_backward_cone, prune_universe_backward_cone};
use pricing::{PricingGroup, price_using, reserve_pricing_slots};

/// A unit-independent stopping test for the nonnegative Factorio objective.
/// With an exact restricted dual, omitted prices r_j >= -eps*c_j imply
/// sum(r_j*x_j) >= -eps*sum(c_j*x_j) for every feasible x >= 0. This bounds
/// *pricing* error only. It does not certify solver or expansion roundoff.
/// Using a lower bound on c_j is conservative. Shadow prices (including
/// budget prices) must never inflate this bound. Phase I and free routes
/// accept every negative quote, however small.
#[inline]
fn improvement_threshold(original_cost_lower_bound: f64) -> f64 {
    -1e-10 * original_cost_lower_bound.max(0.)
}

#[inline]
fn improves(rc: f64, original_cost_lower_bound: f64) -> bool {
    rc < improvement_threshold(original_cost_lower_bound)
}

/// 列生成求解过程的统计与性能指标。
#[derive(Debug, Clone, Default)]
pub struct ColumnGenStats {
    /// 恢复零负荷候选以保留降温转换时单独计数。
    pub conversion_witnesses: usize,
    pub planning_notices: Vec<String>,
    /// 初始放进 RMP 的种子候选数。
    pub seed_candidates: usize,
    /// 缓存组按效果去重后的候选数。重放组以未过滤的物理组合数计入上界。
    pub total_unique_candidates: usize,
    /// 原始全量枚举（去重前）的总候选数。
    pub raw_full_candidates: usize,
    /// 列生成过程中按需追加的新列数。
    pub added_columns: usize,
    /// Phase I 迭代轮数（初始种子可行时为 0）。
    pub phase1_rounds: usize,
    /// Phase II 迭代轮数。
    pub phase2_rounds: usize,
    /// 最终 RMP 的列数（含源/汇/转换流）。
    pub final_cols: usize,
    /// Nonzero entries of the full restricted master point, including purchases.
    pub nonzero_cols: usize,
    /// Physical candidates retained in that master, after reachability pruning.
    pub candidate_cols: usize,
    /// 最终 RMP 的约束行数。
    pub final_rows: usize,
    /// 种子与定价分组构造耗时（毫秒）。
    pub enumerate_ms: f64,
    /// HiGHS RMP 求解总耗时（毫秒）。
    pub master_solve_ms: f64,
    /// 定价（Pricing）扫描总耗时（毫秒）。
    pub pricing_ms: f64,
}

/// Repair is driven by admitted columns, not a fixed round count. Every
/// nonempty pricing batch must move at least one finite loadout or route
/// into the master for the first time. After a zero artificial objective,
/// allow Phase II to confirm feasibility once on this exact matrix.
fn repair_step<I: IndexKey, F: IndexKey>(
    master: &HighsColumnGenMaster<I, F>,
    stats: &mut ColumnGenStats,
    recovered_at: &mut Option<usize>,
) -> Result<Option<Phase1State<I>>, Failure<I>> {
    crate::solve::check_solve_cancelled().map_err(Failure::backend)?;
    if *recovered_at == Some(master.num_cols()) {
        return Err(Failure::unresolved(
            FailureReason::Incomplete,
            "同一主问题在 Phase I 恢复可行后仍被 Phase II 判为不可行，无法确认结果",
        ));
    }
    stats.phase1_rounds += 1;
    let start = Instant::now();
    let repair = master
        .solve_phase1()
        .map_err(|e| Failure::master("列生成 Phase I 求解失败", e))?;
    stats.master_solve_ms += start.elapsed().as_secs_f64() * 1000.;
    if repair.artificial_sum == 0. {
        *recovered_at = Some(master.num_cols());
        Ok(None)
    } else {
        Ok(Some(repair))
    }
}

/// 跨模组通用的物质节点键（剥离品质与流体温度区间），用于从外部源出发的前向深度分层。
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
enum MaterialKey {
    Item(String),
    Fluid(String),
    Entity(String),
}

fn material_key(var: &DualVar) -> Option<MaterialKey> {
    match var {
        DualVar::Item(id) => Some(MaterialKey::Item(id.id.clone())),
        DualVar::Fluid { name, .. } => Some(MaterialKey::Fluid(name.clone())),
        DualVar::Entity(id) => Some(MaterialKey::Entity(id.id.clone())),
        _ => None,
    }
}

/// 在压缩后的物质超图上执行前向源分层，返回每个可达节点从天然源出发的最短合成深度。
///
/// `transfer_edges` 为宇宙场景提供跨地点物品运送边（`Planet -> Space` 火箭发射与
/// `Space -> Planet` 轨道投送各计 1 跳；流体不参与跨星运输，保持地点局部性）。
fn compute_forward_depths<K>(
    roots: impl IntoIterator<Item = K>,
    raw_edges: Vec<(Vec<K>, Vec<K>)>,
    transfer_edges: &[(K, Vec<K>, bool, bool)],
) -> AIndexMap<K, usize>
where
    K: Eq + std::hash::Hash + Clone,
{
    let mut nodes: metatorio_solver::AIndexSet<K> = Default::default();
    let mut intern = |k: K| -> usize { nodes.insert_full(k).0 };

    let root_ids: Vec<usize> = roots.into_iter().map(&mut intern).collect();
    let mut edges: Vec<(Vec<usize>, Vec<usize>)> = Vec::with_capacity(raw_edges.len());
    for (ins, outs) in raw_edges {
        if outs.is_empty() {
            continue;
        }
        let in_ids: Vec<usize> = ins.into_iter().map(&mut intern).collect();
        let out_ids: Vec<usize> = outs.into_iter().map(&mut intern).collect();
        edges.push((in_ids, out_ids));
    }
    let transfers: Vec<(usize, Vec<usize>, bool, bool)> = transfer_edges
        .iter()
        .map(|(space, planets, can_export, can_drop)| {
            let s_id = intern(space.clone());
            let p_ids = planets.iter().cloned().map(&mut intern).collect();
            (s_id, p_ids, *can_export, *can_drop)
        })
        .collect();

    let mut depth = vec![usize::MAX; nodes.len()];
    for r in root_ids {
        depth[r] = 0;
    }

    loop {
        let mut changed = false;
        for (ins, outs) in &edges {
            let mut max_in = 0usize;
            let mut reachable = true;
            for &u in ins {
                let d = depth[u];
                if d == usize::MAX {
                    reachable = false;
                    break;
                }
                if d > max_in {
                    max_in = d;
                }
            }
            if !reachable {
                continue;
            }
            let cand = max_in + 1;
            for &w in outs {
                if cand < depth[w] {
                    depth[w] = cand;
                    changed = true;
                }
            }
        }
        for (space, planets, can_export, can_drop) in &transfers {
            if *can_export {
                let mut best = depth[*space];
                for &p in planets {
                    let cand = depth[p].saturating_add(1);
                    if cand < best {
                        best = cand;
                    }
                }
                if best < depth[*space] {
                    depth[*space] = best;
                    changed = true;
                }
            }
            if *can_drop && depth[*space] < usize::MAX {
                let cand = depth[*space].saturating_add(1);
                for &p in planets {
                    if cand < depth[p] {
                        depth[p] = cand;
                        changed = true;
                    }
                }
            }
        }
        if !changed {
            break;
        }
    }

    nodes
        .into_iter()
        .zip(depth)
        .filter(|&(_, d)| d < usize::MAX)
        .collect()
}

/// 纯图论回边与纯耗散空槽判据（零配方名/类别名依赖，适用于任意 Mod）：
/// 1. 在 `!strict_sink` 且不消耗目标流的前提下，净流没有任何受约束正产出（如自回收 `X -> 0.25 X`
///    净流为 `-0.75 X`，或任意销毁/粉碎配方）的空槽列，在初始种子中严格无益，延迟至定价组；
/// 2. 所有受约束正产出均为物质流，输入与产出均具有限前向深度，且所有产出深度严格浅于最大输入深度
///   （`max_out < max_in`），说明该配方是反馈回边（拆解/回收/反装桶/废料回用等），延迟至定价组。
fn is_back_edge_seed_flow<I, F>(
    coefficients: &metatorio_solver::Sparse<I>,
    unconstrained: &metatorio_solver::AIndexSet<I>,
    target_items: &metatorio_solver::AIndexSet<I>,
    strict_sink: bool,
    mut mat_depth: F,
) -> bool
where
    I: metatorio_solver::IndexKey,
    F: FnMut(&I) -> (bool, Option<usize>),
{
    let mut has_any_positive = false;
    let mut has_non_material_positive = false;
    let mut consumes_target = false;
    let mut mat_in_count = 0usize;
    let mut mat_out_count = 0usize;
    let mut max_in = 0usize;
    let mut max_out = 0usize;
    let mut any_in_inf = false;
    let mut any_out_inf = false;

    for (item, &coef) in coefficients {
        if coef == 0.0 || unconstrained.contains(item) {
            continue;
        }
        let (is_mat, depth) = mat_depth(item);
        if coef > 0.0 {
            has_any_positive = true;
            if is_mat {
                mat_out_count += 1;
                match depth {
                    Some(d) => max_out = max_out.max(d),
                    None => any_out_inf = true,
                }
            } else {
                has_non_material_positive = true;
            }
        } else {
            if target_items.contains(item) {
                consumes_target = true;
            }
            if is_mat {
                mat_in_count += 1;
                match depth {
                    Some(d) => max_in = max_in.max(d),
                    None => any_in_inf = true,
                }
            }
        }
    }

    if !has_any_positive && !strict_sink && !consumes_target {
        return true;
    }
    !has_non_material_positive
        && mat_in_count > 0
        && mat_out_count > 0
        && !any_in_inf
        && !any_out_inf
        && max_out < max_in
}

/// 单工厂前向分层回边延迟：将满足回边/纯耗散判据的空槽配方种子从 `seed_problem.flows` 移出，
/// 并在对应 `PricingGroup` 中将其空槽组合标记为 `added = false` 交由列生成按需拉入。
fn defer_single_factory_back_edges(
    seed_problem: &mut BalanceModel<DualVar, ExpandedVarId>,
    groups: &mut Vec<PricingGroup>,
    active_mechanics: &[LocalActivity],
    recipe_seed_links: &[(usize, usize)],
) {
    if !seed_problem.strict_source {
        groups.retain(|g| g.has_pending_combos());
        return;
    }

    let mut target_items: metatorio_solver::AIndexSet<DualVar> = Default::default();
    for target in &seed_problem.target {
        for (item, &coef) in &target.coefficients {
            if coef != 0.0 && !seed_problem.unconstrained.contains(item) {
                target_items.insert(item.clone());
            }
        }
    }

    let mut roots: Vec<MaterialKey> = seed_problem
        .sources
        .keys()
        .filter_map(material_key)
        .collect();
    // 农作物种植（Plant）在无外部种子源时形成自繁殖生物源，把其产出视为根以识别农产物回收回边。
    for (var_id, spec) in &seed_problem.flows {
        if let ExpandedVarId::Mechanic(mid) = var_id
            && active_mechanics
                .get(mid.0 as usize)
                .is_some_and(|m| m.kind() == crate::MechanicKind::Plant)
        {
            for (item, &coef) in &spec.coefficients {
                if coef > 0.0
                    && let Some(mk) = material_key(item)
                {
                    roots.push(mk);
                }
            }
        }
    }

    let mut seen_edges: HashSet<(Vec<MaterialKey>, Vec<MaterialKey>)> = HashSet::new();
    let mut raw_edges: Vec<(Vec<MaterialKey>, Vec<MaterialKey>)> = Vec::new();
    for spec in seed_problem.flows.values() {
        let mut ins = Vec::new();
        let mut outs = Vec::new();
        for (item, &coef) in &spec.coefficients {
            if coef == 0.0 || seed_problem.unconstrained.contains(item) {
                continue;
            }
            if let Some(mk) = material_key(item) {
                if coef < 0.0 {
                    if !ins.contains(&mk) {
                        ins.push(mk);
                    }
                } else if !outs.contains(&mk) {
                    outs.push(mk);
                }
            }
        }
        if !outs.is_empty() && seen_edges.insert((ins.clone(), outs.clone())) {
            raw_edges.push((ins, outs));
        }
    }

    let depths = compute_forward_depths(roots, raw_edges, &[]);
    let mut deferred_vars: HashSet<ExpandedVarId> = HashSet::new();
    for &(seed_idx, group_idx) in recipe_seed_links {
        let var_id = ExpandedVarId::Mechanic(MechanicId(seed_idx as u64));
        let should_defer = seed_problem.flows.get(&var_id).is_some_and(|spec| {
            is_back_edge_seed_flow(
                &spec.coefficients,
                &seed_problem.unconstrained,
                &target_items,
                seed_problem.strict_sink,
                |item| match material_key(item) {
                    Some(mk) => (true, depths.get(&mk).copied()),
                    None => (false, None),
                },
            )
        });
        if should_defer {
            deferred_vars.insert(var_id);
            groups[group_idx].defer_seed();
        }
    }
    let deferred = deferred_vars.len();
    if !deferred_vars.is_empty() {
        seed_problem.flows.retain(|k, _| !deferred_vars.contains(k));
    }
    groups.retain(|g| g.has_pending_combos());
    if std::env::var_os("METATORIO_CG_TRACE").is_some() {
        eprintln!(
            "[SINGLE-BACKEDGE] deferred={deferred}, remaining_flows={}, pending_groups={}",
            seed_problem.flows.len(),
            groups.len()
        );
    }
}

/// A selected support, its objective and search coverage, or an explanation
/// with the unsupplied resources in the same location domain.
pub type ColumnPlan<M, I> = Result<(Vec<M>, f64, ColumnGenStats), (String, Vec<I>)>;

const DIRECTIONAL_MODEL: &str = "燃料或火箭运力的净出口方向取决于混合目标，需使用完整定向模型";

/// The backend, saved budgets and providers must belong to the same
/// captured scope, even when a caller bypasses the automatic planner.
fn pricing_host(source: PlanSource<'_>) -> Result<&metatorio_games::Games, crate::RuntimeError> {
    let budgets = source.requested_budgets()?;
    let (snapshot, _) = source.inputs();
    if snapshot.selected.settings.solver != LpSolver::Highs {
        return Err(crate::RuntimeError::InvalidOperation(
            "列生成要求当前作用域使用 HiGHS",
        ));
    }
    limits::check(budgets).map_err(crate::RuntimeError::InvalidOperation)?;
    Ok(&snapshot.games)
}

/// Some requests (e.g. unpriced signed meters) require the complete model by
/// construction. This is a normal choice, reported in PlanMethod.
pub(crate) fn selected<'a>(
    source: PlanSource<'a>,
    notices: &mut Vec<String>,
) -> Result<Option<metatorio_games::Selected<'a, Pricing>>, crate::RuntimeError> {
    let games = match pricing_host(source) {
        Ok(games) => games,
        Err(crate::RuntimeError::InvalidOperation(reason)) => {
            notices.push(format!("此方案未使用列生成，{reason}。"));
            return Ok(None);
        }
        Err(e) => return Err(e),
    };
    let choice = games
        .optional::<Pricing>()
        .map_err(crate::RuntimeError::InvalidValue)?;
    if choice.is_none() {
        notices.push("未启用列定价，改用完整候选模型。".to_owned());
    }
    Ok(choice)
}

/// An explicit request is all-or-error. It never substitutes a backend,
/// revives disabled services, picks a built-in provider or switches models.
fn required<I>(source: PlanSource<'_>) -> Result<&dyn Algorithm, (String, Vec<I>)> {
    crate::solve::check_solve_cancelled().map_err(|e| (e.to_string(), Vec::new()))?;
    let games = pricing_host(source).map_err(|e| (e.to_string(), Vec::new()))?;
    crate::solve::planning::check_available(games).map_err(|e| (e, Vec::new()))?;
    games
        .select::<Pricing>(None)
        .map(|selected| selected.provider)
        .map_err(|e| (e, Vec::new()))
}

/// None requests the exact directional model. An unresolved export direction
/// is a disjunction, not infeasibility, and cannot be priced as one LP.
type ColumnAttempt<M, I> = Result<Option<(Vec<M>, f64, ColumnGenStats)>, Failure<I>>;

/// Only automatic planning may fall back. The same service, cancellation
/// and budget policy applies to a single site and to a transport network.
pub(crate) fn automatic<M, I>(
    attempt: ColumnAttempt<M, I>,
    budgets: &[Budget],
    notices: &mut Vec<String>,
    diagnostic: impl FnOnce(FailureReason, String, Vec<I>, Vec<I>) -> crate::Diagnostic,
) -> Result<Option<(Vec<M>, f64, ColumnGenStats)>, crate::RuntimeError> {
    crate::solve::check_solve_cancelled()?;
    match attempt {
        Ok(Some(solution)) => return Ok(Some(solution)),
        Ok(None) => notices.push(format!("列生成不适用，{DIRECTIONAL_MODEL}。")),
        Err(Failure::Pricing(e)) => return Err(crate::RuntimeError::InvalidValue(e)),
        Err(Failure::Unresolved { description, .. }) if !budgets.is_empty() => {
            let detail = description.lines().next().unwrap_or_default();
            notices.push(format!(
                "列生成阶段报告「{detail}」，改用完整候选模型复核预算。"
            ));
        }
        Err(Failure::Unresolved {
            reason,
            description,
        }) => {
            return Err(crate::RuntimeError::Diagnostic(Box::new(diagnostic(
                reason,
                description,
                Vec::new(),
                Vec::new(),
            ))));
        }
        Err(Failure::Model {
            reason,
            description,
            no_provider,
            no_consumer,
        }) => {
            return Err(crate::RuntimeError::Diagnostic(Box::new(diagnostic(
                reason,
                description,
                no_provider,
                no_consumer,
            ))));
        }
    }
    Ok(None)
}

fn columns_only<M, I>(
    result: ColumnAttempt<M, I>,
    notices: impl FnOnce(&[M]) -> Vec<String>,
) -> ColumnPlan<M, I> {
    let (rows, cost, mut stats) = result
        .map_err(|error| match error {
            Failure::Model {
                description,
                no_provider,
                ..
            } => (description, no_provider),
            Failure::Pricing(description) | Failure::Unresolved { description, .. } => {
                (description, Vec::new())
            }
        })?
        .ok_or_else(|| (DIRECTIONAL_MODEL.into(), Vec::new()))?;
    stats.planning_notices.extend(notices(&rows));
    crate::solve::check_solve_cancelled().map_err(|e| (e.to_string(), Vec::new()))?;
    Ok((rows, cost, stats))
}

/// Run the pinned factory's candidate and pricing providers with no fallback.
/// Seeds, delayed columns and verification share one physical objective;
/// caller-defined matrices belong in the generic solver's master API.
/// The returned additions are replayed together with retained enabled rows.
///
/// A seed-only builder could discount the seed and its replay, leaving
/// every delayed price undiscounted. Such a mixed LP cannot be submitted.
/// ```compile_fail,E0061
/// use metatorio_core::{Accessibility, Context, DualVar, LocalActivity};
/// use metatorio_data::store::PrototypeStore;
/// use metatorio_production::BalanceModel;
/// use metatorio_runtime::{ExpandedVarId, auto_plan::EnumerateOptions,
///     column_gen::solve_autoplan_column_gen, document::OrbitalTransportCosts};
/// fn mixed(store: &PrototypeStore, ctx: &Context<'_>, options: &EnumerateOptions,
///     costs: &OrbitalTransportCosts, access: &Accessibility,
///     build: impl Fn(&[LocalActivity]) -> BalanceModel<DualVar, ExpandedVarId>) {
///     let discount = |rows: &[LocalActivity]| {
///         let mut seed = build(rows);
///         for column in seed.flows.values_mut() { column.cost *= 0.25; }
///         seed
///     };
///     let _ = solve_autoplan_column_gen(store, ctx, options, costs, access, discount, &[], |_, _| {});
/// }
/// ```
pub fn solve_autoplan_column_gen(
    snapshot: &crate::solve::SolveSnapshot,
    on_solving: impl FnMut(usize, usize),
) -> ColumnPlan<LocalActivity, DualVar> {
    let pricing = required(PlanSource::Factory(snapshot))?;
    let plan = crate::solve::FactoryPlan::new(snapshot).map_err(|e| (e.to_string(), Vec::new()))?;
    columns_only(solve_factory_columns(&plan, pricing, on_solving), |rows| {
        snapshot.planning_notices(rows)
    })
}

pub(crate) fn solve_factory_columns(
    plan: &crate::solve::FactoryPlan<'_>,
    pricing: &dyn Algorithm,
    mut on_solving: impl FnMut(usize, usize),
) -> ColumnAttempt<LocalActivity, DualVar> {
    let snapshot = plan.snapshot;
    let store = snapshot.store.as_ref();
    let ctx = &plan.context();
    let costs = &snapshot.selected.settings.orbital_transport_costs;
    let doc = snapshot.frame();
    let budgets = &doc.budgets;
    let source = crate::auto_plan::candidates::Source::factory(
        snapshot,
        crate::analysis::metrics::MeasuredGrades::saved(budgets),
    )
    .map_err(|e| Failure::Pricing(e.to_string()))?;
    let price_emissions =
        crate::solve::combustion::emission_sites(budgets, &doc.targets, &doc.target_expressions)(
            None,
        );
    let retained = source.inputs.retained().to_vec();
    let t_enum = Instant::now();
    let pricing::SeedSet {
        unavailable,
        seeds: mut active_mechanics,
        mut groups,
        recipe_seed_links,
        raw_full_candidates,
        total_unique_candidates,
        coverage,
    } = pricing::enumerate_cached(
        store,
        ctx,
        &plan.options,
        snapshot.resolve_accessibility(),
        source,
        &mut pricing::EffectCache::default(),
        price_emissions,
    )
    .map_err(Failure::Pricing)?;
    if let Some(reason) = unavailable {
        return Err(Failure::unsupported(reason));
    }
    crate::solve::check_solve_cancelled().map_err(Failure::backend)?;
    let missing =
        crate::auto_plan::existing::additions(ctx, retained.iter().copied(), &active_mechanics);
    active_mechanics.extend(missing.into_iter().cloned());
    let enumerate_ms = t_enum.elapsed().as_secs_f64() * 1000.0;

    let columns = |rows: &[LocalActivity]| {
        let mut problem = plan.problem(rows);
        let routing = crate::solve::routing::candidates(store, rows, price_emissions, &mut problem)
            .map_err(Failure::invalid)?;
        Ok::<_, Failure<DualVar>>((problem, routing))
    };
    let (mut seed_problem, routing) = columns(&active_mechanics)?;
    if routing.ambiguous() {
        return Ok(None);
    }
    let conversions =
        crate::solve::support::ConversionSupport::collect(&seed_problem, &routing, |id| {
            id.mechanic().is_some()
        })
        .map_err(Failure::invalid)?;
    drop(routing);
    if budgets.is_empty() {
        defer_single_factory_back_edges(
            &mut seed_problem,
            &mut groups,
            &active_mechanics,
            &recipe_seed_links,
        );
    }
    let seed_candidates = seed_problem.flows.len();
    let (side_rows, group_rows) = limits::GroupRows::compile(
        budgets,
        &seed_problem,
        |id| {
            id.mechanic()
                .map(|i| {
                    active_mechanics
                        .get(i.0 as usize)
                        .map(Origin::Factory)
                        .ok_or_else(|| "种子列缺少配置".to_string())
                })
                .transpose()
        },
        groups.iter().map(|g| (None, g)),
    )
    .map_err(Failure::unsupported)?;
    let mut master = if side_rows.is_empty() {
        let useful_rows = prune_single_factory_backward_cone(&mut seed_problem, &mut groups, ctx);
        HighsColumnGenMaster::from_seed_with_useful_rows(&seed_problem, useful_rows)
    } else {
        HighsColumnGenMaster::from_seed_with_side_rows(&seed_problem, &side_rows)
    }
    .map_err(|e| Failure::assembly("初始化列生成主问题失败", e))?;
    drop(side_rows);
    crate::solve::check_solve_cancelled().map_err(Failure::backend)?;
    reserve_pricing_slots(groups.iter_mut());
    drop(seed_problem);
    master.use_primal_reoptimization();
    on_solving(master.num_cols(), master.num_rows());

    let mut stats = ColumnGenStats {
        planning_notices: coverage.plan_notices(!active_mechanics.is_empty() || !groups.is_empty()),
        seed_candidates,
        total_unique_candidates,
        raw_full_candidates,
        enumerate_ms,
        ..ColumnGenStats::default()
    };

    let price_factory = |groups: &[PricingGroup],
                         duals: &mut AIndexMap<DualVar, f64>,
                         side: &[f64],
                         phase: Phase|
     -> Result<Vec<(usize, usize, f64)>, Failure<DualVar>> {
        let objective = group_rows
            .objective(phase, side)
            .map_err(Failure::unsupported)?;
        let adjustments = group_rows.adjustments(side).map_err(Failure::backend)?;
        group_rows
            .with_local_prices(None, duals, side, |prices| {
                price_using(pricing, groups, ctx, costs, prices, objective, &adjustments)
            })
            .map_err(Failure::unsupported)?
            .map_err(Failure::Pricing)
    };

    let add_winners = |winners: Vec<(usize, usize, f64)>,
                       groups: &mut [PricingGroup],
                       active_mechanics: &mut Vec<LocalActivity>,
                       master: &mut HighsColumnGenMaster<DualVar, ExpandedVarId>,
                       quote: limits::Quote<'_, DualVar>|
     -> Result<usize, Failure<DualVar>> {
        let mut added = 0usize;
        for (g_idx, c_idx, _rc) in winners {
            let (mech, flow, cost) = groups[g_idx]
                .admit(c_idx, ctx, costs)
                .map_err(Failure::Pricing)?;
            let new_idx = active_mechanics.len() as u64;
            group_rows.append(
                master,
                ExpandedVarId::Mechanic(MechanicId(new_idx)),
                g_idx,
                Origin::Factory(&mech),
                FlowSpec {
                    coefficients: flow,
                    cost,
                    fixed: None,
                },
                &quote,
            )?;
            active_mechanics.push(mech);
            added += 1;
        }
        Ok(added)
    };

    // 1) 先试探 Phase II；仅在初始种子集不可行时启动 Phase I（Farkas 定价）
    let mut recovered_at = None;
    loop {
        crate::solve::check_solve_cancelled().map_err(Failure::backend)?;
        let t_solve = Instant::now();
        let state = master
            .solve_phase2_sparse()
            .map_err(|e| Failure::master("列生成 Phase II 求解失败", e))?;
        stats.master_solve_ms += t_solve.elapsed().as_secs_f64() * 1000.0;

        match state {
            MasterSolveState::Infeasible => {
                // 切入 Phase I 恢复可行性
                while let Some(mut p1) = repair_step(&master, &mut stats, &mut recovered_at)? {
                    let t_price = Instant::now();
                    let winners = price_factory(
                        &groups,
                        &mut p1.effective_duals,
                        &p1.side_duals,
                        Phase::Feasibility,
                    )?;
                    stats.pricing_ms += t_price.elapsed().as_secs_f64() * 1000.0;

                    if winners.is_empty() {
                        // Only the failure path needs physical directions.
                        // Release the RMP before replaying its active columns.
                        drop(master);
                        let mut gaps =
                            failure::Gaps::of(columns(&active_mechanics)?.0, &p1.effective_duals)?;
                        gaps.exclude_groups(ctx, &groups, std::convert::identity)?;
                        return Err(gaps.infeasible(&stats.planning_notices));
                    }
                    stats.added_columns += add_winners(
                        winners,
                        &mut groups,
                        &mut active_mechanics,
                        &mut master,
                        limits::Quote {
                            material: &p1.effective_duals,
                            side: &p1.side_duals,
                            phase: Phase::Feasibility,
                        },
                    )?;
                }
            }
            MasterSolveState::Unbounded => {
                return Err(Failure::model(
                    FailureReason::Unbounded,
                    "求解无界（成本可无限降低）",
                ));
            }
            MasterSolveState::Optimal {
                cost,
                primal_flows,
                mut effective_duals,
                num_cols,
                num_rows,
                side_duals,
                nonzero_cols,
            } => {
                recovered_at = None;
                stats.phase2_rounds += 1;
                stats.final_cols = num_cols;
                stats.nonzero_cols = nonzero_cols;
                stats.final_rows = num_rows;

                let t_price = Instant::now();
                let winners =
                    price_factory(&groups, &mut effective_duals, &side_duals, Phase::Cost)?;
                stats.pricing_ms += t_price.elapsed().as_secs_f64() * 1000.0;

                if winners.is_empty() {
                    let (mut used, witnesses) = conversions
                        .select(
                            &primal_flows,
                            |id| id.mechanic(),
                            |id| {
                                crate::solve::support::local_candidate(&active_mechanics, id)
                                    .cloned()
                            },
                        )
                        .map_err(Failure::backend)?;
                    let expected = crate::solve::support::Expected {
                        cost,
                        verify_support: true,
                    };
                    stats.candidate_cols = master
                        .flow_ids()
                        .filter(|id| id.mechanic().is_some())
                        .count();
                    let verified = crate::solve::support::factory(
                        store,
                        &mut used,
                        retained.iter().copied(),
                        witnesses.iter(),
                        budgets,
                        expected,
                        |rows| plan.problem(rows),
                    );
                    match verified {
                        Ok(count) => stats.conversion_witnesses = count,
                        // Preserve the complete restricted master. A change of
                        // units invalidates the certificate of the old basis:
                        // price again, including every delayed candidate.
                        Err(_) if master.refine_bound_scale() => continue,
                        Err(error) => return Err(Failure::backend(error)),
                    }
                    return Ok(Some((used, cost, stats)));
                }

                stats.added_columns += add_winners(
                    winners,
                    &mut groups,
                    &mut active_mechanics,
                    &mut master,
                    limits::Quote {
                        material: &effective_duals,
                        side: &side_duals,
                        phase: Phase::Cost,
                    },
                )?;
            }
        }
    }
}

struct LocationPricing {
    location: metatorio_core::Location,
    game: metatorio_core::GameState,
    groups: Vec<PricingGroup>,
    /// Start in the shared budget matrix, populated after any pruning.
    first_group: usize,
}

const MIN_ROUTE_BATCH: usize = 128;

/// Early Phase I duals are often degenerate. Admitting thousands of tied
/// offers at once can leave a much more expensive basis for Phase II.
/// Reserve separate batches for production and routes. Even a single tiny
/// offer survives when it is the only improvement. The caller marks only
/// selected columns, reprices the others and eventually removes both caps.
fn select_feasibility_columns(
    local: &mut Vec<(usize, usize, usize, f64)>,
    routes: &mut Vec<(metatorio_core::OrbitalCargoMechanic, f64)>,
    rows: usize,
) {
    let batch = (rows / 8).max(MIN_ROUTE_BATCH);
    if local.len() > batch {
        local.sort_by(|a, b| a.3.total_cmp(&b.3));
        local.truncate(batch);
        local.sort_unstable_by_key(|x| (x.0, x.1));
    }
    if routes.len() > batch {
        routes.sort_by(|a, b| a.1.total_cmp(&b.1));
        routes.truncate(batch);
    }
}

/// 优先改进当前解正在使用的配方链（先同品质、再同配方、最后其他），其次按归一化检验数排序。
/// 这里只决定本轮加入顺序。未选中的组合保留到下一轮重新定价。
fn select_local_columns<'a>(
    winners: &mut Vec<(usize, usize, usize, f64)>,
    batch_size: usize,
    locations: &[LocationPricing],
    used: impl Iterator<Item = &'a metatorio_core::LocatedMechanic>,
) {
    if winners.len() <= 2 * batch_size {
        return;
    }

    let mut exact_recipes = HashSet::new();
    let mut recipes = HashSet::new();
    let mut mines = HashSet::new();
    for mechanic in used {
        if let metatorio_core::LocatedMechanic::Local(local) = mechanic {
            let fields = local.mechanic.components();
            if let Some(recipe) = fields.recipe {
                exact_recipes.insert((
                    &local.location,
                    recipe.id.as_str(),
                    recipe.quality.as_str(),
                ));
                recipes.insert((&local.location, recipe.id.as_str()));
            }
            if let Some(resource) = fields.resource {
                mines.insert((&local.location, resource.as_str()));
            }
        }
    }
    let priority = |&(location, group, _, _): &(usize, usize, usize, f64)| -> u8 {
        let local = &locations[location];
        let fields = local.groups[group].template.components();
        if let Some(r) = fields.recipe {
            if exact_recipes.contains(&(&local.location, r.id.as_str(), r.quality.as_str())) {
                2
            } else if recipes.contains(&(&local.location, r.id.as_str())) {
                1
            } else {
                0
            }
        } else if fields
            .resource
            .is_some_and(|m| mines.contains(&(&local.location, m.as_str())))
        {
            2
        } else {
            0
        }
    };
    // 保留约 3/4 名额优先改进当前活跃生产链，同时预留 1/4 名额给全局归一化检验数最负的替代路线
    //（如高品质循环回收链或跨星球替代路线），避免替代路线长期被活跃链尾部微调饿死。
    let mut active = Vec::new();
    let mut other = Vec::new();
    for item in winners.drain(..) {
        if priority(&item) > 0 {
            active.push(item);
        } else {
            other.push(item);
        }
    }
    active.sort_by(|a, b| {
        priority(b)
            .cmp(&priority(a))
            .then_with(|| a.3.total_cmp(&b.3))
    });
    other.sort_by(|a, b| a.3.total_cmp(&b.3));

    let other_quota = (batch_size / 4).min(other.len());
    let active_quota = (batch_size - other_quota).min(active.len());
    let extra_other = (batch_size - active_quota - other_quota).min(other.len() - other_quota);
    winners.extend_from_slice(&active[..active_quota]);
    winners.extend_from_slice(&other[..other_quota + extra_other]);
    winners.sort_unstable_by_key(|&(location, group, _, _)| (location, group));
}

/// 宇宙工厂前向分层回边延迟（零配方名/类别名依赖，适用于任意 Mod）：
/// 在 `(Location, MaterialKey)` 超图上，结合 1 跳跨星物品运送边（火箭发射与轨道投送各计 1 跳，
/// 流体保持星球局部性），识别并延迟纯耗散空槽列与严格前向深度回边（拆解/回收/本地反装桶/废料回用等），
/// 同时天然保留跨星进口流体反装桶、天然源提取（如废料拆解）与催化循环。
fn defer_universe_back_edges(
    seed_problem: &mut BalanceModel<metatorio_core::LocatedDualVar, crate::universe::UniverseVarId>,
    loc_pricings: &mut [LocationPricing],
    active_entries: &[crate::document::UniverseMechanicEntry],
    var_to_mechanic: &std::collections::HashMap<crate::universe::UniverseVarId, MechanicId>,
    mechanic_to_group: &std::collections::HashMap<MechanicId, (usize, usize)>,
    transport_pool: &CargoRoutes,
) {
    use metatorio_core::{LocatedMechanic, Location};

    if !seed_problem.strict_source {
        for lp in loc_pricings.iter_mut() {
            lp.groups.retain(|g| g.has_pending_combos());
        }
        return;
    }

    let mut target_items: metatorio_solver::AIndexSet<metatorio_core::LocatedDualVar> =
        Default::default();
    for target in &seed_problem.target {
        for (item, &coef) in &target.coefficients {
            if coef != 0.0 && !seed_problem.unconstrained.contains(item) {
                target_items.insert(item.clone());
            }
        }
    }

    let mech_by_id: std::collections::HashMap<MechanicId, &LocatedMechanic> = active_entries
        .iter()
        .map(|entry| (entry.id, &entry.mechanic))
        .collect();

    let mut roots: Vec<(Location, MaterialKey)> = seed_problem
        .sources
        .keys()
        .filter_map(|located| material_key(&located.flow).map(|mk| (located.location.clone(), mk)))
        .collect();

    // 农作物种植（Plant）在无外部种子源时形成自繁殖生物源，把其产出视为对应星球的根。
    for (var_id, spec) in &seed_problem.flows {
        if let Some(mid) = var_to_mechanic.get(var_id)
            && let Some(LocatedMechanic::Local(local)) = mech_by_id.get(mid)
            && local.mechanic.kind() == crate::MechanicKind::Plant
        {
            for (located, &coef) in &spec.coefficients {
                if coef > 0.0
                    && let Some(mk) = material_key(&located.flow)
                {
                    roots.push((located.location.clone(), mk));
                }
            }
        }
    }

    let mut seen_edges: HashSet<(Vec<(Location, MaterialKey)>, Vec<(Location, MaterialKey)>)> =
        HashSet::new();
    let mut raw_edges: Vec<(Vec<(Location, MaterialKey)>, Vec<(Location, MaterialKey)>)> =
        Vec::new();
    let mut item_names: metatorio_solver::AIndexSet<String> = Default::default();
    for (_, mk) in &roots {
        if let MaterialKey::Item(name) = mk {
            item_names.insert(name.clone());
        }
    }
    for spec in seed_problem.flows.values() {
        let mut ins = Vec::new();
        let mut outs = Vec::new();
        for (located, &coef) in &spec.coefficients {
            if coef == 0.0 || seed_problem.unconstrained.contains(located) {
                continue;
            }
            if let Some(mk) = material_key(&located.flow) {
                if let MaterialKey::Item(name) = &mk {
                    item_names.insert(name.clone());
                }
                let node = (located.location.clone(), mk);
                if coef < 0.0 {
                    if !ins.contains(&node) {
                        ins.push(node);
                    }
                } else if !outs.contains(&node) {
                    outs.push(node);
                }
            }
        }
        if !outs.is_empty() && seen_edges.insert((ins.clone(), outs.clone())) {
            raw_edges.push((ins, outs));
        }
    }

    let transfer_edges: Vec<(
        (Location, MaterialKey),
        Vec<(Location, MaterialKey)>,
        bool,
        bool,
    )> = if transport_pool.planets.is_empty() {
        Vec::new()
    } else {
        item_names
            .into_iter()
            .filter_map(|name| {
                let can_export = transport_pool.can_export_item_name(&name);
                let can_drop = transport_pool.can_drop_item_name(&name);
                if !can_export && !can_drop {
                    return None;
                }
                let mk = MaterialKey::Item(name);
                let space_node = (Location::Space, mk.clone());
                let planet_nodes = transport_pool
                    .planets
                    .iter()
                    .map(|p| (p.clone(), mk.clone()))
                    .collect();
                Some((space_node, planet_nodes, can_export, can_drop))
            })
            .collect()
    };

    let depths = compute_forward_depths(roots, raw_edges, &transfer_edges);

    // 按 MechanicId 聚合候选变量，仅当该机制展开的所有变量均为回边时才退回定价组。
    let mut vars_by_mech: std::collections::HashMap<
        MechanicId,
        Vec<(crate::universe::UniverseVarId, bool)>,
    > = std::collections::HashMap::new();
    for (&var_id, spec) in &seed_problem.flows {
        let Some(&mid) = var_to_mechanic.get(&var_id) else {
            continue;
        };
        if !mechanic_to_group.contains_key(&mid) {
            continue;
        }
        let is_back = is_back_edge_seed_flow(
            &spec.coefficients,
            &seed_problem.unconstrained,
            &target_items,
            seed_problem.strict_sink,
            |located| match material_key(&located.flow) {
                Some(mk) => (true, depths.get(&(located.location.clone(), mk)).copied()),
                None => (false, None),
            },
        );
        vars_by_mech.entry(mid).or_default().push((var_id, is_back));
    }

    let mut deferred_vars: HashSet<crate::universe::UniverseVarId> = HashSet::new();
    for (mid, var_flags) in vars_by_mech {
        if var_flags.is_empty() || !var_flags.iter().all(|&(_, is_back)| is_back) {
            continue;
        }
        for (var_id, _) in var_flags {
            deferred_vars.insert(var_id);
        }
        if let Some(&(loc_idx, group_idx)) = mechanic_to_group.get(&mid) {
            loc_pricings[loc_idx].groups[group_idx].defer_seed();
        }
    }
    let deferred = deferred_vars.len();
    if !deferred_vars.is_empty() {
        seed_problem.flows.retain(|k, _| !deferred_vars.contains(k));
    }

    for lp in loc_pricings.iter_mut() {
        lp.groups.retain(|g| g.has_pending_combos());
    }

    if std::env::var_os("METATORIO_CG_TRACE").is_some() {
        let pending_groups: usize = loc_pricings.iter().map(|lp| lp.groups.len()).sum();
        eprintln!(
            "[UNIV-BACKEDGE] deferred={deferred}, remaining_flows={}, pending_groups={pending_groups}",
            seed_problem.flows.len()
        );
    }
}

// Rebuilding the sparse support with presolve can expose a flow that the
// larger master balanced only within its feasibility tolerance. Re-optimize
// over nearly zero reduced-cost alternatives, then verify the compact result.
fn verify_universe_support(
    inputs: &crate::universe::UniverseInputs<'_>,
    active: &[crate::document::UniverseMechanicEntry],
    mut selected: HashSet<MechanicId>,
    alternatives: impl Iterator<Item = MechanicId>,
    accept_cost: impl Fn(f64) -> bool,
) -> Result<Vec<metatorio_core::LocatedMechanic>, String> {
    use crate::universe::UniverseSolveStatus;
    let mut probe = inputs.plan_frame(Default::default());
    let mut solve_subset = |ids: &HashSet<MechanicId>| {
        probe.mechanics = active
            .iter()
            .filter(|e| ids.contains(&e.id))
            .cloned()
            .collect();
        let result = crate::universe::solve_universe_probe(inputs, &probe)?;
        match result.status {
            UniverseSolveStatus::Solved {
                cost, mechanics, ..
            } if cost.is_finite() && accept_cost(cost) => Ok(mechanics),
            // A gap in a replay subset is not a gap in the full catalogue.
            UniverseSolveStatus::NotSolved { description, .. } => {
                Err(format!("宇宙自动规划回写验证失败：{description}"))
            }
            _ => Err("宇宙自动规划回写成本偏离主问题".to_owned()),
        }
    };
    let mut repaired = false;
    let solution = match solve_subset(&selected) {
        Ok(solution) => solution,
        Err(initial_error) => {
            crate::solve::check_solve_cancelled().map_err(|e| e.to_string())?;
            let initial_count = selected.len();
            selected.extend(alternatives);
            if selected.len() == initial_count {
                return Err(initial_error);
            }
            repaired = true;
            solve_subset(&selected)?
        }
    };
    // A tiny master value can be real upstream production. Only remove
    // an exact zero in the replay and verify the smaller model again.
    let compact: HashSet<_> = solution
        .into_iter()
        .filter(|m| m.amount != 0.0)
        .map(|m| m.mechanic)
        .collect();
    if compact.len() < selected.len() {
        if let Err(error) = solve_subset(&compact) {
            crate::solve::check_solve_cancelled().map_err(|e| e.to_string())?;
            if repaired {
                return Err(error);
            }
            // The original support was verified; trimming it was optional.
            return Ok(active
                .iter()
                .filter(|e| selected.contains(&e.id))
                .map(|e| e.mechanic.clone())
                .collect());
        }
    }
    Ok(probe.mechanics.into_iter().map(|e| e.mechanic).collect())
}

/// Explicit column-generation run on the pinned game's own registry.
/// Reports an unavailable provider or unsupported budget without silently
/// changing the requested algorithm. The normal planner can choose a full LP.
pub fn solve_universe_autoplan_column_gen(
    snapshot: &crate::solve::UniverseSnapshot,
    on_solving: impl FnMut(usize, usize),
) -> ColumnPlan<metatorio_core::LocatedMechanic, metatorio_core::LocatedDualVar> {
    let pricing = required(PlanSource::Universe(snapshot))?;
    crate::solve::check_universe_plan(snapshot).map_err(|e| (e.to_string(), Vec::new()))?;
    let inputs = snapshot.universe_inputs();
    columns_only(
        plan_universe_selected(&inputs, pricing, on_solving),
        |rows| snapshot.planning_notices(rows),
    )
}

pub(crate) fn plan_universe_selected(
    inputs: &crate::universe::UniverseInputs<'_>,
    pricing: &dyn Algorithm,
    mut on_solving: impl FnMut(usize, usize),
) -> ColumnAttempt<metatorio_core::LocatedMechanic, metatorio_core::LocatedDualVar> {
    use crate::document::UniverseMechanicEntry;
    use crate::universe::UniverseVarId;
    use metatorio_core::{LocalLocatedMechanic, LocatedDualVar, LocatedMechanic, Location};

    let (store, effective, universe_doc, accessibility) = inputs.parts();
    let budgets = &universe_doc.budgets;
    crate::solve::check_solve_cancelled().map_err(Failure::backend)?;
    let t_enum = Instant::now();
    let emission_sites = crate::solve::combustion::emission_sites(
        budgets,
        &universe_doc.targets,
        &universe_doc.target_expressions,
    );
    let price_emissions = |site: &Location| emission_sites(Some(site));
    let mut sites = inputs
        .sites(crate::analysis::metrics::MeasuredGrades::saved(budgets))
        .map_err(|e| Failure::Pricing(e.to_string()))?;
    let locations = sites.locations();
    let lifts = inputs.lifts();
    let mut transport_pool = CargoRoutes::for_sites(inputs, &locations);
    transport_pool
        .check_prices(|cost| {
            if budgets.is_empty() {
                Ok(())
            } else {
                limits::check_price(cost)
            }
        })
        .map_err(Failure::unsupported)?;
    let mut entries: Vec<UniverseMechanicEntry> = Vec::new();
    let mut loc_pricings: Vec<LocationPricing> = Vec::with_capacity(locations.len());
    let mut mechanic_to_group: std::collections::HashMap<MechanicId, (usize, usize)> =
        std::collections::HashMap::new();
    let mut next_mechanic = 1u64;
    let mut cache = pricing::EffectCache::default();
    let mut raw_full_candidates = 0usize;
    let mut total_unique_candidates = 0usize;
    let mut coverage = crate::auto_plan::CandidateCoverage::default();

    for location in &locations {
        crate::solve::check_solve_cancelled().map_err(Failure::backend)?;
        let (game, options, local) = sites.at(location);

        // 宇宙工厂使用精简种子（仅无插件塔空槽），所有插件/插件塔组合与星际货运均延迟定价；
        // 随后基于纯图论前向深度分层将回边与纯耗散空槽列也退回定价组，保持前向骨架行集稳定。
        let pricing::SeedSet {
            unavailable,
            seeds,
            groups,
            recipe_seed_links,
            raw_full_candidates: loc_raw,
            total_unique_candidates: loc_unique,
            coverage: loc_search,
        } = {
            let ctx = lifts.context(store, &game);
            pricing::enumerate_cached(
                store,
                &ctx,
                options,
                accessibility,
                local,
                &mut cache,
                price_emissions(location),
            )
            .map_err(Failure::Pricing)?
        };
        crate::solve::check_solve_cancelled().map_err(Failure::backend)?;
        if let Some(reason) = unavailable {
            return Err(Failure::unsupported(reason));
        }
        raw_full_candidates = raw_full_candidates.saturating_add(loc_raw);
        total_unique_candidates = total_unique_candidates.saturating_add(loc_unique);
        coverage.merge(loc_search);

        let base_mechanic_id = next_mechanic;
        for mechanic in seeds {
            let id = MechanicId(next_mechanic);
            next_mechanic += 1;
            entries.push(UniverseMechanicEntry {
                id,
                enabled: true,
                mechanic: LocatedMechanic::Local(LocalLocatedMechanic {
                    location: location.clone(),
                    mechanic,
                }),
            });
        }

        if !groups.is_empty() {
            let loc_idx = loc_pricings.len();
            for (seed_idx, group_idx) in recipe_seed_links {
                mechanic_to_group.insert(
                    MechanicId(base_mechanic_id + seed_idx as u64),
                    (loc_idx, group_idx),
                );
            }
            loc_pricings.push(LocationPricing {
                location: location.clone(),
                game,
                groups,
                first_group: 0,
            });
        }
    }

    if effective.planning.preserve_existing_mechanics {
        let ctx = metatorio_core::Context::new(store, inputs.base());
        for mechanic in crate::auto_plan::existing::additional_located(&ctx, universe_doc, &entries)
        {
            if let LocatedMechanic::Cargo(cargo) = mechanic {
                transport_pool.remove(cargo);
            }
            let id = MechanicId(next_mechanic);
            next_mechanic += 1;
            entries.push(UniverseMechanicEntry {
                id,
                enabled: true,
                mechanic: mechanic.clone(),
            });
        }
    }

    let enumerate_ms = t_enum.elapsed().as_secs_f64() * 1000.0;

    let mut temp = inputs.plan_frame(entries.into());

    // The same implicit sites are needed for a diagnostic replay even when
    // all pending routes have subsequently been priced and removed.
    let cargo_sites = !transport_pool.is_empty();
    let columns = |document: &crate::solve::UniverseFrame, cargo: &CargoRoutes| {
        crate::universe::build_universe_problem(
            inputs,
            document,
            budgets.iter().map(|b| &b.metric),
            &crate::auto_plan::Enumeration::Physical,
            Some(crate::universe::RestrictedSites {
                planets: if cargo_sites { &cargo.planets } else { &[] },
                price_emissions: &price_emissions,
            }),
            None,
        )
        .map_err(Failure::invalid)
    };
    let (mut seed_problem, mut var_to_mechanic, mut next_var_id, routing) =
        columns(&temp, &transport_pool)?;
    if routing.ambiguous() {
        return Ok(None);
    }
    let conversions =
        crate::solve::support::ConversionSupport::collect(&seed_problem, &routing, |id| {
            var_to_mechanic.contains_key(id)
        })
        .map_err(Failure::invalid)?;
    drop(routing);
    let mut active_entries = temp.mechanics;

    // Material reachability says nothing about production required by an
    // independent lower bound (or a negative coefficient on an upper bound).
    if budgets.is_empty() {
        defer_universe_back_edges(
            &mut seed_problem,
            &mut loc_pricings,
            &active_entries,
            &var_to_mechanic,
            &mechanic_to_group,
            &transport_pool,
        );
    }
    let seed_candidates = seed_problem.flows.len();
    let before_groups: usize = loc_pricings.iter().map(|lp| lp.groups.len()).sum();
    let useful_rows = if budgets.is_empty() {
        prune_universe_backward_cone(
            &mut seed_problem,
            &mut loc_pricings,
            &mut transport_pool,
            store,
            lifts,
        )
    } else {
        let mut next = 0;
        for site in &mut loc_pricings {
            site.first_group = next;
            next += site.groups.len();
        }
        None
    };
    crate::solve::check_solve_cancelled().map_err(Failure::backend)?;
    reserve_pricing_slots(loc_pricings.iter_mut().flat_map(|lp| lp.groups.iter_mut()));
    if std::env::var_os("METATORIO_CG_TRACE").is_some() {
        let after_groups: usize = loc_pricings.iter().map(|lp| lp.groups.len()).sum();
        eprintln!(
            "[UNIV-CONE] flows: {} -> {}, groups: {} -> {}, useful_rows={}",
            seed_candidates,
            seed_problem.flows.len(),
            before_groups,
            after_groups,
            useful_rows.as_ref().map_or(0, |u| u.len())
        );
    }

    let (side_rows, group_rows) = limits::GroupRows::compile(
        budgets,
        &seed_problem,
        |var| {
            var_to_mechanic
                .get(var)
                .map(|id| {
                    let entry = active_entries
                        .get(id.0 as usize - 1)
                        .filter(|e| e.id == *id)
                        .ok_or_else(|| "宇宙种子列缺少配置".to_string())?;
                    Ok(Origin::Universe(&entry.mechanic))
                })
                .transpose()
        },
        loc_pricings
            .iter()
            .flat_map(|site| site.groups.iter().map(move |g| (Some(&site.location), g))),
    )
    .map_err(Failure::unsupported)?;
    let mut master = if side_rows.is_empty() {
        HighsColumnGenMaster::from_seed_with_useful_rows(&seed_problem, useful_rows)
    } else {
        HighsColumnGenMaster::from_seed_with_side_rows(&seed_problem, &side_rows)
    }
    .map_err(|e| Failure::assembly("初始化宇宙列生成主问题失败", e))?;
    drop(side_rows);
    drop(seed_problem);
    master.use_compact_phase_one();
    master.use_primal_reoptimization();
    on_solving(master.num_cols(), master.num_rows());

    let mut stats = ColumnGenStats {
        planning_notices: coverage.plan_notices(
            !active_entries.is_empty() || before_groups > 0 || !transport_pool.is_empty(),
        ),
        seed_candidates,
        total_unique_candidates,
        raw_full_candidates,
        enumerate_ms,
        ..ColumnGenStats::default()
    };

    // Throttle only the early, often degenerate batches. Deferred offers
    // stay eligible. Neither constant limits the number of pricing passes.
    const SMALL_FEASIBILITY_BATCHES: usize = 32;
    const SMALL_COST_BATCHES: usize = 48;

    let partition_duals = |duals: &AIndexMap<LocatedDualVar, f64>| -> std::collections::HashMap<Location, AIndexMap<DualVar, f64>> {
        let mut by_loc: std::collections::HashMap<Location, AIndexMap<DualVar, f64>> =
            std::collections::HashMap::new();
        for (located, &pi) in duals {
            if pi != 0.0 {
                by_loc
                    .entry(located.location.clone())
                    .or_default()
                    .insert(located.flow.clone(), pi);
            }
        }
        by_loc
    };

    let price_universe_local =
        |loc_pricings: &[LocationPricing],
         duals: &AIndexMap<LocatedDualVar, f64>,
         side_duals: &[f64],
         objective: limits::Objective|
         -> Result<Vec<(usize, usize, usize, f64)>, Failure<LocatedDualVar>> {
            let mut by_loc = partition_duals(duals);
            let adjustments = group_rows
                .adjustments(side_duals)
                .map_err(Failure::backend)?;
            let mut empty = AIndexMap::default();
            let mut winners = Vec::new();
            for (loc_idx, lp) in loc_pricings.iter().enumerate() {
                let local_prices = if adjustments.is_empty() {
                    &[][..]
                } else {
                    &adjustments[lp.first_group..lp.first_group + lp.groups.len()]
                };
                let local_duals = by_loc.get_mut(&lp.location).unwrap_or(&mut empty);
                let offers = group_rows
                    .with_local_prices(Some(&lp.location), local_duals, side_duals, |prices| {
                        // A load tariff or a machine minimum can pay for a
                        // site whose material rows have zero marginal value.
                        if objective.factor >= 0.
                            && prices.is_empty()
                            && local_prices.iter().all(|v| *v == 0.)
                        {
                            return Ok(Vec::new());
                        }
                        price_using(
                            pricing,
                            &lp.groups,
                            &lifts.context(store, &lp.game),
                            &effective.settings.orbital_transport_costs,
                            prices,
                            objective,
                            local_prices,
                        )
                    })
                    .map_err(Failure::unsupported)?
                    .map_err(Failure::Pricing)?;
                for (g_idx, c_idx, rc) in offers {
                    winners.push((loc_idx, g_idx, c_idx, rc));
                }
            }
            Ok(winners)
        };

    let add_local_winners =
        |winners: Vec<(usize, usize, usize, f64)>,
         quote: limits::Quote<'_, LocatedDualVar>,
         loc_pricings: &mut [LocationPricing],
         active_entries: &mut Vec<UniverseMechanicEntry>,
         var_to_mechanic: &mut std::collections::HashMap<UniverseVarId, MechanicId>,
         master: &mut HighsColumnGenMaster<LocatedDualVar, UniverseVarId>,
         next_mechanic: &mut u64,
         next_var_id: &mut u64|
         -> Result<usize, Failure<LocatedDualVar>> {
            let mut added = 0usize;
            for (loc_idx, g_idx, c_idx, _rc) in winners {
                let lp = &mut loc_pricings[loc_idx];
                let group = &mut lp.groups[g_idx];
                let ctx = lifts.context(store, &lp.game);
                let (mech, flow, cost) = group
                    .admit(c_idx, &ctx, &effective.settings.orbital_transport_costs)
                    .map_err(Failure::Pricing)?;
                let mech_id = MechanicId(*next_mechanic);
                *next_mechanic += 1;
                let mechanic = LocatedMechanic::Local(LocalLocatedMechanic {
                    location: lp.location.clone(),
                    mechanic: mech,
                });
                let var_id = UniverseVarId(*next_var_id);
                *next_var_id += 1;
                group_rows.append(
                    master,
                    var_id,
                    lp.first_group + g_idx,
                    Origin::Universe(&mechanic),
                    FlowSpec {
                        coefficients: crate::universe::locate_flow(&lp.location, flow),
                        cost,
                        fixed: None,
                    },
                    &quote,
                )?;
                active_entries.push(UniverseMechanicEntry {
                    id: mech_id,
                    enabled: true,
                    mechanic,
                });
                var_to_mechanic.insert(var_id, mech_id);
                added += 1;
            }
            Ok(added)
        };

    // Cargo exchanges items and rocket capacity only. Electricity to
    // create that capacity is on the local silo, never a second route charge.
    // The master projects any cost ceilings from the route's true cost.
    let transport_side = vec![0.; budgets.len()];
    let add_transport_winners =
        |transports: Vec<(metatorio_core::OrbitalCargoMechanic, f64)>,
         transport_pool: &mut CargoRoutes,
         active_entries: &mut Vec<UniverseMechanicEntry>,
         var_to_mechanic: &mut std::collections::HashMap<UniverseVarId, MechanicId>,
         master: &mut HighsColumnGenMaster<LocatedDualVar, UniverseVarId>,
         next_mechanic: &mut u64,
         next_var_id: &mut u64|
         -> Result<usize, Failure<LocatedDualVar>> {
            let mut added = 0usize;
            for (cargo, _) in transports {
                crate::solve::check_solve_cancelled().map_err(Failure::backend)?;
                let (flow, cost) = crate::universe::expand_model_cargo(
                    store,
                    &cargo,
                    &effective.settings.orbital_transport_costs,
                    lifts,
                )
                .map_err(Failure::invalid)?;
                if !transport_pool.remove(&cargo) {
                    return Err(Failure::Pricing(
                        "定价未完成：重复提交已进入主问题的航线".into(),
                    ));
                }
                let mech_id = MechanicId(*next_mechanic);
                *next_mechanic += 1;
                active_entries.push(UniverseMechanicEntry {
                    id: mech_id,
                    enabled: true,
                    mechanic: LocatedMechanic::Cargo(cargo),
                });
                let var_id = UniverseVarId(*next_var_id);
                *next_var_id += 1;
                var_to_mechanic.insert(var_id, mech_id);
                master
                    .add_flow_with_side_rows(var_id, flow, cost, &transport_side)
                    .map_err(|e| Failure::assembly("追加运输列失败", e))?;
                added += 1;
            }
            Ok(added)
        };

    let mut prev_cost: Option<f64> = None;
    let mut stagnant_rounds: usize = 0;

    let mut recovered_at = None;
    loop {
        crate::solve::check_solve_cancelled().map_err(Failure::backend)?;
        let t_solve = Instant::now();
        let state = master
            .solve_phase2_sparse()
            .map_err(|e| Failure::master("宇宙列生成 Phase II 求解失败", e))?;
        stats.master_solve_ms += t_solve.elapsed().as_secs_f64() * 1000.0;

        match state {
            MasterSolveState::Infeasible => {
                while let Some(p1) = repair_step(&master, &mut stats, &mut recovered_at)? {
                    let t_price = Instant::now();
                    let objective = group_rows
                        .objective(Phase::Feasibility, &p1.side_duals)
                        .map_err(Failure::unsupported)?;
                    let mut local_w = price_universe_local(
                        &loc_pricings,
                        &p1.effective_duals,
                        &p1.side_duals,
                        objective,
                    )?;
                    let mut routes = transport_pool
                        .price_candidates(&p1.effective_duals, objective)
                        .map_err(Failure::backend)?;
                    if stats.phase1_rounds <= SMALL_FEASIBILITY_BATCHES {
                        select_feasibility_columns(&mut local_w, &mut routes, master.num_rows());
                    }
                    stats.pricing_ms += t_price.elapsed().as_secs_f64() * 1000.0;

                    if local_w.is_empty() && routes.is_empty() {
                        drop(master);
                        drop(var_to_mechanic);
                        temp.mechanics = active_entries;
                        let problem = columns(&temp, &transport_pool)?.0;
                        let mut gaps = failure::Gaps::of(problem, &p1.effective_duals)?;
                        for site in &loc_pricings {
                            let ctx = lifts.context(store, &site.game);
                            gaps.exclude_groups(&ctx, &site.groups, |v| {
                                LocatedDualVar::new(site.location.clone(), v)
                            })?;
                        }
                        gaps.exclude_routes(&transport_pool, &p1.effective_duals)?;
                        return Err(gaps.infeasible(&stats.planning_notices));
                    }
                    let a1 = add_local_winners(
                        local_w,
                        limits::Quote {
                            material: &p1.effective_duals,
                            side: &p1.side_duals,
                            phase: Phase::Feasibility,
                        },
                        &mut loc_pricings,
                        &mut active_entries,
                        &mut var_to_mechanic,
                        &mut master,
                        &mut next_mechanic,
                        &mut next_var_id,
                    )?;
                    let a2 = add_transport_winners(
                        routes,
                        &mut transport_pool,
                        &mut active_entries,
                        &mut var_to_mechanic,
                        &mut master,
                        &mut next_mechanic,
                        &mut next_var_id,
                    )?;
                    stats.added_columns += a1 + a2;
                    if std::env::var_os("METATORIO_CG_TRACE").is_some() {
                        eprintln!(
                            "[UNIV-P1] round={} art={:.4} cols={} rows={} added_local={} added_trans={}",
                            stats.phase1_rounds,
                            p1.artificial_sum,
                            master.num_cols(),
                            master.num_rows(),
                            a1,
                            a2
                        );
                    }
                }
            }
            MasterSolveState::Unbounded => {
                return Err(Failure::model(
                    FailureReason::Unbounded,
                    "求解无界（成本可无限降低）",
                ));
            }
            MasterSolveState::Optimal {
                cost,
                primal_flows,
                effective_duals,
                num_cols,
                num_rows,
                side_duals,
                nonzero_cols,
            } => {
                recovered_at = None;
                stats.phase2_rounds += 1;
                stats.final_cols = num_cols;
                stats.nonzero_cols = nonzero_cols;
                stats.final_rows = num_rows;

                if let Some(prev) = prev_cost {
                    let rel_improve = (prev - cost) / prev.abs().max(1.0);
                    if rel_improve < 5e-4 {
                        stagnant_rounds += 1;
                    } else {
                        stagnant_rounds = 0;
                    }
                }
                prev_cost = Some(cost);

                let t_price = Instant::now();
                let objective = group_rows
                    .objective(Phase::Cost, &side_duals)
                    .map_err(Failure::unsupported)?;
                let mut local_w =
                    price_universe_local(&loc_pricings, &effective_duals, &side_duals, objective)?;
                let mut routes = transport_pool
                    .price_candidates(&effective_duals, objective)
                    .map_err(Failure::backend)?;
                // 按非零列数控制每批大小；若目标已停滞则迅速放宽批次，避免几十轮空转。
                let throttle = stats.phase2_rounds <= SMALL_COST_BATCHES && stagnant_rounds < 2;
                if throttle {
                    let batch_size = primal_flows.values().filter(|&&v| v > 0.0).count().max(64);
                    let used = primal_flows
                        .iter()
                        .filter(|&(_, &amount)| amount > 0.0)
                        .filter_map(|(var, _)| var_to_mechanic.get(var))
                        .map(|id| &active_entries[id.0 as usize - 1].mechanic);
                    select_local_columns(&mut local_w, batch_size, &loc_pricings, used);
                    let trans_batch = batch_size.max(MIN_ROUTE_BATCH);
                    if routes.len() > 2 * trans_batch {
                        routes.sort_by(|a, b| a.1.total_cmp(&b.1));
                        routes.truncate(trans_batch);
                    }
                }
                stats.pricing_ms += t_price.elapsed().as_secs_f64() * 1000.0;

                if local_w.is_empty() && routes.is_empty() {
                    stats.candidate_cols = master
                        .flow_ids()
                        .filter(|id| var_to_mechanic.contains_key(*id))
                        .count();
                    let (selected, witnesses) = conversions
                        .select(
                            &primal_flows,
                            |id| var_to_mechanic.get(id).copied(),
                            |id| {
                                crate::solve::support::located_candidate(&active_entries, id)
                                    .map(|row| (id, row))
                            },
                        )
                        .map_err(Failure::backend)?;
                    let selected: HashSet<_> = selected.into_iter().map(|(id, _)| id).collect();
                    // Retained rows and conversion witnesses can be
                    // structurally necessary even with an exact zero load.
                    if !witnesses.is_empty()
                        || (!universe_doc.strict_sink
                            && effective.planning.preserve_existing_mechanics
                            && universe_doc.mechanics.iter().any(|row| row.enabled))
                    {
                        let mut used = active_entries
                            .iter()
                            .filter(|e| selected.contains(&e.id))
                            .map(|e| e.mechanic.clone())
                            .collect::<Vec<_>>();
                        let verified = crate::solve::support::universe(
                            inputs,
                            &mut used,
                            witnesses.iter().map(|(_, row)| *row),
                            crate::solve::support::Expected {
                                cost,
                                verify_support: true,
                            },
                        );
                        match verified {
                            Ok(count) => {
                                stats.conversion_witnesses = count;
                                return Ok(Some((used, cost, stats)));
                            }
                            Err(_) if !universe_doc.strict_sink && master.refine_bound_scale() => {
                                prev_cost = None;
                                stagnant_rounds = 0;
                                continue;
                            }
                            Err(e) if !universe_doc.strict_sink => {
                                return Err(Failure::backend(e));
                            }
                            Err(_) => {
                                crate::solve::check_solve_cancelled().map_err(Failure::backend)?
                            }
                        }
                    }
                    let alternatives = master
                        .zero_reduced_cost_flows()
                        .iter()
                        .filter_map(|id| var_to_mechanic.get(id).copied());
                    let used = match verify_universe_support(
                        inputs,
                        &active_entries,
                        selected,
                        alternatives,
                        |probe| crate::solve::support::check_cost(probe, cost).is_ok(),
                    ) {
                        Ok(used) => used,
                        Err(_) if master.refine_bound_scale() => {
                            prev_cost = None;
                            stagnant_rounds = 0;
                            continue;
                        }
                        Err(error) => return Err(Failure::backend(error)),
                    };
                    return Ok(Some((used, cost, stats)));
                }

                let a1 = add_local_winners(
                    local_w,
                    limits::Quote {
                        material: &effective_duals,
                        side: &side_duals,
                        phase: Phase::Cost,
                    },
                    &mut loc_pricings,
                    &mut active_entries,
                    &mut var_to_mechanic,
                    &mut master,
                    &mut next_mechanic,
                    &mut next_var_id,
                )?;
                let a2 = add_transport_winners(
                    routes,
                    &mut transport_pool,
                    &mut active_entries,
                    &mut var_to_mechanic,
                    &mut master,
                    &mut next_mechanic,
                    &mut next_var_id,
                )?;
                stats.added_columns += a1 + a2;
                if std::env::var_os("METATORIO_CG_TRACE").is_some() {
                    eprintln!(
                        "[UNIV-CG] round={} cost={:.4} cols={} rows={} added_local={} added_trans={} solve_ms={:.1} price_ms={:.1}",
                        stats.phase2_rounds,
                        cost,
                        num_cols,
                        num_rows,
                        a1,
                        a2,
                        stats.master_solve_ms,
                        stats.pricing_ms
                    );
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use metatorio_core::{IdWithQuality, LocatedDualVar, Location};

    fn item_var(name: &str) -> DualVar {
        DualVar::Item(IdWithQuality::new(name, "normal"))
    }

    #[test]
    fn verified_outcomes_do_not_restart_a_budget_search() {
        let run = |failure| {
            let budget = Budget {
                metric: crate::analysis::Indicator::Machines,
                min: None,
                max: Some(1.),
                penalty: None,
            };
            let mut notes = Vec::new();
            let value = automatic::<(), DualVar>(
                Err(failure),
                &[budget],
                &mut notes,
                |why, message, _, _| {
                    let mut diagnostic = crate::Diagnostic::new("planning", message);
                    diagnostic.reason = Some(why);
                    diagnostic
                },
            );
            (value, notes)
        };
        // A ray of a feasible restricted master survives the addition
        // of nonnegative columns. There is no countervailing new row.
        let (result, notes) = run(Failure::model(FailureReason::Unbounded, "ray"));
        assert!(
            matches!(result,Err(crate::RuntimeError::Diagnostic(d)) if d.reason==Some(FailureReason::Unbounded))
        );
        assert!(notes.is_empty());
        // By contrast a backend reporting infeasibility for a partial
        // matrix is not a completed Phase I proof.
        let (result, notes) = run(Failure::master(
            "partial",
            metatorio_solver::Error::Infeasible,
        ));
        assert!(matches!(result, Ok(None)));
        assert_eq!(notes.len(), 1);
        let (result, notes) = run(Failure::invalid("invalid objective"));
        assert!(
            matches!(result,Err(crate::RuntimeError::Diagnostic(d)) if d.reason==Some(FailureReason::InvalidModel))
        );
        assert!(notes.is_empty());
    }

    #[test]
    fn recovery_cannot_cycle_on_an_unchanged_restricted_master() {
        let model = BalanceModel::<usize, usize>::new_simple(
            [(0, 1.)].into_iter().collect(),
            Default::default(),
        )
        .with_strict_source(true);
        let mut master = HighsColumnGenMaster::from_seed(&model).unwrap();
        let mut stats = ColumnGenStats::default();
        let mut recovered_at = None;
        assert!(
            repair_step(&master, &mut stats, &mut recovered_at)
                .unwrap()
                .is_some()
        );

        master
            .add_flow(0, [(0, 1.)].into_iter().collect(), 1.)
            .unwrap();
        assert!(
            repair_step(&master, &mut stats, &mut recovered_at)
                .unwrap()
                .is_none()
        );
        // A contradictory Phase II status must not start an endless
        // zero-artificial-sum retry on the exact same columns.
        assert!(matches!(
            repair_step(&master, &mut stats, &mut recovered_at),
            Err(Failure::Unresolved {
                reason: FailureReason::Incomplete,
                ..
            })
        ));
        assert_eq!(stats.phase1_rounds, 2);
    }

    #[test]
    fn feasibility_batches_defer_without_marking_or_starving_routes() {
        let route = metatorio_core::Transport::OrbitalDrop.at(
            &Location::planet("nauvis"),
            IdWithQuality::new("ore", "normal"),
        );
        let mut local = (0..130).map(|i| (0, i, 0, -1.)).collect::<Vec<_>>();
        local[0].3 = -1e-30;
        local[129].3 = -10.;
        let mut routes = vec![(route.clone(), -1e-30)];
        select_feasibility_columns(&mut local, &mut routes, 1000);
        // A stable tie is broken by enumeration order. Materialization
        // stays in (location, group) order, not price order.
        assert_eq!(
            local.iter().map(|x| x.1).collect::<Vec<_>>(),
            (1..128).chain([129]).collect::<Vec<_>>()
        );
        assert_eq!(routes.len(), 1);
        // Reprice deferred offers: there is no minimum improvement cutoff.
        local = vec![(0, 0, 0, -1e-30)];
        routes = vec![(route, -1.); 140];
        routes[139].1 = -4.;
        select_feasibility_columns(&mut local, &mut routes, 1000);
        assert_eq!(routes.len(), 128);
        assert_eq!(routes[0].1, -4.);
        assert_eq!(local, [(0, 0, 0, -1e-30)]);
    }

    #[test]
    fn strict_writeback_rechecks_missing_orbital_drop() {
        use crate::document::{
            LocatedTarget, ProjectDocument, UniverseDocument, UniverseMechanicEntry,
        };
        use metatorio_core::{LocatedMechanic, OrbitalCargoMechanic};
        let store = PrototypeStore::load(&serde_json::json!({
            "item":{"iron-chunk":{"type":"item","name":"iron-chunk","stack_size":50}},
            "asteroid-chunk":{"direct":{"minable":{"mining_time":1,"result":"iron-chunk"}}}
        }))
        .unwrap();
        let universe = UniverseDocument {
            targets: vec![LocatedTarget {
                flow: LocatedDualVar::new(Location::planet("nauvis"), item_var("iron-chunk")),
                amount: 1.0,
                ..Default::default()
            }],
            strict_source: true,
            strict_sink: true,
            ..Default::default()
        };
        let drop = LocatedMechanic::Cargo(OrbitalCargoMechanic {
            transport: metatorio_core::Transport::OrbitalDrop,
            location: Location::planet("nauvis"),
            item: IdWithQuality::new("iron-chunk", "normal"),
        });
        let active = [UniverseMechanicEntry {
            id: MechanicId(1),
            enabled: true,
            mechanic: drop.clone(),
        }];

        let project = ProjectDocument {
            id: crate::ProjectId(1),
            ..Default::default()
        };
        let runtime = crate::universe::tests::mount(&store, &project, &universe);
        let snapshot = runtime
            .universe_snapshot_inputs(project.id, universe.id)
            .unwrap();
        let inputs = snapshot.universe_inputs();
        let check = |alternative: Option<MechanicId>| {
            verify_universe_support(
                &inputs,
                &active,
                HashSet::new(),
                alternative.into_iter(),
                |cost| cost <= 100.0,
            )
        };
        assert!(check(None).is_err());
        assert_eq!(check(Some(MechanicId(1))).unwrap(), vec![drop]);
    }

    fn fluid_var(name: &str) -> DualVar {
        DualVar::Fluid {
            name: name.to_string(),
            temperature: [15.into(); 2],
        }
    }

    fn flow_from<I: metatorio_solver::IndexKey>(
        pairs: Vec<(I, f64)>,
    ) -> metatorio_solver::Sparse<I> {
        pairs.into_iter().collect()
    }

    #[test]
    fn forward_depth_keeps_source_extraction_and_defers_strict_back_edge() {
        let mk_scrap = MaterialKey::Item("raw-scrap".to_string());
        let mk_ore = MaterialKey::Item("rare-ore".to_string());
        let mk_gear = MaterialKey::Item("gear".to_string());
        let mk_plate = MaterialKey::Item("rare-plate".to_string());

        let depths = compute_forward_depths(
            vec![mk_scrap.clone()],
            vec![
                (
                    vec![mk_scrap.clone()],
                    vec![mk_ore.clone(), mk_gear.clone()],
                ),
                (vec![mk_ore.clone()], vec![mk_plate.clone()]),
                (vec![mk_plate.clone()], vec![mk_ore.clone()]),
            ],
            &[],
        );

        assert_eq!(depths.get(&mk_scrap), Some(&0));
        assert_eq!(depths.get(&mk_ore), Some(&1));
        assert_eq!(depths.get(&mk_gear), Some(&1));
        assert_eq!(depths.get(&mk_plate), Some(&2));

        let unconstrained: metatorio_solver::AIndexSet<DualVar> = Default::default();
        let target: metatorio_solver::AIndexSet<DualVar> =
            [item_var("rare-plate")].into_iter().collect();
        let lookup = |v: &DualVar| match material_key(v) {
            Some(mk) => (true, depths.get(&mk).copied()),
            None => (false, None),
        };

        // 源提取配方（类似废料拆解）：depth 0 -> depth 1，严格前向，保留在种子中。
        let extract = flow_from(vec![
            (item_var("raw-scrap"), -1.0),
            (item_var("rare-ore"), 0.05),
            (item_var("gear"), 0.2),
        ]);
        assert!(!is_back_edge_seed_flow(
            &extract,
            &unconstrained,
            &target,
            false,
            lookup
        ));

        // 多产物拆解/回收回边：depth 2 -> depth 1，max_out < max_in，延迟至定价组。
        let recycle = flow_from(vec![
            (item_var("rare-plate"), -1.0),
            (item_var("rare-ore"), 0.25),
        ]);
        assert!(is_back_edge_seed_flow(
            &recycle,
            &unconstrained,
            &target,
            false,
            lookup
        ));
    }

    #[test]
    fn dissipative_self_loop_respects_strict_sink_and_target() {
        let mk_x = MaterialKey::Item("widget".to_string());
        let depths = compute_forward_depths(vec![mk_x.clone()], vec![], &[]);
        let unconstrained: metatorio_solver::AIndexSet<DualVar> = Default::default();
        let empty_target: metatorio_solver::AIndexSet<DualVar> = Default::default();
        let x_target: metatorio_solver::AIndexSet<DualVar> =
            [item_var("widget")].into_iter().collect();
        let lookup = |v: &DualVar| match material_key(v) {
            Some(mk) => (true, depths.get(&mk).copied()),
            None => (false, None),
        };

        // 自回收（1 widget -> 0.25 widget）展开后净流为 -0.75 widget，无任何正产出。
        let self_recycle = flow_from(vec![
            (item_var("widget"), -0.75),
            (DualVar::Electricity, -100.0),
        ]);
        assert!(is_back_edge_seed_flow(
            &self_recycle,
            &unconstrained,
            &empty_target,
            false,
            lookup
        ));
        // strict_sink 模式下可能需要销毁副产物，不可延迟。
        assert!(!is_back_edge_seed_flow(
            &self_recycle,
            &unconstrained,
            &empty_target,
            true,
            lookup
        ));
        // 消耗目标流时保守保留。
        assert!(!is_back_edge_seed_flow(
            &self_recycle,
            &unconstrained,
            &x_target,
            false,
            lookup
        ));
    }

    #[test]
    fn catalytic_cycle_and_non_material_outputs_are_not_deferred() {
        let mk_a = MaterialKey::Item("cat-a".to_string());
        let mk_b = MaterialKey::Item("cat-b".to_string());
        let mk_raw = MaterialKey::Item("raw".to_string());
        let mk_fuel = MaterialKey::Item("processed-fuel".to_string());

        let depths = compute_forward_depths(
            vec![mk_raw.clone()],
            vec![
                (vec![mk_a.clone()], vec![mk_b.clone()]),
                (vec![mk_b.clone()], vec![mk_a.clone()]),
                (vec![mk_raw.clone()], vec![mk_fuel.clone()]),
            ],
            &[],
        );

        assert!(!depths.contains_key(&mk_a));
        assert!(!depths.contains_key(&mk_b));
        assert_eq!(depths.get(&mk_fuel), Some(&1));

        let unconstrained: metatorio_solver::AIndexSet<DualVar> = Default::default();
        let target: metatorio_solver::AIndexSet<DualVar> = Default::default();
        let lookup = |v: &DualVar| match material_key(v) {
            Some(mk) => (true, depths.get(&mk).copied()),
            None => (false, None),
        };

        // 不可达自催化循环（深度为 ∞）保守保留。
        let catalytic = flow_from(vec![(item_var("cat-a"), -1.0), (item_var("cat-b"), 1.0)]);
        assert!(!is_back_edge_seed_flow(
            &catalytic,
            &unconstrained,
            &target,
            false,
            lookup
        ));

        // 含非物质正产出（如发电/火箭运力）即便附带浅层物质副产物也不视作回边。
        let power_gen = flow_from(vec![
            (item_var("processed-fuel"), -1.0),
            (item_var("raw"), 0.1),
            (DualVar::Electricity, 1000.0),
        ]);
        assert!(!is_back_edge_seed_flow(
            &power_gen,
            &unconstrained,
            &target,
            false,
            lookup
        ));
    }

    #[test]
    fn universe_one_hop_item_transfer_distinguishes_local_vs_remote_unbarreling() {
        let aquilo = Location::planet("aquilo");
        let nauvis = Location::planet("nauvis");
        let mk_steel = MaterialKey::Item("steel-plate".to_string());
        let mk_barrel = MaterialKey::Item("cold-fluid-barrel".to_string());
        let mk_fluid = MaterialKey::Fluid("cold-fluid".to_string());

        let roots = vec![
            (aquilo.clone(), mk_steel.clone()),
            (aquilo.clone(), mk_fluid.clone()),
            (nauvis.clone(), mk_steel.clone()),
        ];
        let raw_edges = vec![
            // Aquilo 装桶与本地拆桶
            (
                vec![
                    (aquilo.clone(), mk_steel.clone()),
                    (aquilo.clone(), mk_fluid.clone()),
                ],
                vec![(aquilo.clone(), mk_barrel.clone())],
            ),
            (
                vec![(aquilo.clone(), mk_barrel.clone())],
                vec![
                    (aquilo.clone(), mk_steel.clone()),
                    (aquilo.clone(), mk_fluid.clone()),
                ],
            ),
            // Nauvis 拆桶（Nauvis 本地无 cold-fluid 源）
            (
                vec![(nauvis.clone(), mk_barrel.clone())],
                vec![
                    (nauvis.clone(), mk_steel.clone()),
                    (nauvis.clone(), mk_fluid.clone()),
                ],
            ),
        ];
        // 物品支持跨星 0 跳运送，流体不跨星运输。
        let transfers = vec![
            (
                (Location::Space, mk_barrel.clone()),
                vec![
                    (aquilo.clone(), mk_barrel.clone()),
                    (nauvis.clone(), mk_barrel.clone()),
                ],
                true,
                true,
            ),
            (
                (Location::Space, mk_steel.clone()),
                vec![
                    (aquilo.clone(), mk_steel.clone()),
                    (nauvis.clone(), mk_steel.clone()),
                ],
                true,
                true,
            ),
        ];

        let depths = compute_forward_depths(roots, raw_edges, &transfers);
        assert_eq!(depths.get(&(aquilo.clone(), mk_fluid.clone())), Some(&0));
        assert_eq!(depths.get(&(aquilo.clone(), mk_barrel.clone())), Some(&1));
        assert_eq!(depths.get(&(Location::Space, mk_barrel.clone())), Some(&2));
        assert_eq!(depths.get(&(nauvis.clone(), mk_barrel.clone())), Some(&3));
        assert_eq!(depths.get(&(nauvis.clone(), mk_fluid.clone())), Some(&4));

        let unconstrained: metatorio_solver::AIndexSet<LocatedDualVar> = Default::default();
        let target: metatorio_solver::AIndexSet<LocatedDualVar> = Default::default();
        let lookup = |located: &LocatedDualVar| match material_key(&located.flow) {
            Some(mk) => (true, depths.get(&(located.location.clone(), mk)).copied()),
            None => (false, None),
        };

        // Aquilo 本地拆桶：depth 1 -> depth 0，纯回边，应延迟。
        let local_unbarrel = flow_from(vec![
            (
                LocatedDualVar::new(aquilo.clone(), item_var("cold-fluid-barrel")),
                -1.0,
            ),
            (
                LocatedDualVar::new(aquilo.clone(), item_var("steel-plate")),
                1.0,
            ),
            (
                LocatedDualVar::new(aquilo.clone(), fluid_var("cold-fluid")),
                50.0,
            ),
        ]);
        assert!(is_back_edge_seed_flow(
            &local_unbarrel,
            &unconstrained,
            &target,
            false,
            lookup
        ));

        // Nauvis 跨星进口拆桶：depth 1 -> max(0, 2) = 2，前向供液边，应保留在种子中。
        let remote_unbarrel = flow_from(vec![
            (
                LocatedDualVar::new(nauvis.clone(), item_var("cold-fluid-barrel")),
                -1.0,
            ),
            (
                LocatedDualVar::new(nauvis.clone(), item_var("steel-plate")),
                1.0,
            ),
            (
                LocatedDualVar::new(nauvis.clone(), fluid_var("cold-fluid")),
                50.0,
            ),
        ]);
        assert!(!is_back_edge_seed_flow(
            &remote_unbarrel,
            &unconstrained,
            &target,
            false,
            lookup
        ));
    }

    #[test]
    fn pricing_error_is_bounded_by_cost_even_with_large_offsetting_duals() {
        assert!(super::improves(-1e-30, 0.));
        assert!(super::improves(-1e-18, 1e-10));
        assert!(super::improves(-1., 1.));
        assert!(!super::improves(-f64::EPSILON, 1.));
        assert!(!super::improves(0., 0.));
    }
}
