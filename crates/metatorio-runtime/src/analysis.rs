//! Factory-scoped LP analysis. Queries own a snapshot and never change the document.
//! Only an explicitly chosen vertex becomes a set of persisted budgets.

mod metrics;
mod pricing;
pub use metrics::{Budget, Indicator, Resource};
pub(crate) use metrics::{solve_candidate_budgets, solve_factory_budgets, solve_universe_budgets};
pub use pricing::{
    BudgetPrice, PriceCoefficient, PriceReport, RecipePrice, RecipeStatus, ShadowPrice,
    TargetPrice, ValueTerm,
};

use crate::solve::{SolveSnapshot, UniverseSnapshot, check_solve_cancelled};
use crate::{
    AppMessage, DispatchResult, FactoryAction, FactoryId, MechanicEntry, MechanicId, ProjectId,
    Runtime, RuntimeError, UniverseAction, UniverseId,
};
use metatorio_core::{LocatedMechanic, Mechanic};
use metatorio_solver::{
    ItemIdent, LpSolution,
    analysis::{FrontierOptions, Model},
    lp_model::ResolutionError,
};
use metrics::{Columns, Key};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub enum AnalysisScope {
    Factory(FactoryId),
    Universe(UniverseId),
}

#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub enum AnalysisQuery {
    /// Prices reflect the current cost objective and all persisted budgets.
    RecipeLoss,
    /// Quote additional reachable recipes with the unmodified factory's prices.
    RecipeQuotes,
    /// A query replaces existing budgets in the preview only.
    Frontier {
        x: Indicator,
        y: Indicator,
        budgets: Vec<Budget>,
        budget: usize,
        tolerance: f64,
    },
}

#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct AnalysisRequest {
    pub project: ProjectId,
    pub scope: AnalysisScope,
    /// Enumerate once, with the project's planning preferences and strict supply.
    pub candidates: bool,
    pub query: AnalysisQuery,
}

#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Clone, Serialize)]
pub struct AnalysisReport {
    pub revision: u64,
    pub solver: metatorio_solver::LpSolver,
    pub strict_source: bool,
    pub strict_sink: bool,
    pub variables: usize,
    pub constraints: usize,
    pub result: AnalysisResult,
}

#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum AnalysisResult {
    Frontier(FrontierReport),
    RecipeLoss(PriceReport),
}

#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Clone, Serialize)]
pub struct FrontierReport {
    pub points: Vec<PlanPoint>,
    pub solves: usize,
    pub pending: usize,
    pub tolerance: f64,
    pub budget: usize,
}

#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Clone, Serialize)]
pub struct PlanPoint {
    pub x: f64,
    pub y: f64,
    pub cost: f64,
    /// Trade-off from the preceding point, -Δy/Δx.
    pub exchange: Option<f64>,
    pub mechanics: Vec<PlanUsage>,
    pub supplies: Vec<SupplyUsage>,
    pub limits: Vec<BudgetUsage>,
    pub binding: Vec<Resource>,
}

#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BudgetUsage {
    pub value: f64,
    pub excess: f64,
    pub charge: f64,
    pub tight: bool,
}

#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Clone, Serialize)]
pub struct PlanUsage {
    pub id: MechanicId,
    pub column: PlanColumn,
    pub amount: f64,
}

#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum PlanColumn {
    Factory(Mechanic),
    Universe(LocatedMechanic),
}

#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Clone, Serialize)]
pub struct SupplyUsage {
    pub resource: Resource,
    pub amount: f64,
    pub cost: f64,
}

pub enum AnalysisSnapshot {
    Factory(SolveSnapshot),
    Universe(UniverseSnapshot),
}

fn analysis_error(e: ResolutionError) -> RuntimeError {
    use ResolutionError::*;
    RuntimeError::InvalidValue(match e {
        Infeasible => "无可行解，请检查生产目标、严格供需和预算限制".into(),
        Unbounded => "指标无界，可以无限改善。请限制供给或检查负排放等循环".into(),
        other => other.to_string(),
    })
}

