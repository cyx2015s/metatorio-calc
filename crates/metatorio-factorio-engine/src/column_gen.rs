//! Delayed generation of physical columns. Candidate domains own search,
//! pruning and witnesses. Each round uses one set of duals, one submission
//! policy and one physical admission path, in both feasibility and cost phases.
use std::collections::HashSet;
use std::time::Instant;

use metatorio_core::PlanColumn;
use metatorio_core::Resource;
#[cfg(test)]
use metatorio_data::store::PrototypeStore;
use metatorio_production::BalanceModel;
use metatorio_production::IndexKey;
use metatorio_production::column_gen::{HighsColumnGenMaster, PriceRound, PricingState};
use metatorio_solver::FailureReason;
use metatorio_solver::{
    LpSolver,
    master::{Coverage, DriveError},
    matrix::Phase,
};

use crate::ExpandedVarId;
use metatorio_factorio_model::budget::Budget;
use metatorio_factorio_model::id::MechanicId;
use metatorio_factorio_model::plan::PlanEntry;

mod auction;
mod cone;
mod prepare;
use prepare::LocationPricing;
mod failure;
use failure::Failure;
mod limits;
mod pricing;
pub use pricing::{
    Algorithm, Decision, Expanded, Fast, Offer, PortPrice, Pricing, Proposal, Round, Scan,
};
mod seeds;
mod transport;
use metatorio_factorio_candidates::routes::RouteIndex;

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

impl From<DriveError> for Failure {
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

// A change of units starts a new search on the same admitted columns. Record
// both searches, including zero-violation repairs that have no prices to quote.
fn price_all<F: IndexKey>(
    master: &mut HighsColumnGenMaster<Resource, F>,
    stats: &mut ColumnGenStats,
    mut price: impl FnMut(
        &mut HighsColumnGenMaster<Resource, F>,
        &PriceRound<Resource, F>,
        &mut ColumnGenStats,
    ) -> Result<Coverage, Failure>,
) -> Result<PriceRound<Resource, F>, Failure> {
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
pub type ColumnPlan<M> =
    Result<(Vec<M>, f64, ColumnGenStats), metatorio_factorio_model::RuntimeError>;

const DIRECTIONAL_MODEL: &str = "燃料或火箭运力的净出口方向取决于混合目标，需使用完整定向模型";

/// The backend, saved budgets and providers must belong to the same
/// captured scope, even when a caller bypasses the automatic planner.
fn pricing_host<'a>(
    inputs: &FactoryInputs<'a>,
) -> Result<&'a metatorio_games::Games, metatorio_factorio_model::RuntimeError> {
    if inputs.rules.solver != LpSolver::Highs {
        return Err(metatorio_factorio_model::RuntimeError::InvalidOperation(
            "列生成要求当前作用域使用 HiGHS",
        ));
    }
    Ok(inputs.games())
}

/// A build or project without a pricing provider uses physical enumeration.
pub(crate) fn selected_pricing<'a>(
    inputs: &FactoryInputs<'a>,
    notices: &mut Vec<String>,
) -> Result<Option<metatorio_games::Selected<'a, Pricing>>, metatorio_factorio_model::RuntimeError>
{
    let games = match pricing_host(inputs) {
        Ok(games) => games,
        Err(metatorio_factorio_model::RuntimeError::InvalidOperation(reason)) => {
            notices.push(format!("此方案未使用列生成，{reason}。"));
            return Ok(None);
        }
        Err(e) => return Err(e),
    };
    let choice = games
        .optional::<Pricing>()
        .map_err(metatorio_factorio_model::RuntimeError::InvalidValue)?;
    if choice.is_none() {
        notices.push("未启用列定价，改用完整候选模型。".to_owned());
    }
    Ok(choice)
}

/// An explicit request is all-or-error. It never substitutes a backend,
/// revives disabled services, picks a built-in provider or switches models.
fn required_pricing<'a>(
    inputs: &FactoryInputs<'a>,
) -> Result<&'a dyn Algorithm, metatorio_factorio_model::RuntimeError> {
    metatorio_factorio_model::check_solve_cancelled()?;
    crate::planning::check_automatic(inputs)?;
    let games = pricing_host(inputs)?;
    crate::planning::check_available(games)
        .map_err(metatorio_factorio_model::RuntimeError::InvalidValue)?;
    games
        .select::<Pricing>(None)
        .map(|selected| selected.provider)
        .map_err(metatorio_factorio_model::RuntimeError::InvalidValue)
}

