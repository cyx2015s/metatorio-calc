//! Factory-scoped LP analysis. Queries own a snapshot and never change the document.
//! Only an explicitly chosen vertex becomes a set of persisted budgets.

pub mod exchange;
mod linear;
mod loads;
pub(crate) mod metrics;
mod pricing;
mod quotes;
pub use linear::{LinearIndicator, LinearTerm, Measure};
pub use loads::{EquipmentDelta, SolvedLoads};
pub use metrics::{Budget, Indicator, Resource};
pub(crate) use metrics::{solve_candidate_budgets, solve_factory_budgets, solve_universe_budgets};
pub use pricing::{
    BudgetPrice, PriceCoefficient, PriceReport, RecipePrice, RecipeStatus, ShadowPrice,
    TargetPrice, ValueTerm,
};
pub use quotes::{QuoteWindow, RecipeQuotes};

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
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Hash, JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub enum AnalysisScope {
    Factory(FactoryId),
    Universe(UniverseId),
}

#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "kebab-case", deny_unknown_fields)]
pub enum AnalysisQuery {
    /// Prices reflect the current cost objective and all persisted budgets.
    RecipeLoss,
    /// Quote additional reachable recipes with the unmodified factory's prices.
    RecipeQuotes,
    /// A query replaces existing budgets in the preview only.
    Frontier {
        x: Indicator,
        y: Indicator,
        #[serde(deserialize_with = "metrics::requested_budgets")]
        #[cfg_attr(feature = "specta", specta(type = Vec<Budget>))]
        budgets: Vec<Budget>,
        budget: usize,
        tolerance: f64,
    },
}

#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct AnalysisRequest {
    pub project: ProjectId,
    pub scope: AnalysisScope,
    /// Enumerate once, with the project's planning preferences and strict supply.
    pub candidates: bool,
    pub query: AnalysisQuery,
}

impl AnalysisRequest {
    /// Decode a standalone request without silently rounding tiny nonzero
    /// bounds to zero or dropping unrecognized constraints.
    pub fn parse(json: &str) -> Result<Self, RuntimeError> {
        crate::solve::strict_input(json)
    }
}

#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Clone, Serialize)]
pub struct AnalysisReport {
    pub revision: u64,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub planning_notices: Vec<String>,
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
    /// Optional read-only observations. Never consulted by apply or solve.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub inspections: Vec<PlanInspection>,
}

#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Clone, Serialize)]
pub struct PlanInspection {
    pub id: String,
    pub title: String,
    pub facts: Vec<InspectionFact>,
    pub notes: Vec<String>,
}

#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Clone, Serialize)]
pub struct InspectionFact {
    pub label: String,
    pub value: f64,
    pub unit: String,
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
    /// A zero-load configuration can preserve a cooling temperature in a candidate plan.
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

#[derive(Default)]
struct AnalysisSearch<'a> {
    values: Option<&'a mut crate::auto_plan::RecipeValues>,
    candidates: bool,
    planning_notices: Vec<String>,
}

impl AnalysisSearch<'_> {
    fn error(&self, error: ResolutionError) -> RuntimeError {
        // Quotes use the current factory's duals. Infeasibility of that
        // base problem cannot be caused by the additional candidate set.
        let candidate_failure = self.candidates && matches!(error, ResolutionError::Infeasible);
        match analysis_error(error) {
            RuntimeError::InvalidValue(message) if candidate_failure => RuntimeError::InvalidValue(
                crate::auto_plan::with_planning_notices(message, &self.planning_notices),
            ),
            other => other,
        }
    }
}

impl Runtime {
    pub fn analysis_snapshot(
        &self,
        project: ProjectId,
        scope: AnalysisScope,
    ) -> Result<AnalysisSnapshot, RuntimeError> {
        Ok(self.analysis_task(project, scope)?.resolve()?.into_inner())
    }
}

