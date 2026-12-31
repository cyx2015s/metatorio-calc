//! Factorio's optional planning contract. A provider gets an immutable task,
//! not a Runtime or a document writer. It can compare several feasible
//! supports and return one. The host keeps ownership of the physical rows,
//! objective, budgets, verification and publication guard.
use super::*;
use crate::analysis::{Budget, metrics::Origin};
use crate::state::ProductionPlan;
use metatorio_games::{Capability, Games, Provider, Service};
use metatorio_solver::IndexKey;
use std::marker::PhantomData;

pub use super::publication::PlanSource;

impl<'a> PlanSource<'a> {
    /// Automatic planning inherits the saved orders and budgets. A candidate
    /// frontier has its own budgets, but the same replacement rules.
    pub(crate) fn check_automatic(self) -> Result<(), RuntimeError> {
        fn check<F: crate::flow::FlowKey>(
            store: &PrototypeStore,
            r: &Requirements<F>,
            located: bool,
        ) -> Result<(), RuntimeError> {
            if r.targets.is_empty() && r.target_expressions.is_empty() && r.budgets.is_empty() {
                // An empty request never reaches assembly. Keep price errors visible.
                crate::supply::explicit_prices(&r.external_inputs)?;
                return Err(RuntimeError::InvalidOperation(
                    "自动规划需要生产目标、目标表达式或预算",
                ));
            }
            crate::validate::validate_budgets(store, &r.budgets, located)
        }
        let store = &self.inputs().0.store;
        match self {
            Self::Factory(f) => {
                check(store, f.frame(), false)?;
                crate::validate::frame_profile(store, f.frame(), false)?;
            }
            Self::Universe(u) => {
                check(store, u.frame(), true)?;
                crate::validate::frame_profile(store, u.frame(), false)?;
            }
        }
        self.check_replacement()
    }

    /// An enabled authored operation whose provider revision disappeared
    /// requires an explicit repair or disable even in replacement mode.
    /// Preserved rows survive at zero load, so all of them must still work.
    pub(super) fn check_replacement(self) -> Result<(), RuntimeError> {
        let (inputs, _) = self.inputs();
        let store = &inputs.store;
        let preserve = inputs.selected.planning.preserve_existing_mechanics;
        let check = |row: crate::state::read::ReadRow<'_>| match row.local() {
            Some(fields) if preserve || fields.process.is_some() => {
                crate::validate::configured_components(store, row.id, fields)
            }
            None if preserve => crate::validate::check_profile_content(store, row),
            _ => Ok(()),
        };
        match self {
            Self::Factory(f) => f.frame().enabled_rows().try_for_each(check),
            Self::Universe(u) => u.frame().enabled_rows().try_for_each(check),
        }
    }

    #[cfg(feature = "highs")]
    pub(crate) fn budgets(self) -> &'a [crate::analysis::Budget] {
        match self {
            Self::Factory(f) => &f.frame().budgets,
            Self::Universe(u) => &u.frame().budgets,
        }
    }
}

/// Which candidate model actually produced the plan. An optimized request
/// can fall back to an explicit model. Never infer this from column counts.
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "kebab-case")]
pub enum PlanMethod {
    Enumerated,
    Compact,
    Selected,
    ColumnGeneration {
        pricing: String,
        added_columns: usize,
        phase1_rounds: usize,
        phase2_rounds: usize,
    },
}

impl PlanMethod {
    pub(super) fn enumerated(selected: bool, compact: bool) -> Self {
        if selected {
            Self::Selected
        } else if compact {
            Self::Compact
        } else {
            Self::Enumerated
        }
    }
}

#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PlanSummary {
    pub method: PlanMethod,
    /// Objective before extracting the physical support.
    pub objective: f64,
    /// Dimensions and backend of the candidate LP or final restricted master.
    pub model: metatorio_solver::SolveReport,
    /// Physical process columns submitted in that model, excluding sources,
    /// sinks, conversions, slacks and other auxiliary variables.
    pub candidates: usize,
    /// Proposed production rows after verification. Excludes any extra
    /// zero-load configurations retained to make conversions replayable.
    pub candidates_used: usize,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct AutoPlanReport {
    pub plan: PlanSummary,
    pub planning_notices: Vec<String>,
    pub conversion_witnesses: usize,
}

/// An explicit candidate matrix never needs a per-editor solution. Keep its
/// own column order and solver report until the physical support is certified.
pub(super) struct CandidateModel<'a, K: IndexKey> {
    pub problem: BalanceModel<K, ExpandedVarId>,
    pub routing: routing::Routing<K>,
    pub budgets: &'a [Budget],
    pub method: PlanMethod,
    pub planning_notices: Vec<String>,
}