/// None requests the exact directional model. An unresolved export direction
/// is a disjunction, not infeasibility, and cannot be priced as one LP.
type ColumnAttempt<M> = Result<Option<(Vec<M>, f64, ColumnGenStats)>, Failure>;

/// Only automatic planning may fall back. The same service, cancellation
/// and budget policy applies to a single site and to a transport network.
pub(crate) fn automatic<M>(
    attempt: ColumnAttempt<M>,
    budgets: &[Budget],
    notices: &mut Vec<String>,
    diagnostic: impl FnOnce(
        FailureReason,
        String,
        Vec<Resource>,
        Vec<Resource>,
    ) -> metatorio_factorio_model::Diagnostic,
) -> Result<Option<(Vec<M>, f64, ColumnGenStats)>, metatorio_factorio_model::RuntimeError> {
    metatorio_factorio_model::check_solve_cancelled()?;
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

fn columns_only<M>(
    result: ColumnAttempt<M>,
    diagnostic: impl FnOnce(
        FailureReason,
        String,
        Vec<Resource>,
        Vec<Resource>,
    ) -> metatorio_factorio_model::Diagnostic,
    notices: impl FnOnce(&[M]) -> Vec<String>,
) -> ColumnPlan<M> {
    metatorio_factorio_model::check_solve_cancelled()?;
    let (rows, cost, mut stats) = result
        .and_then(|selected| {
            selected
                .ok_or_else(|| Failure::model(FailureReason::UnsupportedModel, DIRECTIONAL_MODEL))
        })
        .map_err(|error| error.into_error(diagnostic))?;
    stats.planning_notices.extend(notices(&rows));
    metatorio_factorio_model::check_solve_cancelled()?;
    Ok((rows, cost, stats))
}

// Rebuilding the sparse support with presolve can expose a flow that the
// larger master balanced only within its feasibility tolerance. Re-optimize
// over nearly zero reduced-cost alternatives, then verify the compact result.
fn verify_support(
    inputs: &metatorio_factorio_candidates::FactoryInputs<'_>,
    active: &[metatorio_factorio_model::ProductionEntry],
    mut selected: HashSet<MechanicId>,
    alternatives: impl Iterator<Item = MechanicId>,
    accept_cost: impl Fn(f64) -> bool,
) -> Result<Vec<PlanColumn>, metatorio_factorio_model::RuntimeError> {
    use crate::SolveStatus;
    let mut probe = inputs.plan_frame(Default::default());
    let mut solve_subset = |ids: &HashSet<MechanicId>| {
        probe.mechanics = active
            .iter()
            .filter(|e| ids.contains(&e.id))
            .cloned()
            .collect();
        let result = crate::compile::solve_probe(inputs, &probe)?;
        match result.status {
            SolveStatus::Solved {
                cost, mechanics, ..
            } if cost.is_finite() && accept_cost(cost) => Ok(mechanics),
            // A gap in a replay subset is not a gap in the full catalogue.
            SolveStatus::NotSolved { description, .. } => {
                Err(metatorio_factorio_model::RuntimeError::InvalidValue(
                    format!("自动规划回写验证失败：{description}"),
                ))
            }
            _ => Err(metatorio_factorio_model::RuntimeError::InvalidValue(
                "自动规划回写成本偏离主问题".to_owned(),
            )),
        }
    };
    let mut repaired = false;
    let solution = match solve_subset(&selected) {
        Ok(solution) => solution,
        Err(initial_error) => {
            metatorio_factorio_model::check_solve_cancelled()?;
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
            metatorio_factorio_model::check_solve_cancelled()?;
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
pub fn solve_autoplan_column_gen(
    inputs: &FactoryInputs<'_>,
    on_solving: impl FnMut(usize, usize),
) -> ColumnPlan<PlanColumn> {
    let pricing = required_pricing(inputs)?;
    columns_only(
        plan_selected(inputs, pricing, on_solving),
        crate::planning::planning_failure,
        |rows| crate::planning::planning_notices(inputs, rows),
    )
}

pub(crate) fn plan_selected(
    inputs: &metatorio_factorio_candidates::FactoryInputs<'_>,
    pricing: &dyn Algorithm,
    mut on_solving: impl FnMut(usize, usize),
) -> ColumnAttempt<PlanColumn> {
    use metatorio_factorio_model::ProductionEntry;

    let store = inputs.store;
    let effective = inputs.rules;
    let universe_doc = inputs.frame();
    let budgets = &universe_doc.budgets;
    let Some(prepare::Initial {
        frame: mut temp,
        mut domains,
        boundary,
        model: (seed_problem, routing),
        useful_rows,
        mut stats,
    }) = prepare::start(inputs, pricing)?
    else {
        return Ok(None);
    };
    let lifts = inputs.lifts();
    let conversions = crate::support::ConversionSupport::collect(&seed_problem, &routing.vent)
        .map_err(Failure::invalid)?;
    let mut bindings = routing.bindings;
    let mut active_entries = temp.mechanics;
    let (side_rows, group_rows) =
        limits::GroupRows::compile(budgets, &domains, &seed_problem, |var| {
            var.mechanic()
                .map(|id| {
                    crate::support::located_candidate(&active_entries, id)
                        .map(PlanEntry::candidate)
                        .map_err(|e| e.to_string())
                })
                .transpose()
        })
        .map_err(Failure::unsupported)?;
    let mut master = if side_rows.is_empty() {
        HighsColumnGenMaster::from_seed_with_useful_rows(&seed_problem, useful_rows)
    } else {
        HighsColumnGenMaster::from_seed_with_side_rows(&seed_problem, &side_rows)
    }
    .map_err(|e| Failure::assembly("初始化列生成主问题失败", e))?;
    drop(side_rows);
    drop(seed_problem);
    master.use_compact_phase_one();
    master.use_primal_reoptimization();
    on_solving(master.num_cols(), master.num_rows());

    let mut schedule = auction::Schedule::default();
    let mut environments = std::collections::HashMap::new();
    loop {
        let result = price_all(&mut master, &mut stats, |master, round, stats| {
            let t_price = Instant::now();
            let quote = group_rows.quote(round)?;
            let (coverage, chosen) =
                schedule.price(&mut domains, &quote, round, stats, master.num_rows())?;
            stats.pricing_ms += t_price.elapsed().as_secs_f64() * 1000.;
            let added = chosen.len();
            for mechanic in chosen {
                let game = environments
                    .entry(mechanic.location.clone())
                    .or_insert_with(|| inputs.environment(mechanic.location()));
                let (flow, cost) = crate::compile::column(
                    &lifts.context(store, game),
                    mechanic.location(),
                    mechanic.components(),
                    &effective.costs,
                    Some(lifts),
                )
                .map_err(Failure::invalid)?
                .ok_or_else(|| Failure::pricing("定价未完成：改善配置未能展开为生产列".into()))?;
                let id = MechanicId(active_entries.len() as u64 + 1);
                for key in flow.keys() {
                    bindings.bind_resource(key).map_err(Failure::invalid)?;
                }
                quote.append(
                    master,
                    ExpandedVarId::Mechanic(id),
                    mechanic.candidate(),
                    cost,
                    flow,
                )?;
                active_entries.push(ProductionEntry {
                    id,
                    enabled: true,
                    mechanic,
                });
            }
            if std::env::var_os("METATORIO_CG_TRACE").is_some() {
                let (n, value) = match round.state {
                    PricingState::Feasibility { violation } => (stats.phase1_rounds, violation),
                    PricingState::Cost { cost, .. } => (stats.phase2_rounds, cost),
                };
                eprintln!(
                    "[CG] phase={:?} round={n} value={value:.5} cols={} rows={} added={added} solve_ms={:.1} price_ms={:.1}",
                    round.phase(),
                    master.num_cols(),
                    master.num_rows(),
                    stats.master_solve_ms,
                    stats.pricing_ms
                );
            }
            Ok(coverage)
        })?;
        let PricingState::Cost {
            cost,
            primal: primal_flows,
            ..
        } = result.state
        else {
            drop(master);
            temp.mechanics = active_entries;
            let problem = boundary.compile(inputs, &temp)?.0;
            let mut gaps = failure::Gaps::of(problem, &result.material)?;
            for domain in &domains {
                if gaps.is_empty() {
                    break;
                }
                domain.exclude_supported(&mut gaps)?;
            }
            return Err(gaps.infeasible(&stats.planning_notices));
        };
        stats.candidate_cols = master
            .flow_ids()
            .filter(|id| id.mechanic().is_some())
            .count();
        let (selected, witnesses) = conversions
            .select(&primal_flows, |id| {
                crate::support::located_candidate(&active_entries, id).map(|row| (id, row))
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
            let verified = crate::support::verify(
                inputs,
                &mut used,
                witnesses.iter().map(|(_, row)| *row),
                crate::support::Expected {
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
                    schedule = auction::Schedule::default();
                    continue;
                }
                Err(e) if !universe_doc.strict_sink => {
                    return Err(Failure::backend(e));
                }
                Err(_) => metatorio_factorio_model::check_solve_cancelled()?,
            }
        }
        let alternatives = master
            .zero_reduced_cost_flows()
            .iter()
            .filter_map(|id| id.mechanic());
        let used = match verify_support(inputs, &active_entries, selected, alternatives, |probe| {
            crate::support::check_cost(probe, cost).is_ok()
        }) {
            Ok(used) => used,
            Err(_) if master.refine_bound_scale() => {
                schedule = auction::Schedule::default();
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
    use metatorio_core::{DualVar, IdWithQuality, Location, Resource};

    #[test]
    fn verified_outcomes_do_not_restart_a_budget_search() {
        let run = |failure| {
            let budget = Budget {
                metric: metatorio_factorio_model::budget::Indicator::Machines,
                min: None,
                max: Some(1.),
                penalty: None,
            };
            let mut notes = Vec::new();
            let value =
                automatic::<()>(Err(failure), &[budget], &mut notes, |why, message, _, _| {
                    let mut diagnostic =
                        metatorio_factorio_model::Diagnostic::new("planning", message);
                    diagnostic.reason = Some(why);
                    diagnostic
                });
            (value, notes)
        };
        // A ray of a feasible restricted master survives the addition
        // of nonnegative columns. There is no countervailing new row.
        let (result, notes) = run(Failure::model(FailureReason::Unbounded, "ray"));
        assert!(
            matches!(result,Err(metatorio_factorio_model::RuntimeError::Diagnostic(d)) if d.reason==Some(FailureReason::Unbounded))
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
            matches!(result,Err(metatorio_factorio_model::RuntimeError::Diagnostic(d)) if d.reason==Some(FailureReason::InvalidModel))
        );
        assert!(notes.is_empty());
    }

    #[test]
    fn strict_writeback_rechecks_missing_orbital_drop() {
        use metatorio_factorio_model::{FactoryFrame, frame::Requirements};
        use metatorio_factorio_model::{FlowTarget, ProductionEntry};

        let store = PrototypeStore::load(&serde_json::json!({
            "planet":{"nauvis":{}},
            "item":{"iron-chunk":{"type":"item","name":"iron-chunk","stack_size":50}},
            "asteroid-chunk":{"direct":{"minable":{"mining_time":1,"result":"iron-chunk"}}}
        }))
        .unwrap();
        let universe = FactoryFrame {
            discover_sites: true,
            requirements: std::sync::Arc::new(Requirements {
                targets: vec![FlowTarget {
                    flow: Resource::new(
                        Location::planet("nauvis"),
                        DualVar::item(IdWithQuality::new("iron-chunk", "normal")),
                    ),
                    amount: 1.0,
                    ..Default::default()
                }],
                ..Default::default()
            }),
            strict_source: true,
            strict_sink: true,
            ..Default::default()
        };
        let drop = crate::fixtures::shipment(
            metatorio_core::process::orbital_drop(),
            &Location::planet("nauvis"),
            IdWithQuality::new("iron-chunk", "normal"),
        );
        let active = [ProductionEntry {
            id: MechanicId(1),
            enabled: true,
            mechanic: drop.clone(),
        }];

        crate::fixtures::with_inputs(
            &store,
            &universe,
            &Default::default(),
            Default::default(),
            |inputs| {
                let check = |alternative: Option<MechanicId>| {
                    verify_support(
                        inputs,
                        &active,
                        HashSet::new(),
                        alternative.into_iter(),
                        |cost| cost <= 100.0,
                    )
                };
                assert!(check(None).is_err());
                assert_eq!(check(Some(MechanicId(1))).unwrap(), vec![drop]);
            },
        );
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

pub fn install_pricing_service(app: &mut ecs_app::App) {
    use metatorio_games::Service;
    app.provide::<Service>(Service::new::<Pricing>(
        "生产列定价",
        "按物理展开和当前对偶价格生成补充列",
    ));
}
pub fn install_pricing_providers(app: &mut ecs_app::App) {
    use metatorio_games::Provider;
    use std::sync::Arc;
    app.provide::<Provider>(
        Provider::new::<Pricing>(
            "fast",
            "分组定价",
            "按效果分组并复核物理展开，优先加入相对改善最大的列",
            Arc::new(Fast),
        )
        .preferred(),
    );
    app.provide::<Provider>(Provider::new::<Pricing>(
        "expanded",
        "逐列定价",
        "逐个展开候选，优先加入检验数最小的列",
        Arc::new(Expanded),
    ));
}

use metatorio_factorio_candidates::FactoryInputs;
