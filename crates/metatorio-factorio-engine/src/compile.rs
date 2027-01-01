//! Single physical model for ordinary solves, candidates, budgets and re-solves.
use crate::inputs::MergeOrder;
use metatorio_core::PlanColumn;
use metatorio_core::mechanic::MechanicComponents;
use metatorio_factorio_candidates::FactoryInputs;
use metatorio_factorio_model::{
    FactoryId, ProjectId, RuntimeError, check_solve_cancelled, frame::Requirements,
};
use std::collections::HashMap;
use std::{borrow::Cow, sync::Arc};

use metatorio_core::{Context, DualVar, Location, Resource};
use metatorio_data::store::PrototypeStore;

use crate::{ExpandedVarId, PhysicalProblem};
use crate::{SolveResult, SolveStatus, conversion::Origins};
use metatorio_factorio_model::FactoryFrame;
use metatorio_factorio_model::id::MechanicId;
use metatorio_production::ProductionSolution;
use metatorio_solver::Sparse as SolverFlow;

/// 只读预览与 LP 求解复用完全相同的逐机制展开实现。
pub fn expand_located_mechanic(
    store: &PrototypeStore,
    base: &metatorio_core::GameState,
    mechanic: &PlanColumn,
) -> Result<Vec<(SolverFlow<Resource>, f64)>, String> {
    expand_located_mechanic_with_costs(store, base, mechanic, &Default::default())
}

pub fn expand_located_mechanic_with_costs(
    store: &PrototypeStore,
    base: &metatorio_core::GameState,
    mechanic: &PlanColumn,
    costs: &metatorio_factorio_model::OrbitalTransportCosts,
) -> Result<Vec<(SolverFlow<Resource>, f64)>, String> {
    costs.validate()?;
    metatorio_factorio_model::validate::profile::check_profile_row(store, None, &mechanic.activity)
        .map_err(|e| e.to_string())?;
    let game = mechanic.location().map(|l| base.at(store, l));
    let expanded = column(
        &Context::new(store, game.as_ref().unwrap_or(base)),
        mechanic.location(),
        mechanic.components(),
        costs,
        None,
    )?;
    Ok(expanded.into_iter().collect())
}

type PhysicalColumn = (SolverFlow<Resource>, f64);

/// One lowering for every placed activity. The only model-specific
/// substitution is the compatible lift class for an indivisible debit.
pub(crate) fn column(
    context: &Context<'_>,
    location: Option<&Location>,
    fields: MechanicComponents<'_>,
    costs: &metatorio_factorio_model::OrbitalTransportCosts,
    lifts: Option<&metatorio_factorio_candidates::lifts::Lifts>,
) -> Result<Option<PhysicalColumn>, String> {
    let debit = |mass| lifts.map_or_else(DualVar::rocket_weight, |l| l.debit(mass).port());
    let v =
        metatorio_core::expand::priced_at((), fields, context, location, costs.handling(), debit)?;
    Ok(v.map(|v| {
        let cost = crate::local_cost(&v, costs);
        (v.flow, cost)
    }))
}

/// Expand only the supplied rows, reusing each site's environment. Both
/// complete problems and physical quote windows retain the original IDs.
pub(crate) fn visit_columns(
    inputs: &FactoryInputs<'_>,
    rows: &[metatorio_factorio_model::ProductionEntry],
    enumeration: &metatorio_factorio_candidates::Enumeration,
    mut emit: impl FnMut(
        MechanicId,
        &PlanColumn,
        SolverFlow<Resource>,
        f64,
    ) -> Result<(), metatorio_factorio_model::RuntimeError>,
) -> Result<(), metatorio_factorio_model::RuntimeError> {
    let store = inputs.store;
    let project = inputs.rules;
    let costs = &project.costs;
    costs
        .validate()
        .map_err(metatorio_factorio_model::RuntimeError::InvalidValue)?;
    let mut env_games = HashMap::new();
    let lifts = inputs.lifts();
    for entry in rows.iter().filter(|row| row.enabled) {
        if entry.id.0 % 256 == 0 {
            metatorio_factorio_model::check_solve_cancelled()?;
        }
        let row = &entry.mechanic;
        let actual = enumeration.physical(entry.id, &row.activity);
        metatorio_factorio_model::validate::configured_machine(store, entry.id, &actual)?;
        let game = inputs.cached(&mut env_games, row.location());
        let expanded = column(
            &lifts.context(store, game),
            row.location(),
            actual.components(),
            costs,
            Some(lifts),
        )
        .map_err(metatorio_factorio_model::RuntimeError::InvalidValue)?;
        if let Some((flow, cost)) = expanded {
            emit(entry.id, &entry.mechanic, flow, cost)?;
        }
    }
    Ok(())
}