/// Planning and support replay ask the same question, including any
/// exclusive assignments. Only a published solve needs a billing receipt.
pub(super) fn solve_support<'a, K: crate::flow::FlowKey>(
    problem: BalanceModel<K, ExpandedVarId>,
    routing: &routing::Routing<K>,
    budgets: &[Budget],
    origin: impl Fn(MechanicId) -> Result<Origin<'a>, RuntimeError>,
    progress: impl FnMut(metatorio_production::ProblemSize),
) -> Result<ProductionSolution<K, ExpandedVarId>, RuntimeError> {
    let solution = if budgets.is_empty() && !routing.ambiguous() {
        problem.solve_support_with_progress(progress)
    } else {
        crate::analysis::solve_candidate_budgets(
            problem,
            budgets,
            &routing.exclusive,
            origin,
            progress,
        )?
    };
    check_solve_cancelled()?;
    if let ProductionSolution::Solved { prim, .. } = &solution {
        routing.fuel.assign(prim, None)?;
    }
    Ok(solution)
}

impl<K: crate::flow::FlowKey> CandidateModel<'_, K> {
    pub(super) fn solve<'a, M: Clone + 'a>(
        self,
        mut progress: impl FnMut(AutoPlanProgress),
        candidate: impl Fn(MechanicId) -> Result<&'a M, RuntimeError>,
        restore: impl Fn(MechanicId, &mut M),
        failure: impl FnOnce(FailureReason, String, Vec<K>, Vec<K>) -> crate::Diagnostic,
        certify: impl FnOnce(&mut Vec<M>, &[M], support::Expected) -> Result<usize, RuntimeError>,
    ) -> Result<(Vec<M>, AutoPlanReport), RuntimeError>
    where
        Origin<'a>: From<&'a M>,
    {
        // Count the physical prefix. A retained draft without a column
        // is not a candidate and conversions do not inflate coverage.
        let physical_columns = self
            .problem
            .flows
            .partition_point(|id, _| id.mechanic().is_some());
        let conversions = support::ConversionSupport::collect(&self.problem, &self.routing)?;
        check_solve_cancelled()?;
        let solution = solve_support(
            self.problem,
            &self.routing,
            self.budgets,
            |id| candidate(id).map(Origin::from),
            |size| progress(AutoPlanProgress::sized(AutoPlanStage::Solving, size)),
        )?;
        let (prim, model, cost) = match solution {
            ProductionSolution::Solved {
                prim, report, cost, ..
            } => (prim, report, cost),
            ProductionSolution::NotSolved {
                reason,
                description,
                mut no_provider,
                mut no_consumer,
            } => {
                no_provider.retain(|key| !key.flow().internal());
                no_consumer.retain(|key| !key.flow().internal());
                let mut diagnostic = failure(reason, description, no_provider, no_consumer);
                diagnostic.message = crate::auto_plan::with_planning_notices(
                    diagnostic.message,
                    &self.planning_notices,
                );
                return Err(RuntimeError::Diagnostic(Box::new(diagnostic)));
            }
        };
        let (mut used, witnesses) = conversions.select(&prim, |id| {
            let mut row = candidate(id)?.clone();
            restore(id, &mut row);
            Ok(row)
        })?;
        let expected = support::Expected {
            cost,
            verify_support: self.method == PlanMethod::Selected || prim.values().any(|&x| x < 0.),
        };
        drop(prim);
        let candidates_used = used.len();
        let conversion_witnesses = certify(&mut used, &witnesses, expected)?;
        let report = AutoPlanReport {
            conversion_witnesses,
            planning_notices: self.planning_notices,
            plan: PlanSummary {
                method: self.method,
                objective: cost,
                model,
                candidates: physical_columns,
                candidates_used,
            },
        };
        Ok((used, report))
    }
}

#[cfg(feature = "highs")]
impl AutoPlanReport {
    pub(super) fn generated(
        stats: crate::column_gen::ColumnGenStats,
        pricing: &str,
        rows: usize,
        objective: f64,
    ) -> Self {
        Self {
            planning_notices: stats.planning_notices,
            conversion_witnesses: stats.conversion_witnesses,
            plan: PlanSummary {
                method: PlanMethod::ColumnGeneration {
                    pricing: pricing.into(),
                    added_columns: stats.added_columns,
                    phase1_rounds: stats.phase1_rounds,
                    phase2_rounds: stats.phase2_rounds,
                },
                objective,
                model: metatorio_solver::SolveReport {
                    solver: metatorio_solver::LpSolver::Highs,
                    columns: metatorio_solver::ColumnCounts {
                        total: stats.final_cols,
                        nonzero: stats.nonzero_cols,
                    },
                },
                candidates: stats.candidate_cols,
                candidates_used: rows - stats.conversion_witnesses,
            },
        }
    }
}