impl AnalysisSnapshot {
    /// A read-only provider sees effective values from the same frozen scope
    /// as the candidate plan, never the mutable host or the project default alone.
    pub fn inspection_settings(&self) -> &crate::settings::InspectionSettings {
        match self {
            Self::Factory(f) => &f.project_doc.inspection_settings,
            Self::Universe(u) => &u.project_doc.inspection_settings,
        }
    }

    /// A report may become stale even though the numerical plan can still
    /// be committed. Check its display inputs only when reading observations.
    pub fn inspections_current(&self, runtime: &Runtime) -> bool {
        self.inspections_match(&runtime.state.read_snapshot())
    }

    pub(crate) fn inspections_match(&self, view: &crate::state::read::ReadSnapshot) -> bool {
        let (project, scope) = match self {
            Self::Factory(f) => (f.project, AnalysisScope::Factory(f.factory)),
            Self::Universe(u) => (u.project, AnalysisScope::Universe(u.universe_doc.id)),
        };
        view.inspections_match(project, scope, self.inspection_settings())
    }

    pub fn current(&self, runtime: &Runtime) -> bool {
        self.current_at(runtime, None)
    }

    pub fn analyze(
        &self,
        candidates: bool,
        query: &AnalysisQuery,
        progress: impl FnMut(usize, usize),
    ) -> Result<AnalysisReport, RuntimeError> {
        // The eager API intentionally remains an independent, physical
        // baseline. A large candidate price request should use the book.
        let quote = matches!(query, AnalysisQuery::RecipeQuotes);
        let mut enumeration = if candidates && matches!(query, AnalysisQuery::Frontier { .. }) {
            crate::auto_plan::Enumeration::for_solve()
        } else {
            crate::auto_plan::Enumeration::physical_rows(quote)
        };
        self.analyze_with(candidates, query, progress, &mut enumeration, None)
            .map(|(report, _)| report)
    }