impl Runtime {
    pub fn analysis_snapshot(
        &self,
        project: ProjectId,
        scope: AnalysisScope,
    ) -> Result<AnalysisSnapshot, RuntimeError> {
        Ok(match scope {
            AnalysisScope::Factory(id) => {
                AnalysisSnapshot::Factory(self.solve_snapshot_inputs(project, id)?)
            }
            AnalysisScope::Universe(id) => {
                AnalysisSnapshot::Universe(self.universe_snapshot_inputs(project, id)?)
            }
        })
    }
}

impl AnalysisSnapshot {
    pub fn current(&self, runtime: &Runtime) -> bool {
        match self {
            Self::Factory(f) => runtime.document_matches(f),
            Self::Universe(u) => runtime.universe_document_matches(u),
        }
    }

    pub fn analyze(
        &self,
        candidates: bool,
        query: &AnalysisQuery,
        mut progress: impl FnMut(usize, usize),
    ) -> Result<AnalysisReport, RuntimeError> {
        check_solve_cancelled()?;
        progress(0, 0);
        let quote = matches!(query, AnalysisQuery::RecipeQuotes);
        if candidates && quote {
            return Err(RuntimeError::InvalidValue(
                "试算候选时须沿用当前工厂的影子价格，请关闭候选重算".into(),
            ));
        }
        let result = match self {
            Self::Factory(snapshot) => {
                let access = snapshot.resolve_accessibility();
                let store = &snapshot.store;
                let project = &snapshot.project_doc;
                let mut factory = snapshot.factory_doc.clone();
                let mut game =
                    crate::solve::make_game_state_with_accessibility(store, project, &access);
                crate::solve::apply_environment_to_game_state(
                    store,
                    &mut game,
                    factory.settings.planet.as_deref(),
                    factory.settings.surface.as_deref(),
                );
                if candidates || quote {
                    let options = crate::solve::factory_options(&game, project, &factory, &access);
                    let context = metatorio_core::Context::new(store, &game);
                    let all = crate::solve::enumerate_factory_candidates(
                        snapshot,
                        &context,
                        &access,
                        &options,
                        |_, _| {},
                    )?;
                    factory.mechanics = all
                        .into_iter()
                        .filter(|mechanic| !quote || matches!(mechanic, Mechanic::Recipe(_)))
                        .enumerate()
                        .map(|(i, mechanic)| MechanicEntry {
                            id: MechanicId(i as u64),
                            mechanic,
                            enabled: true,
                        })
                        .collect();
                    factory.strict_source = true;
                }
                check_solve_cancelled()?;
                let mut targets = metatorio_core::Flow::default();
                for t in &factory.targets {
                    *targets.entry(t.flow.clone()).or_default() += t.amount;
                }
                let base = if candidates {
                    &factory
                } else {
                    &snapshot.factory_doc
                };
                let build = |doc| {
                    crate::solve::build_factory_problem(store, project, doc, &game, targets.clone())
                        .0
                };
                let mut report = analyze(
                    snapshot.revision,
                    Model::new(build(base)).map_err(analysis_error)?,
                    Columns::factory(base),
                    &base.budgets,
                    query,
                    &mut progress,
                )?;
                if quote {
                    check_solve_cancelled()?;
                    progress(2, 2);
                    pricing::quote_additional(
                        &mut report,
                        &build(&factory),
                        &Columns::factory(&factory),
                    )?;
                }
                Ok(report)
            }
            Self::Universe(snapshot) => {
                let access = snapshot.resolve_accessibility();
                let expanded = if candidates || quote {
                    Some(crate::solve::universe_candidates(
                        &snapshot.store,
                        &snapshot.project_doc,
                        &snapshot.universe_doc,
                        &access,
                        quote,
                    )?)
                } else {
                    None
                };
                let doc = if candidates {
                    expanded.as_ref().unwrap()
                } else {
                    &snapshot.universe_doc
                };
                check_solve_cancelled()?;
                let build = |doc| {
                    crate::universe::build_universe_problem(
                        &snapshot.store,
                        &snapshot.project_doc,
                        doc,
                        &access,
                    )
                    .map_err(RuntimeError::InvalidValue)
                };
                let (problem, ids, _) = build(doc)?;
                let mut report = analyze(
                    snapshot.revision,
                    Model::new(problem).map_err(analysis_error)?,
                    Columns::universe(doc, &ids),
                    &doc.budgets,
                    query,
                    &mut progress,
                )?;
                if quote {
                    check_solve_cancelled()?;
                    progress(2, 2);
                    let expanded = expanded.as_ref().unwrap();
                    let (problem, ids, _) = build(expanded)?;
                    pricing::quote_additional(
                        &mut report,
                        &problem,
                        &Columns::universe(expanded, &ids),
                    )?;
                }
                Ok(report)
            }
        };
        check_solve_cancelled()?;
        result
    }
}