/// A restricted master can omit fuel allocation only at sites where the
/// accepted cost and side rows do not observe combustion emissions.
pub(crate) struct RestrictedSites<'a> {
    pub connections: &'a [Location],
    pub lifts: &'a metatorio_solver::AIndexSet<Resource>,
    pub price_emissions: &'a dyn Fn(Option<&Location>) -> bool,
}

/// Analysis can temporarily replace saved budgets and introduce new axes.
/// A restricted master can defer all cargo columns but the corresponding
/// planets still contribute their implicit sources, just as in the full LP.
pub(crate) fn build_problem<'a>(
    inputs: &FactoryInputs<'_>,
    universe: &FactoryFrame,
    metrics: impl IntoIterator<Item = &'a metatorio_factorio_model::budget::Indicator>,
    enumeration: &metatorio_factorio_candidates::Enumeration,
    restricted: Option<RestrictedSites<'_>>,
    mut origins: Option<&mut Origins>,
) -> Result<PhysicalProblem, metatorio_factorio_model::RuntimeError> {
    let store = inputs.store;
    let project = inputs.rules;
    let source = inputs.frame();
    let accessibility = inputs.access;
    debug_assert_eq!(source.id, universe.id);
    metatorio_factorio_model::validate::profile::frame_profile(store, universe, false)?;
    let sources = universe.source_prices(
        store,
        accessibility,
        metrics,
        restricted.as_ref().map_or(&[], |s| s.connections),
    )?;
    let mut problem = crate::inputs::balances(universe, project.solver, sources)?;
    let mut fuel = crate::combustion::Inputs::default();

    visit_columns(
        inputs,
        &universe.mechanics,
        enumeration,
        |mechanic, row, flow, cost| {
            let id = ExpandedVarId::Mechanic(mechanic);
            if restricted
                .as_ref()
                .is_none_or(|sites| (sites.price_emissions)(row.location()))
            {
                fuel.note(store, id, &row.activity);
            }
            problem.activities.activity(id, cost, flow).map_err(|_| {
                metatorio_factorio_model::RuntimeError::InvalidValue(format!(
                    "重复的工序编号 #{}",
                    mechanic.0
                ))
            })?;
            if let Some(rows) = origins.as_deref_mut() {
                rows.machines
                    .insert(mechanic, (row.location().cloned(), cost));
            }
            Ok(())
        },
    )?;

    let freight = restricted
        .into_iter()
        .flat_map(|sites| sites.lifts.iter().cloned());
    let routing = crate::routing::with_conversions(
        store,
        &mut problem,
        fuel,
        freight,
        origins.map(|o| &mut o.connections),
    )?;
    Ok((problem, routing))
}

/// A probe must keep the original snapshot's effective settings. Adding or
/// dropping columns must not re-resolve an implicit quality limit.
pub(crate) fn solve_probe(
    inputs: &FactoryInputs<'_>,
    universe: &FactoryFrame,
) -> Result<SolveResult, metatorio_factorio_model::RuntimeError> {
    solve_inner(inputs, universe, None, None, None)
}

/// Solve only the bound inputs, without retaining a target-update program.
pub fn solve(
    inputs: &FactoryInputs<'_>,
    session: Option<&metatorio_solver::EditSession>,
) -> Result<SolveResult, RuntimeError> {
    solve_inner(inputs, inputs.frame(), session, None, None)
}

/// Fixed-structure LP and its decoder. Applies to target-only edits in source row order.
/// Full structural and catalog identity checks belong to the holder of the snapshot.
#[derive(Debug)]
pub struct TargetProgram {
    project: ProjectId,
    factory: FactoryId,
    orders: Arc<Requirements>,
    strict_sink: bool,
    solver: metatorio_solver::LpSolver,
    merged: Option<MergeOrder>,
    origins: Origins,
    lp: crate::Prepared,
}

