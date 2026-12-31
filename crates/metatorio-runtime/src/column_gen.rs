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

use crate::flow::FlowKey;
use crate::solve::stocks::{Lookup, Stock, StockBook};
use std::collections::HashSet;
use std::time::Instant;

use metatorio_core::{DualVar, LocalActivity};
#[cfg(test)]
use metatorio_data::store::PrototypeStore;
use metatorio_production::column_gen::{HighsColumnGenMaster, PriceRound, PricingState};
use metatorio_production::{BalanceModel, FailureReason, FlowSpec};
use metatorio_solver::{
    AIndexMap, IndexKey, LpSolver,
    master::{Coverage, DriveError},
    matrix::Phase,
};

use crate::analysis::Budget;
use crate::analysis::PlanEntry;
use crate::id::MechanicId;
use crate::solve::{ExpandedVarId, ProductionFrame, ScopeSnapshot};

mod cone;
mod failure;
use failure::Failure;
mod limits;
mod pricing;
pub use pricing::{Algorithm, Decision, Expanded, Fast, Offer, Pricing, Proposal, Round, Scan};
mod seeds;
mod transport;
use crate::universe::cargo::CargoRoutes;
use cone::{prune_single_factory_backward_cone, prune_universe_backward_cone};
use pricing::{PricingGroup, reserve_pricing_slots};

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

impl<I> From<DriveError> for Failure<I> {
    fn from(error: DriveError) -> Self {
        match error {
            DriveError::Incomplete(reason) => {
                Self::unresolved(FailureReason::Incomplete, format!("列生成未完成：{reason}"))
            }
            DriveError::Solver(Phase::Cost, metatorio_solver::Error::Unbounded) => {
                Self::model(FailureReason::Unbounded, "求解无界（成本可无限降低）")
            }
            DriveError::Solver(Phase::Cost, error) => {
                Self::master("列生成 Phase II 求解失败", error)
            }
            DriveError::Solver(Phase::Feasibility, error) => {
                Self::master("列生成 Phase I 求解失败", error)
            }
        }
    }
}

/// Only a failed master needs a diagnostic in the authored vocabulary.
fn expose_prices<K: FlowKey>(
    stocks: &StockBook,
    prices: &AIndexMap<Stock, f64>,
) -> AIndexMap<K, f64> {
    prices
        .iter()
        .map(|(port, &price)| (stocks.expose(port), price))
        .collect()
}

// A change of units starts a new search on the same admitted columns. Record
// both searches, including zero-violation repairs that have no prices to quote.
fn price_all<I: FlowKey, F: IndexKey>(
    master: &mut HighsColumnGenMaster<Stock, F>,
    stats: &mut ColumnGenStats,
    mut price: impl FnMut(
        &mut HighsColumnGenMaster<Stock, F>,
        &PriceRound<Stock, F>,
        &mut ColumnGenStats,
    ) -> Result<Coverage, Failure<I>>,
) -> Result<PriceRound<Stock, F>, Failure<I>> {
    master.generate_sparse(|master, round, progress| {
        stats.master_solve_ms += progress.solve_time.as_secs_f64() * 1000.;
        stats.phase1_rounds += usize::from(progress.repaired);
        let before = master.num_cols();
        if let PricingState::Cost { nonzero_cols, .. } = &round.state {
            stats.phase2_rounds += 1;
            stats.final_cols = before;
            stats.nonzero_cols = *nonzero_cols;
            stats.final_rows = master.num_rows();
        }
        let coverage = price(master, round, stats)?;
        stats.added_columns += master.num_cols() - before;
        Ok(coverage)
    })
}

/// Selected support and its objective. Explicit and automatic searches
/// publish the same structured input errors and both directions of a gap.
pub type ColumnPlan<M> = Result<(Vec<M>, f64, ColumnGenStats), crate::RuntimeError>;

