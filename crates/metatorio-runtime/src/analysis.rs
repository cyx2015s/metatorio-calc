//! Factory-scoped LP analysis. Queries own a snapshot and never change the document.
//! Only an explicitly chosen vertex becomes a set of persisted budgets.

pub mod exchange;
pub mod inspection;
mod linear;
pub(crate) mod metrics;
mod pricing;
mod publication;
pub use publication::AnalysisRun;
mod quotes;
use crate::flow::FlowKey as Key;
pub use crate::flow::Resource;
pub use linear::{LinearIndicator, LinearTerm, Measure};
pub use metrics::{Budget, Indicator};
pub(crate) use metrics::{solve_candidate_budgets, solve_document_budgets};
pub use pricing::{
    BudgetPrice, PriceCoefficient, PriceReport, RecipePrice, RecipeStatus, ShadowPrice,
    TargetPrice, ValueTerm,
};
pub use quotes::{QuoteWindow, RecipeQuotes};

use crate::ExpandedVarId;
use crate::solve::{SolveSnapshot, UniverseSnapshot, check_solve_cancelled};
use crate::{FactoryId, MechanicEntry, MechanicId, ProjectId, Runtime, RuntimeError, UniverseId};
use metatorio_core::{LocalActivity, LocatedMechanic};
use metatorio_production::analysis::{FrontierOptions, Model};
use metatorio_solver::{LpSolution, lp_model::ResolutionError};
use metrics::{Columns, MeasuredGrades};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Hash, JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub enum AnalysisScope {
    Factory(FactoryId),
    Universe(UniverseId),
}

impl AnalysisScope {
    /// The numeric portion alone is not an identity. It is used only by
    /// file ID allocation, where both coordinate systems share a counter.
    pub(crate) fn number(self) -> u64 {
        match self {
            Self::Factory(f) => f.0,
            Self::Universe(u) => u.0,
        }
    }

    pub fn factory(self) -> Option<FactoryId> {
        if let Self::Factory(id) = self {
            Some(id)
        } else {
            None
        }
    }
    pub fn universe(self) -> Option<UniverseId> {
        if let Self::Universe(id) = self {
            Some(id)
        } else {
            None
        }
    }

    /// A resource in this scope must carry a site on each balance.
    pub fn requires_location(self) -> bool {
        matches!(self, Self::Universe(_))
    }
}

impl From<FactoryId> for AnalysisScope {
    fn from(id: FactoryId) -> Self {
        Self::Factory(id)
    }
}

impl From<UniverseId> for AnalysisScope {
    fn from(id: UniverseId) -> Self {
        Self::Universe(id)
    }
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
    #[cfg_attr(feature = "specta", specta(type = crate::editor::PlanSelection))]
    pub column: PlanColumn,
    /// Which parts of the original selection were actually in use. Keep the
    /// unmodified choice available for adoption and later editing.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reception: Option<metatorio_core::modules::ModuleReception>,
    /// An idle configuration may preserve a conversion needed by the plan.
    pub amount: f64,
}

#[derive(Debug, Clone)]
pub enum PlanColumn {
    Factory(LocalActivity),
    Universe(LocatedMechanic),
}

impl PlanColumn {
    /// The exact same borrowed roles used by document rows. A selected
    /// column has neither a persistent row ID nor an enabled flag.
    pub fn parts(
        &self,
    ) -> (
        Option<&metatorio_core::Location>,
        crate::state::read::ReadContent<'_>,
    ) {
        use crate::state::read::ReadContent;
        match self {
            Self::Factory(row) => (None, ReadContent::Local(row.components())),
            Self::Universe(row) => {
                let (location, content) = ReadContent::from_located(row);
                (Some(location), content)
            }
        }
    }

    pub fn local(&self) -> Option<metatorio_core::mechanic::MechanicComponents<'_>> {
        self.parts().1.local()
    }

    pub fn location(&self) -> Option<&metatorio_core::Location> {
        self.parts().0
    }
}

impl Serialize for PlanColumn {
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        let (location, content) = self.parts();
        crate::editor::PlanSelection {
            location: location.cloned(),
            mechanic: content.editor_components(),
        }
        .serialize(s)
    }
}

#[cfg_attr(feature = "specta", derive(specta::Type))]
/// One active external column in native balance units per second (watts
/// for energy). Cost is the signed total, including zero for free sources.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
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

struct AnalysisSearch<'a> {
    store: &'a metatorio_data::store::PrototypeStore,
    pricing: pricing::Rows<'a>,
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
        self.analysis_task(project, scope)?.resolve()
    }
}

impl AnalysisSnapshot {
    /// A read-only provider sees effective values from the same frozen scope
    /// as the candidate plan, never the mutable host or the project default alone.
    pub fn inspection_settings(&self) -> &crate::LocalSettings {
        match self {
            Self::Factory(f) => &f.selected.extensions,
            Self::Universe(u) => &u.selected.extensions,
        }
    }

    /// A report may become stale even though the numerical plan can still
    /// be committed. Check its display inputs only when reading observations.
    pub fn inspections_current(&self, runtime: &Runtime) -> bool {
        self.inspections_match(&runtime.state().read_snapshot())
    }