impl TargetProgram {
    /// `values` contains direct target amounts followed by expression constants.
    /// A warm session may decline the update. The caller then builds a fresh model.
    pub fn resolve(
        &self,
        values: &[f64],
        session: &metatorio_solver::EditSession,
    ) -> Result<Option<SolveResult>, RuntimeError> {
        check_solve_cancelled()?;
        if values.len() != self.orders.targets.len() + self.orders.target_expressions.len()
            || values.iter().any(|x| !x.is_finite())
        {
            return Ok(None);
        }
        let rhs = match &self.merged {
            None => Cow::Borrowed(values),
            Some(order) => Cow::Owned(order.rhs(values)),
        };
        let result = self.lp.resolve(&rhs, session);
        check_solve_cancelled()?;
        Ok(result.map(|solution| {
            self.origins.result(
                solution,
                crate::boundary::Boundary::of(&self.orders, self.strict_sink, rhs.iter().copied()),
                (self.project, self.factory),
                self.solver,
                Default::default(),
            )
        }))
    }
}

/// Only a fixed, manual solve may publish a reusable numeric template.
/// Cleanup also has a session, but tests a series of temporary row sets.
pub fn prepare(
    inputs: &FactoryInputs<'_>,
    session: &metatorio_solver::EditSession,
) -> Result<(SolveResult, Option<TargetProgram>), metatorio_factorio_model::RuntimeError> {
    let mut model = None;
    let universe = inputs.frame();
    let result = solve_inner(inputs, universe, Some(session), None, Some(&mut model))?;
    Ok((result, model))
}

/// Manual edits and cleanup already carry physical rows. Compact or
/// provider-selected candidates never enter the editor readout pipeline.
pub(crate) fn solve_inner(
    inputs: &FactoryInputs<'_>,
    universe: &FactoryFrame,
    session: Option<&metatorio_solver::EditSession>,
    witnesses: Option<&mut Vec<MechanicId>>,
    output: Option<&mut Option<TargetProgram>>,
) -> Result<SolveResult, metatorio_factorio_model::RuntimeError> {
    let store = inputs.store;
    let project = inputs.rules;
    metatorio_factorio_model::check_solve_cancelled()?;
    metatorio_factorio_model::validate::indicators(
        store,
        universe.budgets.iter().map(|b| &b.metric),
    )?;
    let mut origins = Origins::default();
    let (problem, routing) = build_problem(
        inputs,
        universe,
        universe.budgets.iter().map(|b| &b.metric),
        &metatorio_factorio_candidates::Enumeration::Physical,
        None,
        Some(&mut origins),
    )?;
    let conversions = witnesses
        .as_ref()
        .map(|_| crate::support::ConversionSupport::collect(&problem, &routing.vent))
        .transpose()?;
    metatorio_factorio_model::check_solve_cancelled()?;
    // Explicit fuel outlets can change sign with the target. Keep the
    // entire physical expansion and routing step for those rows.
    let output = output.filter(|_| witnesses.is_none() && !routing.active());
    let mut prepared = None;
    let direct = problem.target.len() - universe.target_expressions.len();
    let boundary = crate::boundary::Boundary::of(
        &universe.requirements,
        universe.strict_sink,
        problem.target.iter().map(|t| t.constant),
    );
    let (mut solution, budgets) = routing.solve_document(
        problem,
        universe,
        session,
        output.as_ref().map(|_| &mut prepared),
    )?;
    metatorio_factorio_model::check_solve_cancelled()?;

    let receipts = routing.decode(&mut solution)?;
    if witnesses.is_none()
        && let ProductionSolution::NotSolved { description, .. } = &mut solution
    {
        metatorio_factorio_candidates::fluids::explain_inlets(
            description,
            store,
            universe
                .mechanics
                .iter()
                .filter(|e| e.enabled)
                .map(|e| &e.mechanic.activity),
        );
    }
    if let (Some(conversions), Some(witnesses), ProductionSolution::Solved { prim, .. }) =
        (conversions, witnesses, &solution)
    {
        witnesses.extend(conversions.active(prim).filter_map(|id| id.mechanic()));
    }
    let mut result = origins.result(
        solution,
        boundary,
        (inputs.project, universe.id),
        project.solver,
        receipts,
    );
    if matches!(result.status, SolveStatus::Solved { .. }) {
        result.report.budgets = budgets;
    }
    if let (Some(output), Some(lp)) = (output, prepared) {
        *output = Some(TargetProgram {
            project: inputs.project,
            factory: universe.id,
            orders: universe.requirements.clone(),
            strict_sink: universe.strict_sink,
            solver: project.solver,
            merged: MergeOrder::for_template(&universe.targets, direct),
            origins,
            lp,
        });
    }
    Ok(result)
}
