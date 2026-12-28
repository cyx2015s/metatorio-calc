//! Factorio's optional planning contract. A provider gets an immutable task,
//! not a Runtime or a document writer. It can compare several feasible
//! supports and return one. The host keeps ownership of the physical rows,
//! objective, budgets, verification and publication guard.
use super::*;
use crate::state::ProductionPlan;
use metatorio_games::{Capability, Games, Provider, Service};

pub use super::publication::PlanSource;

impl<'a> PlanSource<'a> {
    /// Planning replaces operations. Solving a fixed factory or analysing
    /// its activities has no such precondition.
    pub(crate) fn requested_budgets(self) -> Result<&'a [crate::analysis::Budget], RuntimeError> {
        fn check<F: crate::flow::FlowKey>(
            r: &Requirements<F>,
        ) -> Result<&[crate::analysis::Budget], RuntimeError> {
            if r.targets.is_empty() && r.target_expressions.is_empty() && r.budgets.is_empty() {
                // When assembly won't run, report corrupt prices before the
                // empty-request hint, just as for an ordinary calculation.
                crate::supply::explicit_prices(&r.external_inputs)?;
                return Err(RuntimeError::InvalidOperation(
                    "自动规划需要生产目标、目标表达式或预算",
                ));
            }
            Ok(&r.budgets)
        }
        match self {
            Self::Factory(f) => check(f.frame()),
            Self::Universe(u) => check(u.frame()),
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
        Service::command::<Planning>("自动规划", "在独立快照上选择可行生产方式，核对后一次写入")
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
    access: &'a Accessibility,
    progress: &'a mut dyn FnMut(AutoPlanProgress),
}

pub struct Verified<'a> {
    source: PlanSource<'a>,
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
    Factory(&'a [Mechanic]),
    Universe(&'a [crate::UniverseMechanicEntry]),
}

impl<'a> Job<'a> {
    pub fn source(&self) -> PlanSource<'a> {
        self.source
    }

    pub fn accessibility(&self) -> &Accessibility {
        self.access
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
        let access = self.access;
        let (rows, report) = match self.source {
            PlanSource::Factory(f) => {
                let (rows, report) = with_planning_notices(
                    plan_factory(f, access, &mut *self.progress, search),
                    |rows| f.planning_notices(access, rows),
                )?;
                (ProductionPlan::Factory(f.frame().id, rows), report)
            }
            PlanSource::Universe(u) => {
                let (rows, report) = with_planning_notices(
                    plan_universe(u, access, &mut *self.progress, search),
                    |rows| u.planning_notices(access, rows),
                )?;
                (ProductionPlan::Universe(u.frame().id, rows), report)
            }
        };
        Ok(Verified {
            source: self.source,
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
        rows: &mut Vec<Mechanic>,
        snapshot: &SolveSnapshot,
        notes: &mut Vec<String>,
    ) -> Result<(), RuntimeError> {
        if let Self::Select(select) = self {
            let indices = select(Candidates::Factory(rows)).map_err(RuntimeError::InvalidValue)?;
            restrict(rows, indices, notes)?;
            if snapshot.selected.planning.preserve_existing_mechanics {
                include_existing_candidates(rows, snapshot.frame());
            }
        }
        Ok(())
    }

    pub(super) fn universe(
        self,
        rows: &mut Vec<crate::UniverseMechanicEntry>,
        snapshot: &UniverseSnapshot,
        notes: &mut Vec<String>,
    ) -> Result<(), RuntimeError> {
        if let Self::Select(select) = self {
            let indices = select(Candidates::Universe(rows)).map_err(RuntimeError::InvalidValue)?;
            restrict(rows, indices, notes)?;
            if snapshot.selected.planning.preserve_existing_mechanics {
                for mechanic in
                    crate::auto_plan::existing::additional_located(snapshot.frame(), rows)
                {
                    rows.push(crate::UniverseMechanicEntry {
                        id: MechanicId(0),
                        enabled: true,
                        mechanic: mechanic.clone(),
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

fn run_with(
    source: PlanSource<'_>,
    planner: &dyn Planner,
    mut progress: impl FnMut(AutoPlanProgress),
) -> Result<(ProductionPlan, AutoPlanReport), RuntimeError> {
    check_solve_cancelled()?;
    source.requested_budgets()?;
    let (inputs, _) = source.inputs();
    let access = inputs.resolve_accessibility();
    let verified = planner.plan(Job {
        source,
        access: &access,
        progress: &mut progress,
    })?;
    check_solve_cancelled()?;
    let same = match (source, verified.source) {
        (PlanSource::Factory(a), PlanSource::Factory(b)) => std::ptr::eq(a, b),
        (PlanSource::Universe(a), PlanSource::Universe(b)) => std::ptr::eq(a, b),
        _ => false,
    };
    if !same {
        return Err(RuntimeError::InvalidOperation("规划结果与输入快照不一致"));
    }
    Ok((verified.rows, verified.report))
}

impl metatorio_games::Operation for Planning {
    type Document = crate::factorio::Project;
    type Input = metatorio_games::Empty;

    fn invoke<'a>(
        document: &'a Self::Document,
        planner: metatorio_games::Selected<'a, Self>,
        _: Self::Input,
    ) -> Result<impl serde::Serialize + 'a, String> {
        use crate::analysis::AnalysisSnapshot;

        #[derive(serde::Serialize)]
        #[serde(untagged)]
        enum Rows {
            Factory(Vec<metatorio_core::Mechanic>),
            Universe(Vec<metatorio_core::LocatedMechanic>),
        }
        #[derive(serde::Serialize)]
        struct Proposal {
            report: AutoPlanReport,
            mechanics: Rows,
        }

        let snapshot = document
            .runtime()
            .analysis_snapshot(document.id(), document.scope())
            .map_err(|e| e.to_string())?;
        let source = match &snapshot {
            AnalysisSnapshot::Factory(s) => PlanSource::Factory(s),
            AnalysisSnapshot::Universe(s) => PlanSource::Universe(s),
        };
        let (rows, report) =
            run_with(source, planner.provider, |_| {}).map_err(|e| e.to_string())?;
        let mechanics = match rows {
            ProductionPlan::Factory(_, items) => Rows::Factory(items),
            ProductionPlan::Universe(_, items) => Rows::Universe(items),
        };
        Ok(document.answer(Proposal { report, mechanics }))
    }
}