fn analyze<K: Key, R: ItemIdent>(
    revision: u64,
    mut model: Model<K, R>,
    columns: Columns<R>,
    current: &[Budget],
    query: &AnalysisQuery,
    mut progress: impl FnMut(usize, usize),
) -> Result<AnalysisReport, RuntimeError> {
    let result = match query {
        AnalysisQuery::RecipeLoss | AnalysisQuery::RecipeQuotes => {
            let metrics = columns.constrain(&mut model, current)?;
            progress(
                1,
                if matches!(query, AnalysisQuery::RecipeQuotes) {
                    2
                } else {
                    1
                },
            );
            let s = model.sensitivity().map_err(analysis_error)?;
            AnalysisResult::RecipeLoss(pricing::price(&model, &columns, s, current, &metrics))
        }
        AnalysisQuery::Frontier {
            x,
            y,
            budgets,
            budget,
            tolerance,
        } => {
            if x == y {
                return Err(RuntimeError::InvalidValue("请选择两个不同的指标".into()));
            }
            if budgets.iter().any(|b| b.penalty.is_some())
                && x != &Indicator::Cost
                && y != &Indicator::Cost
            {
                return Err(RuntimeError::InvalidValue(
                    "软预算的罚值计入总成本，请把总成本选为其中一个指标".into(),
                ));
            }
            let metrics = columns.constrain(&mut model, budgets)?;
            let x = columns.metric(&model, x)?;
            let y = columns.metric(&model, y)?;
            let frontier = model
                .frontier(
                    &x,
                    &y,
                    FrontierOptions {
                        budget: *budget,
                        tolerance: *tolerance,
                    },
                    progress,
                )
                .map_err(analysis_error)?;
            let mut previous: Option<(f64, f64)> = None;
            let mut points = Vec::with_capacity(frontier.points.len());
            for p in frontier.points {
                check_solve_cancelled()?;
                let exchange = previous
                    .map(|(x, y)| (y - p.y) / (p.x - x))
                    .filter(|v| v.is_finite());
                previous = Some((p.x, p.y));
                let sol = &p.solution;
                let limits = budgets
                    .iter()
                    .zip(&metrics)
                    .map(|(b, m)| b.usage(m.metric.value(sol)))
                    .collect();
                points.push(PlanPoint {
                    x: p.x,
                    y: p.y,
                    cost: sol.cost,
                    exchange,
                    mechanics: plan_usage(&model, &columns, sol),
                    supplies: model
                        .supplies(sol)
                        .filter(|(_, v)| *v > 0.)
                        .map(|(k, amount)| SupplyUsage {
                            resource: k.supply_resource(),
                            amount,
                            cost: model.data().sources[k] * amount,
                        })
                        .collect(),
                    limits,
                    binding: model.binding(sol).map(Key::resource).collect(),
                });
            }
            AnalysisResult::Frontier(FrontierReport {
                points,
                pending: frontier.pending,
                solves: frontier.solves,
                tolerance: *tolerance,
                budget: *budget,
            })
        }
    };
    let size = model.size();
    Ok(AnalysisReport {
        revision,
        solver: model.data().solver,
        strict_source: model.data().strict_source,
        strict_sink: model.data().strict_sink,
        variables: size.variables,
        constraints: size.constraints,
        result,
    })
}

