//! Factorio's optional planning contract. A provider gets an immutable task,
//! not a Runtime or a document writer. It can compare several feasible
//! supports and return one. The host keeps ownership of the physical rows,
//! objective, budgets, verification and publication guard.
use super::*;
use metatorio_core::PlanColumn;
use metatorio_factorio_model::{
    budget::Budget,
    plan::{Candidate, PlanEntry},
};
use metatorio_games::{Capability, Games, Provider};

use std::marker::PhantomData;

/// The explicit CG entry and the registered planner validate the same
/// immutable frame. An empty order cannot hide duplicate purchase prices.
pub(crate) fn check_automatic(inputs: &FactoryInputs<'_>) -> Result<(), RuntimeError> {
    let frame = inputs.frame();
    if frame.targets.is_empty() && frame.target_expressions.is_empty() && frame.budgets.is_empty() {
        metatorio_factorio_model::supply::explicit_prices(&frame.external_inputs)?;
        return Err(RuntimeError::InvalidOperation(
            "自动规划需要生产目标、目标表达式或预算",
        ));
    }
    metatorio_factorio_model::validate::validate_budgets(inputs.store, &frame.budgets)?;
    // Identify a bad order by its saved address. Binding a default planet
    // is needed for settlement, but would point the editor at a different row.
    metatorio_factorio_model::validate::profile::frame_profile(
        inputs.store,
        inputs.source(),
        false,
    )?;
    check_replacement(inputs)
}

/// Preserved rows must work even at zero load. A missing process
/// revision always requires a repair or an explicit disable.
pub fn check_replacement(inputs: &FactoryInputs<'_>) -> Result<(), RuntimeError> {
    let preserve = inputs.rules.planning.preserve_existing_mechanics;
    let home = inputs.frame().environment.default_location();
    inputs.frame().enabled_rows().try_for_each(|row| {
        let (location, content) = row.mechanic.parts();
        if preserve || content.process.is_some() {
            metatorio_factorio_model::validate::configured_components(
                inputs.store,
                row.id,
                content,
            )?;
        }
        if content.process.is_some() {
            // A valid provider key alone does not guarantee that the
            // saved payload and endpoints still exist in this catalog.
            metatorio_core::expand::validate_instance(
                inputs.store,
                content,
                location.or(home.as_ref()),
            )
            .map_err(|e| RuntimeError::InvalidValue(format!("机制 {}，{e}", row.id.0)))?;
        }
        Ok(())
    })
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
pub(super) struct CandidateModel<'a> {
    pub problem: BalanceModel<Resource, ExpandedVarId>,
    pub routing: routing::Routing,
    pub budgets: &'a [Budget],
    pub method: PlanMethod,
    pub planning_notices: Vec<String>,
}