const DIRECTIONAL_MODEL: &str = "燃料或火箭运力的净出口方向取决于混合目标，需使用完整定向模型";

impl<I, S, M, F> ScopeSnapshot<ProductionFrame<I, S, crate::MechanicEntry<M>, F>> {
    /// The backend, saved budgets and providers must belong to the same
    /// captured scope, even when a caller bypasses the automatic planner.
    fn pricing_host(&self) -> Result<&metatorio_games::Games, crate::RuntimeError> {
        if self.selected.settings.solver != LpSolver::Highs {
            return Err(crate::RuntimeError::InvalidOperation(
                "列生成要求当前作用域使用 HiGHS",
            ));
        }
        limits::check(&self.frame().budgets).map_err(crate::RuntimeError::InvalidOperation)?;
        Ok(&self.games)
    }

    /// Some requests (e.g. unpriced signed meters) require the complete model by
    /// construction. This is a normal choice, reported in PlanMethod.
    pub(crate) fn selected_pricing(
        &self,
        notices: &mut Vec<String>,
    ) -> Result<Option<metatorio_games::Selected<'_, Pricing>>, crate::RuntimeError> {
        let games = match self.pricing_host() {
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
    fn required_pricing(&self) -> Result<&dyn Algorithm, crate::RuntimeError>
    where
        F: crate::flow::FlowKey,
        I: Copy + Into<crate::analysis::AnalysisScope>,
        for<'a> crate::state::read::ReadRow<'a>: From<&'a crate::MechanicEntry<M>>,
    {
        crate::solve::check_solve_cancelled()?;
        self.check_automatic()?;
        let games = self.pricing_host()?;
        crate::solve::planning::check_available(games)
            .map_err(crate::RuntimeError::InvalidValue)?;
        games
            .select::<Pricing>(None)
            .map(|selected| selected.provider)
            .map_err(crate::RuntimeError::InvalidValue)
    }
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
        Err(Failure::Unresolved { description, .. }) if !budgets.is_empty() => {
            let detail = description.lines().next().unwrap_or_default();
            notices.push(format!(
                "列生成阶段报告「{detail}」，改用完整候选模型复核预算。"
            ));
        }
        Err(error) => return Err(error.into_error(diagnostic)),
    }
    Ok(None)
}