pub struct Planning;

impl Capability for Planning {
    const GAME: &'static str = crate::factorio::ID;
    const ID: &'static str = "plan";
    type Provider = dyn Planner;
}

pub trait Planner: Send + Sync {
    fn plan<'a>(&self, job: Job<'a>) -> Result<Verified<'a>, RuntimeError>;
}

pub fn install_service(app: &mut ecs_app::App) {
    app.provide::<Service>(
        Service::proposal::<Planning>("自动规划", "在独立快照上选择可行生产方式，核对后一次写入")
            .requires::<crate::auto_plan::candidates::Candidates>(),
    );
}

pub fn install_providers(app: &mut ecs_app::App) {
    app.provide::<Provider>(
        Provider::new::<Planning>(
            "optimize",
            "生产成本最小化",
            "支持时使用列生成，否则求解完整模型",
            Arc::new(Optimize),
        )
        .preferred(),
    );
    app.provide::<Provider>(Provider::new::<Planning>(
        "physical",
        "全量物理枚举",
        "显式展开所有候选，不合并等效的插件组合，适合小规模对照",
        Arc::new(Physical),
    ));
}

pub struct Optimize;
impl Planner for Optimize {
    fn plan<'a>(&self, mut job: Job<'a>) -> Result<Verified<'a>, RuntimeError> {
        job.minimize()
    }
}

pub struct Physical;
impl Planner for Physical {
    fn plan<'a>(&self, mut job: Job<'a>) -> Result<Verified<'a>, RuntimeError> {
        job.physical()
    }
}

/// One provider call per planning request. Results cannot outlive the
/// originating request or be manufactured from serialized rows.
pub struct Job<'a> {
    source: PlanSource<'a>,
    progress: &'a mut dyn FnMut(AutoPlanProgress),
}

pub struct Verified<'a> {
    // Only Job::evaluate can issue this result. Keep the request lifetime
    // invariant, so a planner cannot retag a result from an enclosing call.
    request: PhantomData<fn(&'a ()) -> &'a ()>,
    rows: ProductionPlan,
    report: AutoPlanReport,
}

impl Verified<'_> {
    pub fn cost(&self) -> f64 {
        self.report.plan.objective
    }

    pub fn report(&self) -> &AutoPlanReport {
        &self.report
    }
}

/// The physical candidates for exactly one request. Selection uses
/// zero-based positions in this batch, never document or entity IDs.
#[derive(Clone, Copy)]
pub enum Candidates<'a> {
    Factory(&'a [LocalActivity]),
    Universe(&'a [crate::UniverseMechanicEntry]),
}

impl<'a> Job<'a> {
    pub fn source(&self) -> PlanSource<'a> {
        self.source
    }

    pub fn accessibility(&self) -> &Accessibility {
        self.source.inputs().0.resolve_accessibility()
    }

    /// The normal optimized path. Pricing and family generation are
    /// independently selected from the same frozen game registry.
    pub fn minimize(&mut self) -> Result<Verified<'a>, RuntimeError> {
        self.evaluate(Search::Optimized)
    }

    /// Materialize every physical configuration, including equal effects.
    pub fn physical(&mut self) -> Result<Verified<'a>, RuntimeError> {
        self.evaluate(Search::Physical)
    }

    /// Solve a proposed physical support. The callback runs once on the
    /// whole batch. The host restores mandatory rows, checks indices, and
    /// reports the restricted search even if it found a feasible solution.
    /// This option intentionally materializes physical configurations.
    pub fn select(
        &mut self,
        choose: impl FnOnce(Candidates<'_>) -> Result<Vec<usize>, String>,
    ) -> Result<Verified<'a>, RuntimeError> {
        self.evaluate(Search::Select(Box::new(choose)))
    }

    fn evaluate(&mut self, search: Search<'_>) -> Result<Verified<'a>, RuntimeError> {
        let (rows, report) = match self.source {
            PlanSource::Factory(f) => {
                let (rows, report) =
                    with_planning_notices(plan_factory(f, &mut *self.progress, search), |rows| {
                        f.planning_notices(rows)
                    })?;
                (ProductionPlan::Factory(f.frame().id, rows), report)
            }
            PlanSource::Universe(u) => {
                let (rows, report) =
                    with_planning_notices(plan_universe(u, &mut *self.progress, search), |rows| {
                        u.planning_notices(rows)
                    })?;
                (ProductionPlan::Universe(u.frame().id, rows), report)
            }
        };
        Ok(Verified {
            request: PhantomData,
            rows,
            report,
        })
    }
}