fn plan_usage<K: Key, R: ItemIdent>(
    model: &Model<K, R>,
    columns: &Columns<R>,
    sol: &LpSolution,
) -> Vec<PlanUsage> {
    let mut usage = metatorio_solver::AIndexMap::<MechanicId, PlanUsage>::default();
    for (r, amount) in model.activities(sol) {
        if amount <= 0. {
            continue;
        }
        if let Some(&(id, origin)) = columns.0.get(r) {
            usage
                .entry(id)
                .or_insert_with(|| PlanUsage {
                    id,
                    column: origin.owned(),
                    amount: 0.,
                })
                .amount += amount;
        }
    }
    usage.into_values().collect()
}

impl AnalysisSnapshot {
    /// Only trusted snapshot results enter the reducer. The public wire command
    /// supplies an opaque run ID and index, never a list of client-made columns.
    pub fn apply(
        &self,
        runtime: &mut Runtime,
        candidates: bool,
        query: &AnalysisQuery,
        report: &AnalysisReport,
        index: usize,
    ) -> Result<DispatchResult, RuntimeError> {
        if !self.current(runtime) {
            return Err(RuntimeError::InvalidOperation(
                "分析后工厂、项目或游戏数据已变化，请重新计算",
            ));
        }
        let (AnalysisQuery::Frontier { x, y, budgets, .. }, AnalysisResult::Frontier(frontier)) =
            (query, &report.result)
        else {
            return Err(RuntimeError::InvalidOperation("只有前沿方案可以应用"));
        };
        let point = frontier
            .points
            .get(index)
            .ok_or(RuntimeError::InvalidOperation("没有这个前沿折点"))?;
        let mut budgets = budgets.clone();
        // The ordinary objective already minimises cost. Cap the other axes at
        // the chosen efficient values and retain all user-specified intervals.
        for (metric, value) in [(x, point.x), (y, point.y)] {
            if metric != &Indicator::Cost {
                let cap = budgets
                    .iter()
                    .filter(|b| b.metric == *metric && b.penalty.is_none())
                    .filter_map(|b| b.min)
                    .fold(value, f64::max);
                if let Some(b) = budgets
                    .iter_mut()
                    .find(|b| b.metric == *metric && b.penalty.is_none())
                {
                    // A solution may differ from a lower bound by a few ulps.
                    b.max = Some(b.max.map_or(cap, |max| cap.min(max)));
                } else {
                    budgets.push(Budget {
                        metric: metric.clone(),
                        min: None,
                        max: Some(value),
                        penalty: None,
                    });
                }
            }
        }
        let message = match self {
            Self::Factory(f) => {
                let plan = candidates.then(|| {
                    point
                        .mechanics
                        .iter()
                        .filter_map(|row| match &row.column {
                            PlanColumn::Factory(m) => Some(m.clone()),
                            _ => None,
                        })
                        .collect()
                });
                AppMessage::Factory {
                    project: f.project,
                    factory: f.factory,
                    action: FactoryAction::SetBudgets { budgets, plan },
                }
            }
            Self::Universe(u) => {
                let plan = candidates.then(|| {
                    point
                        .mechanics
                        .iter()
                        .filter_map(|row| match &row.column {
                            PlanColumn::Universe(m) => Some(m.clone()),
                            _ => None,
                        })
                        .collect()
                });
                AppMessage::Universe {
                    project: u.project,
                    universe: u.universe_doc.id,
                    action: UniverseAction::SetBudgets { budgets, plan },
                }
            }
        };
        runtime.dispatch(message)
    }
}