fn columns_only<M, I>(
    result: ColumnAttempt<M, I>,
    diagnostic: impl FnOnce(FailureReason, String, Vec<I>, Vec<I>) -> crate::Diagnostic,
    notices: impl FnOnce(&[M]) -> Vec<String>,
) -> ColumnPlan<M> {
    crate::solve::check_solve_cancelled()?;
    let (rows, cost, mut stats) = result
        .and_then(|selected| {
            selected
                .ok_or_else(|| Failure::model(FailureReason::UnsupportedModel, DIRECTIONAL_MODEL))
        })
        .map_err(|error| error.into_error(diagnostic))?;
    stats.planning_notices.extend(notices(&rows));
    crate::solve::check_solve_cancelled()?;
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
) -> ColumnPlan<LocalActivity> {
    let pricing = snapshot.required_pricing()?;
    let plan = crate::solve::FactoryPlan::new(snapshot)?;
    columns_only(
        solve_factory_columns(&plan, pricing, on_solving),
        crate::solve::factory_failure(snapshot),
        |rows| snapshot.planning_notices(rows),
    )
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
    )?;
    let price_emissions =
        crate::solve::combustion::emission_sites(budgets, &doc.targets, &doc.target_expressions)(
            None,
        );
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
        pricing::Site {
            budgets,
            location: None,
            price_emissions,
        },
    )
    .map_err(Failure::pricing)?;
    if let Some(reason) = unavailable {
        return Err(Failure::unsupported(reason));
    }
    crate::solve::check_solve_cancelled()?;
    if snapshot.selected.planning.preserve_existing_mechanics {
        crate::solve::include_existing_candidates(ctx, &mut active_mechanics, doc);
    }
    let enumerate_ms = t_enum.elapsed().as_secs_f64() * 1000.0;

    let columns = |rows: &[LocalActivity]| {
        plan.candidates(
            rows,
            &crate::auto_plan::Enumeration::Physical,
            price_emissions,
        )
    };
    let (mut seed_problem, routing) = columns(&active_mechanics)?;
    if routing.ambiguous() {
        return Ok(None);
    }
    let conversions =
        crate::solve::support::ConversionSupport::collect(&seed_problem, &routing.vent)
            .map_err(Failure::invalid)?;
    let mut stocks = routing.stocks;
    if budgets.is_empty() {
        seeds::factory(
            &mut seed_problem,
            &mut groups,
            &active_mechanics,
            &recipe_seed_links,
        );
    }
    let seed_candidates = seed_problem.flows.len();
    let useful_rows = if budgets.is_empty() {
        prune_single_factory_backward_cone(&mut seed_problem, &mut groups, ctx)
    } else {
        None
    };
    let useful_rows = useful_rows
        .map(|keys| {
            keys.iter()
                .map(|k| stocks.stock(k))
                .collect::<Result<_, _>>()
        })
        .transpose()?;
    let seed_problem = stocks.freeze(seed_problem)?;
    let (side_rows, group_rows) = limits::GroupRows::compile(
        &stocks,
        budgets,
        &seed_problem,
        |id| {
            id.mechanic()
                .map(|i| {
                    active_mechanics
                        .get(i.0 as usize)
                        .map(PlanEntry::candidate)
                        .ok_or_else(|| "种子列缺少配置".to_string())
                })
                .transpose()
        },
        groups.iter().map(|g| (None, g)),
    )
    .map_err(Failure::unsupported)?;
    let mut master = if side_rows.is_empty() {
        HighsColumnGenMaster::from_seed_with_useful_rows(&seed_problem, useful_rows)
    } else {
        HighsColumnGenMaster::from_seed_with_side_rows(&seed_problem, &side_rows)
    }
    .map_err(|e| Failure::assembly("初始化列生成主问题失败", e))?;
    drop(side_rows);
    crate::solve::check_solve_cancelled()?;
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

    loop {
        let result = price_all::<DualVar, _>(&mut master, &mut stats, |master, round, stats| {
            let start = Instant::now();
            let quote = group_rows.quote(round, pricing, costs)?;
            let winners = quote.price_site(
                None,
                round
                    .material
                    .iter()
                    .filter(|(_, v)| **v != 0.)
                    .map(|(k, &pi)| (stocks.read(k).flow.clone(), pi))
                    .collect(),
                0,
                &groups,
                ctx,
            )?;
            stats.pricing_ms += start.elapsed().as_secs_f64() * 1000.;
            if winners.is_empty() {
                return Ok(Coverage::NoImprovement);
            }
            for (g_idx, c_idx, _rc) in winners {
                let (mech, flow, cost) = groups[g_idx]
                    .admit(c_idx, ctx, costs)
                    .map_err(Failure::pricing)?;
                let new_idx = active_mechanics.len() as u64;
                quote.append(
                    &mut stocks,
                    master,
                    ExpandedVarId::Mechanic(MechanicId(new_idx)),
                    g_idx,
                    mech.candidate(),
                    FlowSpec::variable(flow, cost),
                )?;
                active_mechanics.push(mech);
            }
            Ok(Coverage::Pending)
        })?;
        let PricingState::Cost {
            cost,
            primal: primal_flows,
            ..
        } = result.state
        else {
            // Only the failure path needs physical directions. Release the
            // restricted master before replaying its active columns.
            drop(master);
            let material = expose_prices(&stocks, &result.material);
            let mut gaps = failure::Gaps::of(columns(&active_mechanics)?.0, &material)?;
            gaps.exclude_groups(ctx, &groups, std::convert::identity)?;
            return Err(gaps.infeasible(&stats.planning_notices));
        };
        let (mut used, witnesses) = conversions
            .select(&primal_flows, |id| {
                crate::solve::support::local_candidate(&active_mechanics, id).cloned()
            })
            .map_err(Failure::backend)?;
        let expected = crate::solve::support::Expected {
            cost,
            verify_support: true,
        };
        stats.candidate_cols = master
            .flow_ids()
            .filter(|id| id.mechanic().is_some())
            .count();
        let verified = crate::solve::support::factory(plan, &mut used, witnesses.iter(), expected);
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
}