type Select<'a> = Box<dyn FnOnce(Candidates<'_>) -> Result<Vec<usize>, String> + 'a>;

pub(super) enum Search<'a> {
    Optimized,
    Physical,
    Select(Select<'a>),
}

impl Search<'_> {
    pub(super) fn enumeration(&self) -> Enumeration {
        match self {
            Self::Optimized => Enumeration::for_solve(),
            _ => Enumeration::exhaustive(),
        }
    }

    pub(super) fn factory(
        self,
        rows: &mut Vec<LocalActivity>,
        snapshot: &SolveSnapshot,
        ctx: &Context<'_>,
        notes: &mut Vec<String>,
    ) -> Result<(), RuntimeError> {
        if let Self::Select(select) = self {
            let indices = select(Candidates::Factory(rows)).map_err(RuntimeError::InvalidValue)?;
            restrict(rows, indices, notes)?;
            if snapshot.selected.planning.preserve_existing_mechanics {
                include_existing_candidates(ctx, rows, snapshot.frame());
            }
        }
        Ok(())
    }

    pub(super) fn universe(
        self,
        rows: &mut Vec<crate::UniverseMechanicEntry>,
        snapshot: &UniverseSnapshot,
        ctx: &Context<'_>,
        notes: &mut Vec<String>,
    ) -> Result<(), RuntimeError> {
        if let Self::Select(select) = self {
            let indices = select(Candidates::Universe(rows)).map_err(RuntimeError::InvalidValue)?;
            restrict(rows, indices, notes)?;
            if snapshot.selected.planning.preserve_existing_mechanics {
                for mechanic in
                    crate::auto_plan::existing::additional_located(ctx, snapshot.frame(), rows)
                {
                    rows.push(crate::UniverseMechanicEntry {
                        id: MechanicId(0),
                        enabled: true,
                        mechanic,
                    });
                }
            }
            // The local LP uses a dense one-based range, even after omission.
            for (i, row) in rows.iter_mut().enumerate() {
                row.id = MechanicId(i as u64 + 1);
            }
        }
        Ok(())
    }
}

fn restrict<T>(
    rows: &mut Vec<T>,
    indices: Vec<usize>,
    notes: &mut Vec<String>,
) -> Result<(), RuntimeError> {
    check_solve_cancelled()?;
    let mut keep = vec![false; rows.len()];
    for i in indices {
        let Some(slot) = keep.get_mut(i) else {
            return Err(RuntimeError::InvalidValue(format!(
                "规划器返回的候选位置 {i} 越界"
            )));
        };
        if std::mem::replace(slot, true) {
            return Err(RuntimeError::InvalidValue(format!(
                "规划器重复选择候选位置 {i}"
            )));
        }
    }
    let original = rows.len();
    let mut keep = keep.into_iter();
    rows.retain(|_| keep.next().expect("one decision per row"));
    if rows.len() < original {
        notes.push(format!("规划器从 {original} 个物理候选中选取 {} 个，再加入要求保留的机制。最优性只针对所选集合。", rows.len()));
    }
    Ok(())
}

/// Refuse requests before creating a project, accepting an async job or
/// invoking the provider. The provider is selected again on the task itself.
pub fn check_available(games: &Games) -> Result<(), String> {
    games.select::<Planning>(None).map(|_| ())
}

pub(super) fn run(
    source: PlanSource<'_>,
    progress: impl FnMut(AutoPlanProgress),
) -> Result<(ProductionPlan, AutoPlanReport), RuntimeError> {
    check_solve_cancelled()?;
    let (inputs, _) = source.inputs();
    let planner = inputs
        .games
        .select::<Planning>(None)
        .map_err(RuntimeError::InvalidValue)?;
    run_with(source, planner.provider, progress)
}

pub(super) fn run_with(
    source: PlanSource<'_>,
    planner: &dyn Planner,
    mut progress: impl FnMut(AutoPlanProgress),
) -> Result<(ProductionPlan, AutoPlanReport), RuntimeError> {
    check_solve_cancelled()?;
    source.check_automatic()?;
    // Planner::plan must work for every lifetime of this local borrow,
    // independent of both the provider and the longer-lived snapshot.
    let verified = planner.plan(Job {
        source,
        progress: &mut progress,
    })?;
    check_solve_cancelled()?;
    Ok((verified.rows, verified.report))
}