    pub(crate) fn inspections_match(&self, view: &crate::state::read::ReadSnapshot) -> bool {
        let (project, scope) = match self {
            Self::Factory(f) => (f.project, AnalysisScope::Factory(f.frame().id)),
            Self::Universe(u) => (u.project, AnalysisScope::Universe(u.frame().id)),
        };
        view.inspections_match(project, scope, self.inspection_settings())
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
        let pricing = if quote {
            pricing::Rows::WithOffers
        } else {
            pricing::Rows::Current
        };
        self.analyze_with(candidates, query, progress, &mut enumeration, pricing)
    }

    fn analyze_with(
        &self,
        candidates: bool,
        query: &AnalysisQuery,
        mut progress: impl FnMut(usize, usize),
        enumeration: &mut crate::auto_plan::Enumeration,
        pricing: pricing::Rows<'_>,
    ) -> Result<AnalysisReport, RuntimeError> {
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
            Self::Factory(s) => (&s.store, &s.frame().budgets, false),
            Self::Universe(s) => (&s.store, &s.frame().budgets, true),
        };
        let (axes, limits) = match query {
            AnalysisQuery::Frontier {
                x,
                y,
                budgets,
                budget,
                tolerance,
            } => {
                // Interactive analysis has a bounded work policy. Check it
                // before catalog traversal and candidate enumeration.
                if !(4..=512).contains(budget) || !(1e-10..=0.05).contains(tolerance) {
                    return Err(RuntimeError::InvalidValue(
                        "前沿求解预算应在 4–512，容差应在 1e-10–0.05".into(),
                    ));
                }
                if x.meter() == y.meter() {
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
                (Some([x, y]), budgets)
            }
            _ => (None, saved),
        };
        let metrics = axes
            .into_iter()
            .flatten()
            .chain(limits.iter().map(|b| &b.metric));
        if axes.is_some() {
            linear::validate_definitions(metrics.clone())?;
        }
        crate::validate::indicators(store, metrics.clone(), located)?;
        let mut search = AnalysisSearch {
            store,
            candidates,
            pricing,
            planning_notices: Vec::new(),
        };
        let result = match self {
            Self::Factory(snapshot) => {
                let store = &snapshot.store;
                let project = &snapshot.selected;
                let mut factory = std::borrow::Cow::Borrowed(snapshot.frame());
                let game = snapshot.game_state();
                if candidates || quote {
                    let options = crate::solve::factory_options(snapshot, &game);
                    let context = metatorio_core::Context::new(store, &game);
                    let all = crate::solve::enumerate_factory_candidates(
                        snapshot,
                        &context,
                        &options,
                        MeasuredGrades::new(metrics.clone()),
                        enumeration,
                        |_, _| {},
                    )?;
                    search.planning_notices = all.coverage.notices();
                    search.planning_notices.extend(if candidates {
                        snapshot.planning_notices(&[])
                    } else {
                        snapshot.module_notices()
                    });
                    let factory = factory.to_mut();
                    factory.mechanics = all
                        .mechanics
                        .into_iter()
                        .filter(|mechanic| !quote || mechanic.references().recipe.is_some())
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
                let base = if candidates {
                    factory.as_ref()
                } else {
                    snapshot.frame()
                };
                let build = |doc: &crate::FactoryFrame| {
                    crate::solve::build_enumerated_factory_problem(
                        store,
                        project,
                        doc,
                        &game,
                        doc.direct_targets(),
                        enumeration,
                        None,
                    )
                };
                let (problem, routing) = build(base)?;
                let mut report = analyze(
                    snapshot.revision,
                    Model::new(problem).map_err(|e| search.error(e))?,
                    (Columns::of(base), routing),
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
                        &build(&factory)?.0,
                        &Columns::of(&factory),
                    )?;
                }
                Ok(report)
            }
            Self::Universe(snapshot) => {
                let inputs = snapshot.universe_inputs();
                let expanded = if candidates || quote {
                    let (document, notices) = crate::solve::universe_candidates(
                        &inputs,
                        MeasuredGrades::new(metrics.clone()),
                        enumeration,
                    )?;
                    search.planning_notices = notices;
                    search.planning_notices.extend(if candidates {
                        snapshot.planning_notices(&[])
                    } else {
                        snapshot.module_notices()
                    });
                    Some(document)
                } else {
                    None
                };
                let doc = if candidates {
                    expanded.as_ref().unwrap()
                } else {
                    snapshot.frame()
                };
                check_solve_cancelled()?;
                let build = |doc: &crate::UniverseFrame| {
                    crate::universe::build_universe_problem(
                        &inputs,
                        doc,
                        metrics.clone(),
                        enumeration,
                        None,
                        None,
                    )
                };
                let (problem, routing) = build(doc)?;
                let mut report = analyze(
                    snapshot.revision,
                    Model::new(problem).map_err(|e| search.error(e))?,
                    (Columns::of(doc), routing),
                    search,
                    &doc.budgets,
                    query,
                    &mut progress,
                )?;
                if quote {
                    check_solve_cancelled()?;
                    progress(2, 2);
                    let expanded = expanded.as_ref().unwrap();
                    let (problem, _) = build(expanded)?;
                    pricing::quote_additional(&mut report, &problem, &Columns::of(expanded))?;
                }
                Ok(report)
            }
        };
        check_solve_cancelled()?;
        let mut report = result?;
        if let AnalysisResult::Frontier(frontier) = &mut report.result {
            for usage in frontier.points.iter_mut().flat_map(|p| &mut p.mechanics) {
                if enumeration.compact() {
                    match &mut usage.column {
                        PlanColumn::Factory(row) => enumeration.restore(usage.id, row),
                        PlanColumn::Universe(row) => enumeration.restore_located(usage.id, row),
                    }
                }
                usage.reception = usage
                    .column
                    .local()
                    .and_then(|row| row.restricted_reception(store));
            }
        }
        Ok(report)
    }
}