/// Planning and support replay ask the same question, including any
/// exclusive assignments. Only a published solve needs a billing receipt.
pub(super) fn solve_support<'a>(
    problem: BalanceModel<Resource, ExpandedVarId>,
    routing: &routing::Routing,
    budgets: &[Budget],
    origin: impl Fn(MechanicId) -> Result<Candidate<'a>, RuntimeError>,
    progress: impl FnMut(metatorio_production::ProblemSize),
) -> Result<ProductionSolution<Resource, ExpandedVarId>, RuntimeError> {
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

impl CandidateModel<'_> {
    pub(super) fn solve<'a, M: Clone + 'a>(
        self,
        mut progress: impl FnMut(AutoPlanProgress),
        candidate: impl Fn(MechanicId) -> Result<&'a M, RuntimeError>,
        restore: impl Fn(MechanicId, &mut M),
        failure: impl FnOnce(
            FailureReason,
            String,
            Vec<Resource>,
            Vec<Resource>,
        ) -> metatorio_factorio_model::Diagnostic,
        certify: impl FnOnce(&mut Vec<M>, &[M], support::Expected) -> Result<usize, RuntimeError>,
    ) -> Result<(Vec<M>, AutoPlanReport), RuntimeError>
    where
        M: PlanEntry,
    {
        // Count the physical prefix. A retained draft without a column
        // is not a candidate and conversions do not inflate coverage.
        let physical_columns = self
            .problem
            .activities
            .keys()
            .filter(|id| id.mechanic().is_some())
            .count();
        let conversions = support::ConversionSupport::collect(&self.problem, &self.routing.vent)?;
        check_solve_cancelled()?;
        let solution = solve_support(
            self.problem,
            &self.routing,
            self.budgets,
            |id| candidate(id).map(PlanEntry::candidate),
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
                diagnostic.message = metatorio_factorio_candidates::with_planning_notices(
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
    const GAME: &'static str = metatorio_factorio_catalog::ID;
    const ID: &'static str = "plan";
    type Provider = dyn Planner;
}

pub trait Planner: Send + Sync {
    fn plan<'a>(&self, job: Job<'a>) -> Result<Verified<'a>, RuntimeError>;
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
    source: &'a FactoryInputs<'a>,
    progress: &'a mut dyn FnMut(AutoPlanProgress),
}

pub struct Verified<'a> {
    // Only Job::evaluate can issue this result. Keep the request lifetime
    // invariant, so a planner cannot retag a result from an enclosing call.
    request: PhantomData<fn(&'a ()) -> &'a ()>,
    rows: Vec<PlanColumn>,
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

/// An exact-size view of the real physical rows, with neither synthesized
/// IDs nor a second batch. The callback returns positions in this iteration.
pub type Candidates<'a> = dyn ExactSizeIterator<Item = Candidate<'a>> + 'a;

impl<'a> Job<'a> {
    pub fn inputs(&self) -> &'a FactoryInputs<'a> {
        self.source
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
        choose: impl FnOnce(&mut Candidates<'_>) -> Result<Vec<usize>, String>,
    ) -> Result<Verified<'a>, RuntimeError> {
        self.evaluate(Search::Select(Box::new(choose)))
    }

    fn evaluate(&mut self, search: Search<'_>) -> Result<Verified<'a>, RuntimeError> {
        let source = self.source;
        let (rows, report) =
            with_planning_notices(plan_factory(source, &mut *self.progress, search), |rows| {
                planning_notices(source, rows)
            })?;
        Ok(Verified {
            request: PhantomData,
            rows,
            report,
        })
    }
}

type Select<'a> = Box<dyn FnOnce(&mut Candidates<'_>) -> Result<Vec<usize>, String> + 'a>;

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

    pub(super) fn filter(
        self,
        rows: &mut Vec<metatorio_factorio_model::ProductionEntry>,
        inputs: &metatorio_factorio_candidates::FactoryInputs<'_>,
        notes: &mut Vec<String>,
    ) -> Result<(), RuntimeError> {
        if let Self::Select(select) = self {
            let indices = select(&mut rows.iter().map(|row| row.mechanic.candidate()))
                .map_err(RuntimeError::InvalidValue)?;
            restrict(rows, indices, notes)?;
            let store = inputs.store;
            let settings = inputs.rules;
            let frame = inputs.frame();
            if settings.planning.preserve_existing_mechanics {
                // Retained rows use exactly the same bound host as the
                // candidates seen by the selector, including inherited sites.
                let ctx = Context::new(store, &inputs.game);
                for mechanic in
                    metatorio_factorio_model::plan::existing::additional_located(&ctx, frame, rows)
                {
                    rows.push(metatorio_factorio_model::ProductionEntry {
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

pub fn run(
    source: &FactoryInputs<'_>,
    progress: impl FnMut(AutoPlanProgress),
) -> Result<(Vec<PlanColumn>, AutoPlanReport), RuntimeError> {
    check_solve_cancelled()?;
    let planner = source
        .games()
        .select::<Planning>(None)
        .map_err(RuntimeError::InvalidValue)?;
    run_with(source, planner.provider, progress)
}

pub fn run_with(
    source: &FactoryInputs<'_>,
    planner: &dyn Planner,
    mut progress: impl FnMut(AutoPlanProgress),
) -> Result<(Vec<PlanColumn>, AutoPlanReport), RuntimeError> {
    check_solve_cancelled()?;
    check_automatic(source)?;
    // Planner::plan must work for every lifetime of this local borrow,
    // independent of both the provider and the longer-lived snapshot.
    let verified = planner.plan(Job {
        source,
        progress: &mut progress,
    })?;
    check_solve_cancelled()?;
    Ok((verified.rows, verified.report))
}

// Explain the same exclusions for full search and quotes of additional rows.
pub(crate) fn module_notices(inputs: &FactoryInputs<'_>) -> Vec<String> {
    let access = inputs.access;
    let mut notes = Vec::new();
    for (index, module) in inputs.rules.planning.enumerate_modules.iter().enumerate() {
        if access.module_locked(&module.id) {
            notes.push(format!(
                "枚举插件 {} 未参与规划，里程碑已锁定插件 {}",
                index + 1,
                module.id
            ));
        }
    }
    for (index, plan) in inputs.rules.planning.enumerate_beacons.iter().enumerate() {
        if let Err(error) =
            metatorio_factorio_candidates::check_beacon_plan(inputs.store, plan, Some(access))
        {
            notes.push(format!("插件塔方案 {} 未参与规划，{error}", index + 1));
        }
    }
    notes
}
fn with_planning_notices<T>(
    mut result: Result<(Vec<T>, AutoPlanReport), RuntimeError>,
    notices: impl FnOnce(&[T]) -> Vec<String>,
) -> Result<(Vec<T>, AutoPlanReport), RuntimeError> {
    check_solve_cancelled()?;
    match &mut result {
        Ok((selected, report)) => report.planning_notices.extend(notices(selected)),
        Err(err) => {
            let message = match err {
                RuntimeError::Diagnostic(diagnostic) => &mut diagnostic.message,
                RuntimeError::InvalidValue(message) => message,
                _ => return result,
            };
            for notice in notices(&[]) {
                message.push('\n');
                message.push_str(&notice);
            }
        }
    }
    check_solve_cancelled()?;
    result
}

pub(crate) fn planning_notices(inputs: &FactoryInputs<'_>, selected: &[PlanColumn]) -> Vec<String> {
    let access = inputs.access;
    let mut notes = metatorio_factorio_candidates::fluids::planning_notices(
        inputs.store,
        access,
        inputs.rules.planning.ignore_surface_conditions,
        None,
        inputs
            .frame()
            .balance_keys()
            .map(|e| (e.location.as_ref(), &e.flow)),
        selected.iter().map(|m| &m.activity),
    );
    notes.extend(module_notices(inputs));
    if !inputs.rules.planning.ignore_surface_conditions {
        let detail = existing_recipe_surface_note(inputs.store, inputs.frame());
        if !detail.is_empty() {
            notes.push(detail.trim_start_matches('；').to_owned());
        }
    }
    notes
}

/// A saved scope can request a backend missing from this host. Reject that
/// before visiting the physical catalogue, even for a pure supply problem.
fn planning_backend(
    inputs: &FactoryInputs<'_>,
    search: &planning::Search<'_>,
) -> Result<Vec<String>, RuntimeError> {
    let solver = inputs.rules.solver;
    if !solver.is_available() {
        return Err(RuntimeError::Diagnostic(Box::new(
            metatorio_factorio_model::Diagnostic::failed_plan(
                FailureReason::Backend,
                solver.unavailable_reason(),
            ),
        )));
    }
    // Cargo may link HiGHS through another crate without enabling this
    // runtime's own Factorio pricing adapter.
    if !cfg!(feature = "highs")
        && solver == metatorio_solver::LpSolver::Highs
        && matches!(search, planning::Search::Optimized)
    {
        return Ok(vec!["当前构建未启用列生成，改用完整候选模型。".to_owned()]);
    }
    Ok(Vec::new())
}

pub(crate) fn planning_failure(
    reason: FailureReason,
    description: String,
    no_provider: Vec<metatorio_core::Resource>,
    no_consumer: Vec<metatorio_core::Resource>,
) -> metatorio_factorio_model::Diagnostic {
    let mut diagnostic = metatorio_factorio_model::Diagnostic::failed_plan(
        reason,
        format!("自动规划未求解：{description}"),
    );
    diagnostic.no_provider = no_provider.into_iter().map(Into::into).collect();
    diagnostic.no_consumer = no_consumer.into_iter().map(Into::into).collect();
    diagnostic
}

fn plan_factory(
    inputs: &FactoryInputs<'_>,
    mut progress: impl FnMut(AutoPlanProgress),
    search: planning::Search<'_>,
) -> Result<(Vec<PlanColumn>, AutoPlanReport), RuntimeError> {
    check_solve_cancelled()?;
    progress(AutoPlanProgress {
        stage: AutoPlanStage::Enumerating,
        ..AutoPlanProgress::preparing()
    });
    let mut planning_notices = planning_backend(inputs, &search)?;

    let frame = inputs.frame();
    let failure = planning_failure;
    #[cfg(feature = "highs")]
    if matches!(search, planning::Search::Optimized)
        && let Some(pricing) = crate::column_gen::selected_pricing(inputs, &mut planning_notices)?
    {
        progress(AutoPlanProgress {
            stage: AutoPlanStage::Building,
            ..AutoPlanProgress::preparing()
        });
        let result =
            crate::column_gen::plan_selected(inputs, pricing.provider, |variables, constraints| {
                progress(AutoPlanProgress::sized(
                    AutoPlanStage::Solving,
                    metatorio_production::ProblemSize {
                        variables,
                        constraints,
                    },
                ));
            });
        if let Some((used, cost, stats)) =
            crate::column_gen::automatic(result, &frame.budgets, &mut planning_notices, &failure)?
        {
            if std::env::var_os("METATORIO_CG_TRACE").is_some() {
                eprintln!("[CG] cost={cost} {stats:?}");
            }
            let report = AutoPlanReport::generated(stats, pricing.id(), used.len(), cost);
            return Ok((used, report));
        }
    }
    let selected_support = matches!(search, planning::Search::Select(_));
    let mut enumeration = search.enumeration();
    let (mut temp, notes) =
        inputs.enumerate_frame(MeasuredGrades::saved(&frame.budgets), &mut enumeration)?;
    planning_notices.extend(notes);
    search.filter(&mut temp.mechanics, inputs, &mut planning_notices)?;
    progress(AutoPlanProgress {
        stage: AutoPlanStage::Building,
        ..AutoPlanProgress::preparing()
    });
    check_solve_cancelled()?;
    let (problem, routing) = crate::compile::build_problem(
        inputs,
        &temp,
        temp.budgets.iter().map(|budget| &budget.metric),
        &enumeration,
        None,
        None,
    )?;
    planning::CandidateModel {
        problem,
        routing,
        budgets: &temp.budgets,
        method: PlanMethod::enumerated(selected_support, enumeration.compact()),
        planning_notices,
    }
    .solve(
        progress,
        |id| support::located_candidate(&temp.mechanics, id),
        |id, row| enumeration.restore_located(id, row),
        failure,
        |used, witnesses, expected| support::verify(inputs, used, witnesses.iter(), expected),
    )
}
/// 手动工厂允许地表条件例外，自动枚举严格遵守条件。仅在手动求解失败时说明差异。
fn existing_recipe_surface_note(store: &PrototypeStore, factory: &FactoryFrame) -> String {
    let mut rejected = Vec::new();
    for entry in factory.mechanics.iter().filter(|entry| entry.enabled) {
        let Some(work) = entry.mechanic.components().recipe else {
            continue;
        };
        let (planet, surface) = entry
            .mechanic
            .location()
            .map(metatorio_core::Location::environment)
            .unwrap_or((
                factory.environment.planet.as_deref(),
                factory.environment.surface.as_deref(),
            ));
        let Some(properties) =
            metatorio_core::planet::surface_properties_of(store, planet, surface)
        else {
            continue;
        };
        let Some(recipe) = store
            .get(PrototypeGroup::Recipe, &work.id)
            .and_then(|record| record.component::<metatorio_data::RecipeComponent>())
        else {
            continue;
        };
        if !metatorio_core::planet::surface_condition_satisfied(
            store,
            &recipe.surface_conditions,
            &properties,
        ) {
            let message = format!(
                "{}：{}",
                work.id,
                recipe
                    .surface_conditions
                    .iter()
                    .map(metatorio_factorio_catalog::prototype::surface_condition_text)
                    .collect::<Vec<_>>()
                    .join("、")
            );
            if !rejected.contains(&message) {
                rejected.push(message);
            }
        }
    }
    if rejected.is_empty() {
        return String::new();
    }
    format!(
        "；现有工厂配方不满足当前星球/地表条件，自动规划未枚举这些配方（手动重算不执行此过滤）：{}",
        rejected.join("；")
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use metatorio_core::{IdWithQuality, LocalActivity};
    use serde_json::json;

    #[test]
    fn failed_planning_explains_existing_recipe_surface_mismatch() {
        let store=PrototypeStore::load(&json!({
            "recipe":{"space-only":{"type":"recipe","name":"space-only","ingredients":[],"results":[],"surface_conditions":[{"property":"gravity","min":0,"max":0}]}},
            "planet":{"nauvis":{"type":"planet","name":"nauvis","surface_properties":{"gravity":10}}},
            "surface":{"space-platform":{"type":"surface","name":"space-platform","surface_properties":{"gravity":0}}}
        })).unwrap();
        let mut factory = FactoryFrame::default();
        factory.environment.planet = Some("nauvis".into());
        factory
            .mechanics
            .push(metatorio_factorio_model::ProductionEntry {
                id: MechanicId(1),
                enabled: true,
                mechanic: LocalActivity::recipe(metatorio_core::RecipeMechanic {
                    recipe: IdWithQuality::new("space-only", "normal"),
                    machine: IdWithQuality::new("machine", "normal"),
                    module_config: Default::default(),
                    fuel: None,
                })
                .into(),
            });
        let note = existing_recipe_surface_note(&store, &factory);
        assert!(note.contains("space-only") && note.contains("gravity"));
        factory.environment.planet = None;
        factory.environment.surface = Some("space-platform".into());
        assert!(existing_recipe_surface_note(&store, &factory).is_empty());
        factory.environment.surface = None;
        factory.environment.planet = Some("nauvis".into());
        factory.mechanics[0].enabled = false;
        assert!(existing_recipe_surface_note(&store, &factory).is_empty());
    }
}