    fn analyze_with(
        &self,
        candidates: bool,
        query: &AnalysisQuery,
        mut progress: impl FnMut(usize, usize),
        enumeration: &mut crate::auto_plan::Enumeration,
        values: Option<&mut crate::auto_plan::RecipeValues>,
    ) -> Result<(AnalysisReport, metatorio_core::Accessibility), RuntimeError> {
        check_solve_cancelled()?;
        progress(0, 0);
        let quote = matches!(query, AnalysisQuery::RecipeQuotes);
        if candidates && quote {
            return Err(RuntimeError::InvalidValue(
                "试算候选时须沿用当前工厂的影子价格，请关闭候选重算".into(),
            ));
        }
        // Frontier requests replace the saved budgets for this query. Check
        // the actual definitions against this snapshot, including reloads.
        let (store, saved, located) = match self {
            Self::Factory(s) => (&s.store, &s.factory_doc.budgets, false),
            Self::Universe(s) => (&s.store, &s.universe_doc.budgets, true),
        };
        if let AnalysisQuery::Frontier { x, y, budgets, .. } = query {
            linear::validate_definitions(
                [x, y].into_iter().chain(budgets.iter().map(|b| &b.metric)),
            )?;
            crate::validate::indicators(
                store,
                [x, y].into_iter().chain(budgets.iter().map(|b| &b.metric)),
                located,
            )?;
        } else {
            crate::validate::indicators(store, saved.iter().map(|b| &b.metric), located)?;
        }
        let mut search = AnalysisSearch {
            candidates,
            values,
            ..Default::default()
        };
        let access = match self {
            Self::Factory(s) => s.resolve_accessibility(),
            Self::Universe(s) => s.resolve_accessibility(),
        };
        let result = match self {
            Self::Factory(snapshot) => {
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
                        enumeration,
                        |_, _| {},
                    )?;
                    search.planning_notices = all.machine_search.notices();
                    search.planning_notices.extend(if candidates {
                        snapshot.planning_notices(&access, &[])
                    } else {
                        snapshot.beacon_notices()
                    });
                    factory.mechanics = all
                        .mechanics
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
                let targets = crate::solve::inputs::targets(&factory.targets);
                let base = if candidates {
                    &factory
                } else {
                    &snapshot.factory_doc
                };
                let build = |doc| {
                    crate::solve::build_enumerated_factory_problem(
                        store,
                        project,
                        doc,
                        &game,
                        targets.clone(),
                        enumeration,
                    )
                    .map(|(problem, _)| problem)
                };
                let mut report = analyze(
                    snapshot.revision,
                    Model::new(build(base)?).map_err(|e| search.error(e))?,
                    Columns::factory(base),
                    search,
                    &base.budgets,
                    query,
                    &mut progress,
                )?;
                if quote {
                    check_solve_cancelled()?;
                    progress(2, 2);
                    pricing::quote_additional(
                        &mut report,
                        &build(&factory)?,
                        &Columns::factory(&factory),
                    )?;
                }
                Ok(report)
            }
            Self::Universe(snapshot) => {
                let expanded = if candidates || quote {
                    let (document, notices) = crate::solve::universe_candidates(
                        &snapshot.store,
                        &snapshot.project_doc,
                        &snapshot.universe_doc,
                        &access,
                        enumeration,
                    )?;
                    search.planning_notices = notices;
                    search.planning_notices.extend(if candidates {
                        snapshot.planning_notices(&access, &[])
                    } else {
                        snapshot.beacon_notices()
                    });
                    Some(document)
                } else {
                    None
                };
                let doc = if candidates {
                    expanded.as_ref().unwrap()
                } else {
                    &snapshot.universe_doc
                };
                check_solve_cancelled()?;
                let build = |doc: &crate::UniverseDocument| {
                    let (axes, limits) = match query {
                        AnalysisQuery::Frontier { x, y, budgets, .. } => (Some([x, y]), budgets),
                        _ => (None, &doc.budgets),
                    };
                    crate::universe::build_universe_problem_with_metrics(
                        &snapshot.store,
                        &snapshot.project_doc,
                        doc,
                        &access,
                        axes.into_iter()
                            .flatten()
                            .chain(limits.iter().map(|b| &b.metric)),
                        enumeration,
                    )
                    .map_err(RuntimeError::InvalidValue)
                };
                let (problem, ids, _) = build(doc)?;
                let mut report = analyze(
                    snapshot.revision,
                    Model::new(problem).map_err(|e| search.error(e))?,
                    Columns::universe(&doc.enabled_by_id()?, &ids),
                    search,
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
                        &Columns::universe(&expanded.enabled_by_id()?, &ids),
                    )?;
                }
                Ok(report)
            }
        };
        check_solve_cancelled()?;
        let mut report = result?;
        if enumeration.compact()
            && let AnalysisResult::Frontier(frontier) = &mut report.result
        {
            for usage in frontier.points.iter_mut().flat_map(|p| &mut p.mechanics) {
                match &mut usage.column {
                    PlanColumn::Factory(row) => enumeration.restore(usage.id, row),
                    PlanColumn::Universe(row) => enumeration.restore_located(usage.id, row),
                }
            }
        }
        Ok((report, access))
    }
}