fn analyze<K: Key>(
    revision: u64,
    mut model: Model<K, ExpandedVarId>,
    (columns, routing): (Columns<'_>, crate::solve::routing::Routing<K>),
    mut search: AnalysisSearch<'_>,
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
            if routing.ambiguous() {
                model
                    .select_face(&routing.exclusive, None)
                    .map_err(|e| search.error(e))?;
                search.planning_notices.push(
                    "混合目标中的燃料或火箭运力可以净输入或净输出。影子价格只适用于当前最优解的流向。".into(),
                );
            }
            let s = model.sensitivity().map_err(|e| search.error(e))?;
            let mut prices = pricing::price(
                &model,
                &columns,
                &routing.fuel,
                s,
                current,
                &metrics,
                search.pricing,
            )?;
            // Generated columns and manual additions already represent installed
            // equipment. Match the current editable rows on the same basis.
            if !search.candidates {
                for row in &mut prices.recipes {
                    if let std::borrow::Cow::Owned(active) =
                        row.modules.installed(search.store, &row.machine.id)
                    {
                        row.modules = active;
                    }
                }
            }
            AnalysisResult::RecipeLoss(prices)
        }
        AnalysisQuery::Frontier {
            x,
            y,
            budgets,
            budget,
            tolerance,
        } => {
            let metrics = columns.constrain(&mut model, budgets)?;
            let x = columns.metric(&model, x)?;
            let y = columns.metric(&model, y)?;
            if routing.ambiguous() {
                search.planning_notices.push("混合目标中的燃料或火箭运力可以净输入或净输出。只展示加权优化找到的可行点，两点之间不保证可行。每次优化可能需要分别求解多个流向。".into());
            }
            let frontier = model
                .supported_frontier(
                    &x,
                    &y,
                    FrontierOptions {
                        budget: *budget,
                        tolerance: *tolerance,
                    },
                    &routing.exclusive,
                    progress,
                )
                .map_err(|e| search.error(e))?;
            let conversions = search
                .candidates
                .then(|| crate::solve::support::ConversionSupport::collect(model.data(), &routing))
                .transpose()?;
            let mut previous: Option<(f64, f64)> = None;
            let mut points = Vec::with_capacity(frontier.points.len());
            for p in frontier.points {
                check_solve_cancelled()?;
                let exchange = previous
                    .filter(|_| !routing.ambiguous())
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
                    mechanics: plan_usage(&model, &columns, sol, conversions.as_ref()),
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
                    binding: model
                        .binding(sol)
                        .filter(|k| !k.flow().internal())
                        .map(Key::resource)
                        .collect(),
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

fn plan_usage<K: Key>(
    model: &Model<K, ExpandedVarId>,
    columns: &Columns<'_>,
    sol: &LpSolution,
    conversions: Option<&crate::solve::support::ConversionSupport<K>>,
) -> Vec<PlanUsage> {
    let conversions = conversions.filter(|c| !c.is_empty());
    let mut covered = std::collections::HashSet::new();
    let mut active_aux = std::collections::HashSet::new();
    let mut usage = Vec::new();
    for (r, amount) in model.activities(sol) {
        if amount <= 0. {
            continue;
        }
        if let Some((id, origin)) = columns.get(r) {
            if conversions.is_some() {
                covered.extend(model.data().flows[r].coefficients.keys());
            }
            usage.push(PlanUsage {
                id,
                column: origin.owned(),
                reception: None,
                amount,
            });
        } else if conversions.is_some() {
            active_aux.insert(r);
        }
    }
    // Preserve the point's actual conversion support without solving a second
    // LP per vertex or doing a new solve under the editor's transaction lock.
    for (grade, witness) in conversions
        .into_iter()
        .flat_map(|c| c.needed(|id| active_aux.contains(id)))
    {
        if !covered.contains(grade) {
            let (id, origin) = columns.get(witness).expect("physical conversion witness");
            covered.extend(model.data().flows[witness].coefficients.keys());
            usage.push(PlanUsage {
                id,
                column: origin.owned(),
                reception: None,
                amount: 0.,
            });
        }
    }
    usage
}