struct LocationPricing<'s> {
    location: metatorio_core::Location,
    game: metatorio_core::GameState,
    groups: Vec<PricingGroup<'s>>,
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

// Rebuilding the sparse support with presolve can expose a flow that the
// larger master balanced only within its feasibility tolerance. Re-optimize
// over nearly zero reduced-cost alternatives, then verify the compact result.
fn verify_universe_support(
    inputs: &crate::universe::UniverseInputs<'_>,
    active: &[crate::document::UniverseMechanicEntry],
    mut selected: HashSet<MechanicId>,
    alternatives: impl Iterator<Item = MechanicId>,
    accept_cost: impl Fn(f64) -> bool,
) -> Result<Vec<metatorio_core::LocatedMechanic>, crate::RuntimeError> {
    use crate::SolveStatus;
    let mut probe = inputs.plan_frame(Default::default());
    let mut solve_subset = |ids: &HashSet<MechanicId>| {
        probe.mechanics = active
            .iter()
            .filter(|e| ids.contains(&e.id))
            .cloned()
            .collect();
        let result = crate::universe::solve_universe_probe(inputs, &probe)?;
        match result.status {
            SolveStatus::Solved {
                cost, mechanics, ..
            } if cost.is_finite() && accept_cost(cost) => Ok(mechanics),
            // A gap in a replay subset is not a gap in the full catalogue.
            SolveStatus::NotSolved { description, .. } => Err(crate::RuntimeError::InvalidValue(
                format!("宇宙自动规划回写验证失败：{description}"),
            )),
            _ => Err(crate::RuntimeError::InvalidValue(
                "宇宙自动规划回写成本偏离主问题".to_owned(),
            )),
        }
    };
    let mut repaired = false;
    let solution = match solve_subset(&selected) {
        Ok(solution) => solution,
        Err(initial_error) => {
            crate::solve::check_solve_cancelled()?;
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
            crate::solve::check_solve_cancelled()?;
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
) -> ColumnPlan<metatorio_core::LocatedMechanic> {
    let pricing = snapshot.required_pricing()?;
    let inputs = snapshot.universe_inputs();
    columns_only(
        plan_universe_selected(&inputs, pricing, on_solving),
        crate::solve::universe_failure,
        |rows| snapshot.planning_notices(rows),
    )
}

pub(crate) fn plan_universe_selected(
    inputs: &crate::universe::UniverseInputs<'_>,
    pricing: &dyn Algorithm,
    mut on_solving: impl FnMut(usize, usize),
) -> ColumnAttempt<metatorio_core::LocatedMechanic, metatorio_core::LocatedDualVar> {
    use crate::document::UniverseMechanicEntry;
    use metatorio_core::{LocalLocatedMechanic, LocatedDualVar, LocatedMechanic, Location};

    let (store, effective, universe_doc, accessibility) = inputs.parts();
    let budgets = &universe_doc.budgets;
    crate::solve::check_solve_cancelled()?;
    let t_enum = Instant::now();
    let emission_sites = crate::solve::combustion::emission_sites(
        budgets,
        &universe_doc.targets,
        &universe_doc.target_expressions,
    );
    let price_emissions = |site: &Location| emission_sites(Some(site));
    let mut sites = inputs.sites(crate::analysis::metrics::MeasuredGrades::saved(budgets))?;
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
    let mut seed_links = Vec::new();
    let mut next_mechanic = 1u64;
    let mut cache = pricing::EffectCache::default();
    let mut raw_full_candidates = 0usize;
    let mut total_unique_candidates = 0usize;
    let mut coverage = crate::auto_plan::CandidateCoverage::default();

    for location in &locations {
        crate::solve::check_solve_cancelled()?;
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
                pricing::Site {
                    budgets,
                    location: Some(location),
                    price_emissions: price_emissions(location),
                },
            )
            .map_err(Failure::pricing)?
        };
        crate::solve::check_solve_cancelled()?;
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
            if budgets.is_empty() {
                seed_links.extend(recipe_seed_links.into_iter().map(|(seed, group)| {
                    (MechanicId(base_mechanic_id + seed as u64), (loc_idx, group))
                }));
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
            if let LocatedMechanic::Cargo(cargo) = &mechanic {
                transport_pool.remove(cargo);
            }
            let id = MechanicId(next_mechanic);
            next_mechanic += 1;
            entries.push(UniverseMechanicEntry {
                id,
                enabled: true,
                mechanic,
            });
        }
    }

    let enumerate_ms = t_enum.elapsed().as_secs_f64() * 1000.0;

    let mut temp = inputs.plan_frame(entries.into());

    // The same implicit sites are needed for a diagnostic replay even when
    // all pending routes have subsequently been priced and removed.
    let cargo_sites = if transport_pool.is_empty() {
        Vec::new()
    } else {
        transport_pool.stops.keys().cloned().collect()
    };
    let columns = |document: &crate::solve::UniverseFrame| {
        crate::universe::build_universe_problem(
            inputs,
            document,
            budgets.iter().map(|b| &b.metric),
            &crate::auto_plan::Enumeration::Physical,
            Some(crate::universe::RestrictedSites {
                connections: &cargo_sites,
                price_emissions: &price_emissions,
            }),
            None,
        )
        .map_err(Failure::from)
    };
    let (mut seed_problem, routing) = columns(&temp)?;
    if routing.ambiguous() {
        return Ok(None);
    }
    let conversions =
        crate::solve::support::ConversionSupport::collect(&seed_problem, &routing.vent)
            .map_err(Failure::invalid)?;
    let mut stocks = routing.stocks;
    let mut active_entries = temp.mechanics;

    // Material reachability says nothing about production required by an
    // independent lower bound (or a negative coefficient on an upper bound).
    if budgets.is_empty() {
        seeds::universe(
            &mut seed_problem,
            &mut loc_pricings,
            &active_entries,
            seed_links,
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
    crate::solve::check_solve_cancelled()?;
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

    let useful_rows = useful_rows
        .map(|keys| {
            keys.iter()
                .map(|k| stocks.stock(k))
                .collect::<Result<_, _>>()
        })
        .transpose()?;
    let seed_problem = stocks.freeze(seed_problem)?;
    let (side_rows, group_rows) = limits::GroupRows::compile(
        &stocks,
        budgets,
        &seed_problem,
        |var| {
            var.mechanic()
                .map(|id| {
                    crate::solve::support::located_candidate(&active_entries, id)
                        .map(PlanEntry::candidate)
                        .map_err(|e| e.to_string())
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

    // Cargo exchanges items and rocket capacity only. Electricity to
    // create that capacity is on the local silo, never a second route charge.
    // The master projects any cost ceilings from the route's true cost.
    let transport_side = vec![0.; budgets.len()];
    let mut prev_cost: Option<f64> = None;
    let mut stagnant_rounds: usize = 0;
    loop {
        let result = price_all::<LocatedDualVar, _>(
            &mut master,
            &mut stats,
            |master, round, stats| {
                if let PricingState::Cost { cost, .. } = &round.state {
                    let cost = *cost;
                    if let Some(prev) = prev_cost {
                        let rel_improve = (prev - cost) / prev.abs().max(1.0);
                        if rel_improve < 5e-4 {
                            stagnant_rounds += 1;
                        } else {
                            stagnant_rounds = 0;
                        }
                    }
                    prev_cost = Some(cost);
                }
                let t_price = Instant::now();
                let quote = group_rows.quote(
                    round,
                    pricing,
                    &effective.settings.orbital_transport_costs,
                )?;
                let mut by_loc = transport::Prices::new(&stocks, &round.material);
                let mut routes = transport_pool
                    .price_candidates(&by_loc, quote.objective)
                    .map_err(Failure::backend)?;
                let mut local_w = Vec::new();
                for (index, site) in loc_pricings.iter().enumerate() {
                    let offers = quote.price_site(
                        Some(&site.location),
                        by_loc.take(&site.location),
                        site.first_group,
                        &site.groups,
                        &lifts.context(store, &site.game),
                    )?;
                    local_w.extend(offers.into_iter().map(|(g, c, rc)| (index, g, c, rc)));
                }
                match &round.state {
                    PricingState::Feasibility { .. }
                        if stats.phase1_rounds <= SMALL_FEASIBILITY_BATCHES =>
                    {
                        select_feasibility_columns(&mut local_w, &mut routes, master.num_rows());
                    }
                    // 按非零列数控制每批大小；若目标已停滞则迅速放宽批次，避免几十轮空转。
                    PricingState::Cost {
                        primal: primal_flows,
                        ..
                    } if stats.phase2_rounds <= SMALL_COST_BATCHES && stagnant_rounds < 2 => {
                        let batch_size =
                            primal_flows.values().filter(|&&v| v > 0.0).count().max(64);
                        let used = primal_flows
                            .iter()
                            .filter(|&(_, &amount)| amount > 0.0)
                            .filter_map(|(var, _)| var.mechanic())
                            .map(|id| &active_entries[id.0 as usize - 1].mechanic);
                        select_local_columns(&mut local_w, batch_size, &loc_pricings, used);
                        let trans_batch = batch_size.max(MIN_ROUTE_BATCH);
                        if routes.len() > 2 * trans_batch {
                            routes.sort_by(|a, b| a.1.total_cmp(&b.1));
                            routes.truncate(trans_batch);
                        }
                    }
                    _ => {}
                }
                stats.pricing_ms += t_price.elapsed().as_secs_f64() * 1000.;
                if local_w.is_empty() && routes.is_empty() {
                    return Ok(Coverage::NoImprovement);
                }
                let (a1, a2) = (local_w.len(), routes.len());
                for (loc_idx, g_idx, c_idx, _rc) in local_w {
                    let lp = &mut loc_pricings[loc_idx];
                    let group = &mut lp.groups[g_idx];
                    let ctx = lifts.context(store, &lp.game);
                    let (mech, flow, cost) = group
                        .admit(c_idx, &ctx, &effective.settings.orbital_transport_costs)
                        .map_err(Failure::pricing)?;
                    let mech_id = MechanicId(next_mechanic);
                    next_mechanic += 1;
                    let mechanic = LocatedMechanic::Local(LocalLocatedMechanic {
                        location: lp.location.clone(),
                        mechanic: mech,
                    });
                    let var_id = ExpandedVarId::Mechanic(mech_id);
                    quote.append(
                        &mut stocks,
                        master,
                        var_id,
                        lp.first_group + g_idx,
                        mechanic.candidate(),
                        FlowSpec::variable(flow, cost),
                    )?;
                    active_entries.push(UniverseMechanicEntry {
                        id: mech_id,
                        enabled: true,
                        mechanic,
                    });
                }
                for (cargo, _) in routes {
                    crate::solve::check_solve_cancelled()?;
                    let (flow, cost) = crate::universe::expand_model_cargo(
                        store,
                        &cargo,
                        &effective.settings.orbital_transport_costs,
                        lifts,
                    )
                    .map_err(Failure::invalid)?;
                    if !transport_pool.remove(&cargo) {
                        return Err(Failure::pricing(
                            "定价未完成：重复提交已进入主问题的航线".into(),
                        ));
                    }
                    let mech_id = MechanicId(next_mechanic);
                    next_mechanic += 1;
                    active_entries.push(UniverseMechanicEntry {
                        id: mech_id,
                        enabled: true,
                        mechanic: LocatedMechanic::Cargo(cargo),
                    });
                    let var_id = ExpandedVarId::Mechanic(mech_id);
                    master
                        .add_flow_with_side_rows(var_id, stocks.terms(flow)?, cost, &transport_side)
                        .map_err(|e| Failure::assembly("追加运输列失败", e))?;
                }
                if std::env::var_os("METATORIO_CG_TRACE").is_some() {
                    match &round.state {
                        PricingState::Feasibility { violation } => eprintln!(
                            "[UNIV-P1] round={} art={:.4} cols={} rows={} added_local={} added_trans={}",
                            stats.phase1_rounds,
                            violation,
                            master.num_cols(),
                            master.num_rows(),
                            a1,
                            a2
                        ),
                        PricingState::Cost { cost, .. } => eprintln!(
                            "[UNIV-CG] round={} cost={:.4} cols={} rows={} added_local={} added_trans={} solve_ms={:.1} price_ms={:.1}",
                            stats.phase2_rounds,
                            cost,
                            stats.final_cols,
                            stats.final_rows,
                            a1,
                            a2,
                            stats.master_solve_ms,
                            stats.pricing_ms
                        ),
                    }
                }
                Ok(Coverage::Pending)
            },
        )?;
        let PricingState::Cost {
            cost,
            primal: primal_flows,
            ..
        } = result.state
        else {
            drop(master);
            temp.mechanics = active_entries;
            let problem = columns(&temp)?.0;
            let material = expose_prices(&stocks, &result.material);
            let mut gaps = failure::Gaps::of(problem, &material)?;
            for site in &loc_pricings {
                let ctx = lifts.context(store, &site.game);
                gaps.exclude_groups(&ctx, &site.groups, |v| {
                    LocatedDualVar::new(site.location.clone(), v)
                })?;
            }
            gaps.exclude_routes(&transport_pool, &material)?;
            return Err(gaps.infeasible(&stats.planning_notices));
        };
        stats.candidate_cols = master
            .flow_ids()
            .filter(|id| id.mechanic().is_some())
            .count();
        let (selected, witnesses) = conversions
            .select(&primal_flows, |id| {
                crate::solve::support::located_candidate(&active_entries, id).map(|row| (id, row))
            })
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
                Err(_) => crate::solve::check_solve_cancelled()?,
            }
        }
        let alternatives = master
            .zero_reduced_cost_flows()
            .iter()
            .filter_map(|id| id.mechanic());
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
}

#[cfg(test)]
mod tests {
    use super::*;
    use metatorio_core::{IdWithQuality, LocatedDualVar, Location};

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
                flow: LocatedDualVar::new(
                    Location::planet("nauvis"),
                    DualVar::item(IdWithQuality::new("iron-chunk", "normal")),
                ),
                amount: 1.0,
                ..Default::default()
            }],
            strict_source: true,
            strict_sink: true,
            ..Default::default()
        };
        let drop = LocatedMechanic::Cargo(OrbitalCargoMechanic {
            platform: metatorio_core::Location::space(),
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

    #[test]
    fn pricing_error_is_bounded_by_cost_even_with_large_offsetting_duals() {
        assert!(super::improves(-1e-30, 0.));
        assert!(super::improves(-1e-18, 1e-10));
        assert!(super::improves(-1., 1.));
        assert!(!super::improves(-f64::EPSILON, 1.));
        assert!(!super::improves(0., 0.));
    }
}