fn analyze<K: Key, R: ItemIdent>(
    revision: u64,
    mut model: Model<K, R>,
    columns: Columns<R>,
    search: AnalysisSearch<'_>,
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
            let s = model.sensitivity().map_err(|e| search.error(e))?;
            AnalysisResult::RecipeLoss(pricing::price(
                &model,
                &columns,
                s,
                current,
                &metrics,
                search.values,
            )?)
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
                .map_err(|e| search.error(e))?;
            let cooling = search
                .candidates
                .then(|| {
                    crate::solve::support::TemperatureSupport::collect(model.data(), |id| {
                        columns.0.contains_key(id)
                    })
                })
                .transpose()?;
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
                    mechanics: plan_usage(&model, &columns, sol, cooling.as_ref()),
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
                    inspections: Vec::new(),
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
        planning_notices: search.planning_notices,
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
    cooling: Option<&crate::solve::support::TemperatureSupport<K, R>>,
) -> Vec<PlanUsage> {
    let cooling = cooling.filter(|c| !c.is_empty());
    let mut covered = std::collections::HashSet::new();
    let mut active_aux = std::collections::HashSet::new();
    let mut usage = metatorio_solver::AIndexMap::<MechanicId, PlanUsage>::default();
    for (r, amount) in model.activities(sol) {
        if amount <= 0. {
            continue;
        }
        if let Some(&(id, origin)) = columns.0.get(r) {
            if cooling.is_some() {
                covered.extend(model.data().flows[r].coefficients.keys());
            }
            usage
                .entry(id)
                .or_insert_with(|| PlanUsage {
                    id,
                    column: origin.owned(),
                    amount: 0.,
                })
                .amount += amount;
        } else if cooling.is_some() {
            active_aux.insert(r);
        }
    }
    // Preserve the point's actual conversion support without solving a second
    // LP per vertex or doing a new solve under the editor's transaction lock.
    for (grade, witness) in cooling
        .into_iter()
        .flat_map(|c| c.needed(|id| active_aux.contains(id)))
    {
        if !covered.contains(grade) {
            let (id, origin) = columns.0[witness];
            covered.extend(model.data().flows[witness].coefficients.keys());
            usage.entry(id).or_insert_with(|| PlanUsage {
                id,
                column: origin.owned(),
                amount: 0.,
            });
        }
    }
    usage.into_values().collect()
}

impl crate::solve::FixedSnapshot<AnalysisSnapshot> {
    /// Keep the worker's seal through publication. Dereferencing to the public
    /// AnalysisSnapshot before applying would require a full comparison.
    pub fn apply(
        &self,
        runtime: &mut Runtime,
        candidates: bool,
        query: &AnalysisQuery,
        report: &AnalysisReport,
        index: usize,
    ) -> Result<DispatchResult, RuntimeError> {
        self.apply_with_expected_budgets(runtime, candidates, query, report, index, None)
    }

    pub fn apply_with_expected_budgets(
        &self,
        runtime: &mut Runtime,
        candidates: bool,
        query: &AnalysisQuery,
        report: &AnalysisReport,
        index: usize,
        expected: Option<Vec<Budget>>,
    ) -> Result<DispatchResult, RuntimeError> {
        self.checked(self.current(runtime))?
            .apply_current(runtime, candidates, query, report, index, expected)
    }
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
        self.apply_with_expected_budgets(runtime, candidates, query, report, index, None)
    }

    /// The editor can have started before this snapshot. Check that earlier
    /// budget baseline in the same transaction as the plan and axis caps.
    pub fn apply_with_expected_budgets(
        &self,
        runtime: &mut Runtime,
        candidates: bool,
        query: &AnalysisQuery,
        report: &AnalysisReport,
        index: usize,
        expected: Option<Vec<Budget>>,
    ) -> Result<DispatchResult, RuntimeError> {
        self.checked(self.current(runtime))?
            .apply_current(runtime, candidates, query, report, index, expected)
    }

    fn checked(&self, current: bool) -> Result<&Self, RuntimeError> {
        current
            .then_some(self)
            .ok_or(RuntimeError::InvalidOperation(
                "分析后工厂、项目或游戏数据已变化，请重新计算",
            ))
    }

    fn apply_current(
        &self,
        runtime: &mut Runtime,
        candidates: bool,
        query: &AnalysisQuery,
        report: &AnalysisReport,
        index: usize,
        expected: Option<Vec<Budget>>,
    ) -> Result<DispatchResult, RuntimeError> {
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
                    action: FactoryAction::SetBudgets {
                        budgets,
                        expected,
                        plan,
                    },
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
                    action: UniverseAction::SetBudgets {
                        budgets,
                        expected,
                        plan,
                    },
                }
            }
        };
        runtime.dispatch(message)
    }
}
