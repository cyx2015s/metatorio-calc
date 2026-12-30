//! Numeric jobs pin a compact calculation table or only ordered amounts
//! and their exact prepared matrix. Both forms release the World before
//! the LP. Plan, analysis and cleanup probes never publish a template.
use super::*;
use crate::{
    FlowTarget, TargetExpression, UniverseId, UniverseSolveResult,
    analysis::AnalysisScope,
    state::read::ReadScope,
    universe::{self, UniverseInputs},
};
use metatorio_core::LocatedDualVar;
use metatorio_production::PreparedTargets;
use metatorio_solver::EditSession;
use metatorio_solver::IndexKey;
use std::borrow::Cow;

type FactoryTemplate = Template<FactoryFrame, DualVar, ()>;
type UniverseTemplate = Template<UniverseFrame, LocatedDualVar, metatorio_core::Location>;
type Slot<T> = Mutex<Option<Arc<T>>>;
pub(super) type FactorySlot = Slot<FactoryTemplate>;
pub(super) type UniverseSlot = Slot<UniverseTemplate>;
type FactoryInput<'a> = Input<'a, FactoryFrame, DualVar, ()>;
type UniverseInput<'a> = Input<'a, UniverseFrame, LocatedDualVar, metatorio_core::Location>;

// One immutable template per scope kind and Runtime, never per project
// or history frame. Do not retain a ProjectSnapshot here: it owns the slots.
#[derive(Debug)]
pub(super) struct Template<D, F: IndexKey, Site> {
    store: std::sync::Weak<PrototypeStore>,
    game: GameState,
    table: D,
    merged: Option<inputs::MergeOrder>,
    costs: crate::document::OrbitalTransportCosts,
    solver: metatorio_solver::LpSolver,
    lp: PreparedTargets<F, ExpandedVarId>,
    origins: Origins<Site>,
}

#[derive(Clone)]
enum Input<'a, D: Clone, F: IndexKey, Site> {
    Full(Cow<'a, D>),
    Targets {
        base: Arc<Template<D, F, Site>>,
        values: Vec<f64>,
    },
}

impl<D: Clone, F: IndexKey, Site> Input<'_, D, F, Site> {
    fn bind(
        inputs: &ProjectSnapshot,
        slot: &Slot<Template<D, F, Site>>,
        read: impl FnOnce(&D) -> Option<Vec<f64>>,
    ) -> Option<Self> {
        let base = slot.lock().ok()?.clone()?;
        let settings = &inputs.selected.settings;
        if base.store.as_ptr() != Arc::as_ptr(&inputs.store)
            || base.solver != settings.solver
            || base.costs != settings.orbital_transport_costs
        {
            return None;
        }
        // The lock above only protects the Arc exchange, never a World
        // read, the solver, a plugin, or destruction of the old template.
        let values = read(&base.table)?;
        Some(Self::Targets { base, values })
    }
    fn frame(&self) -> &D {
        match self {
            Self::Full(doc) => doc,
            Self::Targets { base, .. } => &base.table,
        }
    }
}

fn restore<F>(
    targets: &mut [FlowTarget<F>],
    expressions: &mut [TargetExpression<F>],
    values: &[f64],
) {
    let (direct, constants) = values.split_at(targets.len());
    assert_eq!(expressions.len(), constants.len());
    for (row, &amount) in targets.iter_mut().zip(direct) {
        row.amount = amount;
    }
    for (row, &constant) in expressions.iter_mut().zip(constants) {
        row.constant = constant;
    }
}

impl<D, F: IndexKey, Site> Template<D, F, Site> {
    fn install(
        slot: &Slot<Self>,
        inputs: &ProjectSnapshot,
        game: GameState,
        table: D,
        merged: Option<inputs::MergeOrder>,
        lp: PreparedTargets<F, ExpandedVarId>,
        origins: Origins<Site>,
    ) {
        let next = Arc::new(Self {
            store: Arc::downgrade(&inputs.store),
            game,
            table,
            merged,
            costs: inputs.selected.settings.orbital_transport_costs,
            solver: inputs.selected.settings.solver,
            lp,
            origins,
        });
        let _retired = slot.lock().ok().and_then(|mut guard| guard.replace(next));
    }

    fn resolve(
        &self,
        game: &GameState,
        rhs: &[f64],
        session: &EditSession,
    ) -> Result<Option<ProductionSolution<F, ExpandedVarId>>, RuntimeError> {
        if self.game != *game {
            return Ok(None);
        }
        check_solve_cancelled()?;
        let result = self.lp.resolve(rhs, session);
        // Never convert cancellation into a second solve for diagnostics.
        check_solve_cancelled()?;
        Ok(result)
    }

    fn rhs<'a>(&self, values: &'a [f64]) -> Cow<'a, [f64]> {
        match &self.merged {
            None => Cow::Borrowed(values),
            Some(order) => Cow::Owned(order.rhs(values)),
        }
    }
}

/// A numeric request owns one pinned project and one compact table. It
/// cannot borrow another worker's research, catalog or prepared model.
#[derive(Clone)]
pub struct Calculation {
    inputs: ProjectSnapshot,
    table: Table,
}

#[derive(Clone)]
enum Table {
    Factory(FactoryId, FactoryInput<'static>),
    Universe(UniverseId, UniverseInput<'static>),
}

impl std::ops::Deref for Calculation {
    type Target = ProjectSnapshot;
    fn deref(&self) -> &Self::Target {
        &self.inputs
    }
}

impl Calculation {
    pub(super) fn read(
        scope: ReadScope<'_>,
        inputs: ProjectSnapshot,
        target: AnalysisScope,
    ) -> Self {
        let slots = &inputs.edit_sessions;
        let table = match target {
            AnalysisScope::Factory(id) => Table::Factory(
                id,
                Input::bind(&inputs, &slots.prepared, |base| base.world_values(scope))
                    .unwrap_or_else(|| Input::Full(Cow::Owned(scope.numerical_factory()))),
            ),
            AnalysisScope::Universe(id) => Table::Universe(
                id,
                Input::bind(&inputs, &slots.universe_prepared, |base| {
                    base.world_values(scope)
                })
                .unwrap_or_else(|| Input::Full(Cow::Owned(scope.numerical_universe()))),
            ),
        };
        Self { inputs, table }
    }

    /// Both cold and target-only calculations use the captured inputs.
    ///
    /// ```compile_fail,E0599
    /// fn mix(job: &metatorio_runtime::solve::Calculation, project: &metatorio_runtime::ProjectSnapshot) {
    ///     let _ = job.solve_with(project.resolve_accessibility());
    /// }
    /// ```
    pub fn solve(&self) -> Result<ScopedSolution, RuntimeError> {
        self.inputs.prepare_solve()?;
        match &self.table {
            Table::Factory(id, table) => {
                let game = self.inputs.factory_game_state(&table.frame().environment);
                let slots = &self.inputs.edit_sessions;
                let result = table.solve(
                    &self.inputs,
                    *id,
                    Cow::Owned(game),
                    &slots.factory,
                    &slots.prepared,
                )?;
                Ok(ScopedSolution::Factory(self.inputs.stamp(result)))
            }
            Table::Universe(id, table) => {
                table.solve(&self.inputs, *id).map(ScopedSolution::Universe)
            }
        }
    }
}

impl FactoryInput<'_> {
    fn solve(
        &self,
        inputs: &ProjectSnapshot,
        factory: FactoryId,
        game: Cow<'_, GameState>,
        session: &metatorio_solver::EditSession,
        slot: &FactorySlot,
    ) -> Result<SolveResult, RuntimeError> {
        check_solve_cancelled()?;
        let restored;
        let doc = match self {
            Self::Full(doc) => &**doc,
            Self::Targets { base, values } => {
                let rhs = base.rhs(values);
                if let Some(solution) = base.resolve(&game, &rhs, session)? {
                    return Ok(factory_result(
                        solution,
                        &base.origins,
                        base.table.boundary(rhs.iter().copied()),
                        inputs.project,
                        factory,
                        base.solver,
                        Default::default(),
                    ));
                }
                // The game changed, or we need the full feasibility diagnostics.
                // Keep all individual demands even for repeated target keys.
                let mut draft = base.table.clone();
                draft.id = factory;
                let order = Arc::make_mut(&mut draft.requirements);
                restore(&mut order.targets, &mut order.target_expressions, values);
                restored = draft;
                &restored
            }
        };
        // Never consult the slot a second time. A new frozen array must
        // replace the cached basis even if a series of edits cancelled out.
        solve_cold(
            inputs,
            (factory, doc),
            game,
            Some(session),
            Some(slot),
            None,
        )
    }
}

pub(super) fn solve_frame(
    snapshot: &ProjectSnapshot,
    factory: &FactoryFrame,
    game: Cow<'_, GameState>,
    session: Option<&metatorio_solver::EditSession>,
    templates: Option<&FactorySlot>,
    witnesses: Option<&mut Vec<MechanicId>>,
) -> Result<SolveResult, RuntimeError> {
    check_solve_cancelled()?;
    if let (Some(session), Some(slot), None) = (session, templates, &witnesses) {
        let table = Input::bind(snapshot, slot, |base| base.draft_values(factory))
            .unwrap_or(Input::Full(Cow::Borrowed(factory)));
        return table.solve(snapshot, factory.id, game, session, slot);
    }
    solve_cold(
        snapshot,
        (factory.id, factory),
        game,
        session,
        templates,
        witnesses,
    )
}

impl ProjectSnapshot {
    pub(super) fn stamp(&self, mut result: SolveResult) -> Published<SolveResult> {
        result.revision = self.revision;
        result.report.context_generation = Some(self.context_generation);
        Published::calculated(result, self.version())
    }
}

fn solve_cold(
    snapshot: &ProjectSnapshot,
    (factory_id, factory): (FactoryId, &FactoryFrame),
    game: std::borrow::Cow<'_, GameState>,
    session: Option<&metatorio_solver::EditSession>,
    templates: Option<&FactorySlot>,
    witnesses: Option<&mut Vec<MechanicId>>,
) -> Result<SolveResult, RuntimeError> {
    check_solve_cancelled()?;
    let prototype = &snapshot.store;
    let project = &snapshot.selected;
    // Planning checks the eligible prototypes as a set, including candidates
    // that could not be enumerated. A failed replay only checks active rows.
    let replay = witnesses.is_none();
    let finish = |solution, costs: &Origins<_>, boundary, receipts| {
        let mut result = factory_result(
            solution,
            costs,
            boundary,
            snapshot.project,
            factory_id,
            project.settings.solver,
            receipts,
        );
        if replay && let SolveStatus::NotSolved { description, .. } = &mut result.status {
            crate::auto_plan::fluids::explain_inlets(
                description,
                prototype,
                factory
                    .mechanics
                    .iter()
                    .filter(|e| e.enabled)
                    .map(|e| &e.mechanic),
            );
        }
        result
    };
    crate::validate::indicators(prototype, factory.budgets.iter().map(|b| &b.metric), false)?;
    let (target, merged) = inputs::merged_targets(&factory.targets);
    let mut origins = Origins::default();
    let (problem, routing) = build_factory_problem(
        prototype,
        project,
        factory,
        &game,
        target,
        Some(&mut origins),
    )?;
    let conversions = witnesses
        .as_ref()
        .map(|_| support::ConversionSupport::collect(&problem, &routing))
        .transpose()?;
    check_solve_cancelled()?;
    let mut prepared = None;
    // Explicit energy outlets have RHS-dependent direction and capacity.
    let templates = templates.filter(|_| !routing.active());
    let boundary = factory.boundary(problem.target.iter().map(|t| t.constant));
    let (mut solution, budgets) = if factory.budgets.is_empty() && !routing.ambiguous() {
        (
            problem.solve_and_prepare(session, |_| {}, templates.map(|_| &mut prepared)),
            vec![],
        )
    } else {
        crate::analysis::solve_document_budgets(problem, factory, &routing.exclusive, session)?
    };
    check_solve_cancelled()?;
    if let (Some(conversions), Some(witnesses), ProductionSolution::Solved { prim, .. }) =
        (conversions, witnesses, &solution)
    {
        witnesses.extend(conversions.active(prim).filter_map(|id| id.mechanic()));
    }
    let receipts = routing.decode(&mut solution)?;
    let mut result = finish(solution, &origins, boundary, receipts);
    result.report.budgets = budgets;
    if let (Some(slot), Some(lp)) = (templates, prepared) {
        Template::install(
            slot,
            snapshot,
            game.into_owned(),
            factory.clone(),
            merged,
            lp,
            origins,
        );
    }
    Ok(result)
}

pub(super) fn solve_universe_document(
    snapshot: &UniverseSnapshot,
) -> Result<Published<UniverseSolveResult>, RuntimeError> {
    check_solve_cancelled()?;
    let draft = snapshot.frame();
    let table = Input::bind(
        snapshot,
        &snapshot.edit_sessions.universe_prepared,
        |base| base.draft_values(draft),
    )
    .unwrap_or(Input::Full(Cow::Borrowed(draft)));
    snapshot.prepare_solve()?;
    table.solve(snapshot, draft.id)
}

impl UniverseInput<'_> {
    fn solve(
        &self,
        inputs: &ProjectSnapshot,
        universe: UniverseId,
    ) -> Result<Published<UniverseSolveResult>, RuntimeError> {
        let session = &inputs.edit_sessions.universe;
        let stamp = |mut result: UniverseSolveResult| {
            result.revision = inputs.revision;
            result.report.context_generation = Some(inputs.context_generation);
            Published::calculated(result, inputs.version())
        };
        let restored;
        let doc = match self {
            Self::Full(doc) => &**doc,
            Self::Targets { base, values } => {
                let game = inputs.base_game_state();
                let rhs = base.rhs(values);
                if let Some(solution) = base.resolve(&game, &rhs, session)? {
                    return Ok(stamp(universe::universe_result(
                        solution,
                        &base.origins,
                        base.table.boundary(rhs.iter().copied()),
                        inputs.project,
                        universe,
                        base.solver,
                        Default::default(),
                    )));
                }
                // Failed RHS solves need the original rows, including
                // individual demands, for infeasibility diagnostics.
                let mut draft = base.table.clone();
                draft.id = universe;
                let order = Arc::make_mut(&mut draft.requirements);
                restore(&mut order.targets, &mut order.target_expressions, values);
                restored = draft;
                &restored
            }
        };
        let current = UniverseInputs::new(inputs, doc);
        let (result, prepared) = universe::solve_for_calculation(&current, session)?;
        if let Some(model) = prepared {
            Template::install(
                &inputs.edit_sessions.universe_prepared,
                inputs,
                current.into_game(),
                doc.clone(),
                inputs::MergeOrder::for_template(&doc.targets, model.direct),
                model.lp,
                model.origins,
            );
        }
        Ok(stamp(result))
    }
}

#[cfg(test)]
mod located;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        ExternalInputAction, ExternalInputId, FactoryAction, HistoryAction, TargetAction,
        TargetExpressionAction, TargetExpressionId, TargetId,
    };
    use serde_json::json;

    const P: ProjectId = ProjectId(1);
    const F: FactoryId = FactoryId(2);

    fn catalog() -> PrototypeStore {
        PrototypeStore::load(&json!({"item":{"ore":{"stack_size":50}}})).unwrap()
    }

    fn runtime() -> Runtime {
        let ore = json!({"Item":{"id":"ore","quality":"normal"}});
        let doc = serde_json::from_value(json!({"projects":[{"id":P,"context_id":"main","factories":[{
            "id":F, "strict_source":true,
            "targets":[
                {"id":3,"flow":"Electricity","amount":1.0},
                {"id":4,"flow":"Electricity","amount":2.0},
                {"id":5,"flow":"Electricity","amount":0.0}
            ],
            "target_expressions":[{"id":6,"constant":4.0,"terms":[
                {"id":7,"flow":ore,"coefficient":2.0}
            ]}],
            "external_inputs":[{"id":9,"flow":"Electricity","penalty":5.0},{"id":10,"flow":ore,"penalty":7.0}]
        }]}]})).unwrap();
        let mut rt = Runtime::from_document(doc).unwrap();
        rt.install_context("main".into(), catalog()).unwrap();
        rt
    }

    fn edit(rt: &mut Runtime, action: FactoryAction) {
        rt.dispatch(AppMessage::Factory {
            project: P,
            factory: F,
            action,
        })
        .unwrap();
    }

    fn job(rt: &Runtime) -> Calculation {
        rt.calculation(P, F.into()).unwrap().resolve().unwrap()
    }

    fn cost(result: SolveResult) -> f64 {
        let SolveStatus::Solved { cost, .. } = result.status else {
            panic!("not solved: {:?}", result.status)
        };
        cost
    }

    fn compare_cold(rt: &mut Runtime) -> SolveStatus {
        let updated = rt.solve_factory(P, F).unwrap();
        let original = rt.solve_snapshot_inputs(P, F).unwrap();
        let cold = solve_frame(
            &original,
            original.frame(),
            Cow::Owned(original.game_state()),
            None,
            None,
            None,
        )
        .unwrap();
        assert_eq!(updated.status, cold.status);
        assert_eq!(updated.report.boundary, cold.report.boundary);
        assert_eq!(updated.revision, rt.state.revision());
        assert_eq!(
            updated.report.context_generation,
            Some(original.context_generation)
        );
        updated.status
    }

    fn compare(rt: &mut Runtime, expected: f64) {
        let SolveStatus::Solved { cost, .. } = compare_cold(rt) else {
            panic!("expected feasible")
        };
        assert!((cost - expected).abs() < 1e-7);
    }

    #[test]
    fn compact_demand_edits_keep_their_order_and_pin_the_matching_template() {
        let mut rt = runtime();
        assert!(matches!(job(&rt).table, Table::Factory(F, Input::Full(_))));
        compare(&mut rt, 29.);
        edit(
            &mut rt,
            FactoryAction::Table(crate::TableAction::Target(TargetAction::SetAmount {
                target: TargetId(4),
                amount: 6.,
            })),
        );
        edit(
            &mut rt,
            FactoryAction::Table(crate::TableAction::TargetExpression(
                TargetExpressionAction::SetConstant {
                    expression: TargetExpressionId(6),
                    constant: 6.,
                },
            )),
        );
        let saved = job(&rt);
        let Table::Factory(F, Input::Targets { base, values, .. }) = &saved.table else {
            panic!("lost the prepared structure")
        };
        assert_eq!(values, &[1., 6., 0., 6.]);
        assert_eq!(&*base.rhs(values), &[7., 6.]);
        // Row positions are frozen. Reorder the amounts at those positions:
        // both tiny contributions must survive on either side of a large one.
        for amounts in [[1e16, 1., 1., 6.], [1., 1., 1e16, 6.]] {
            assert_eq!(&*base.rhs(&amounts), &[1e16 + 2., 6.]);
        }
        compare(&mut rt, 56.);
        edit(
            &mut rt,
            FactoryAction::Table(crate::TableAction::ExternalInput(
                ExternalInputAction::SetPenalty {
                    input: ExternalInputId(9),
                    penalty: 9.,
                },
            )),
        );
        assert!(matches!(job(&rt).table, Table::Factory(F, Input::Full(_))));
        compare(&mut rt, 84.);
        rt.dispatch(AppMessage::History(HistoryAction::Undo))
            .unwrap();
        edit(
            &mut rt,
            FactoryAction::Table(crate::TableAction::TargetExpression(
                TargetExpressionAction::SetTermCoefficient {
                    expression: TargetExpressionId(6),
                    term: crate::TargetTermId(7),
                    coefficient: 1.,
                },
            )),
        );
        assert!(matches!(job(&rt).table, Table::Factory(F, Input::Full(_))));
        compare(&mut rt, 77.);
        rt.install_context("main".into(), catalog()).unwrap();
        assert!(matches!(job(&rt).table, Table::Factory(F, Input::Full(_))));
        let ScopedSolution::Factory(pinned) = saved.solve().unwrap() else {
            panic!("wrong scope")
        };
        assert_eq!(pinned.revision, saved.revision);
        let [electricity, ore] = pinned.report.boundary.as_slice() else {
            panic!("three duplicate orders and one expression must yield two ports")
        };
        assert_eq!(electricity.resource.flow, DualVar::Electricity);
        assert_eq!(electricity.direct_target, Some(7.));
        assert_eq!(ore.direct_target, None);
        assert_eq!(ore.amount, 3.);
        assert!((cost(pinned.into_result()) - 56.).abs() < 1e-7);
    }

    #[test]
    fn equal_rows_from_a_new_branch_reanchor_the_next_numeric_read() {
        use crate::{MechanicKind, MechanicListAction, analysis::AnalysisScope};
        let mut rt = runtime();
        compare(&mut rt, 29.);
        rt.dispatch(AppMessage::edit(
            P,
            F,
            crate::NewMechanic::new(MechanicKind::Recipe).at(None),
        ))
        .unwrap();
        let mechanic = rt
            .state
            .read_scope(P, AnalysisScope::Factory(F))
            .unwrap()
            .row(0)
            .id;
        rt.dispatch(AppMessage::edit(
            P,
            F,
            crate::ScopeAction::MechanicList(MechanicListAction::Remove { mechanic }),
        ))
        .unwrap();
        // Two coalesced edits restore the contents, not the old storage.
        assert!(matches!(job(&rt).table, Table::Factory(F, Input::Full(_))));
        compare(&mut rt, 29.);
        assert!(matches!(
            job(&rt).table,
            Table::Factory(F, Input::Targets { .. })
        ));
    }

    #[test]
    fn missing_supply_after_numeric_edit_restores_the_individual_demands_for_diagnostics() {
        let mut rt = runtime();
        edit(
            &mut rt,
            FactoryAction::Table(crate::TableAction::Target(TargetAction::SetFlow {
                target: TargetId(5),
                flow: DualVar::Heat,
            })),
        );
        compare(&mut rt, 29.);
        edit(
            &mut rt,
            FactoryAction::Table(crate::TableAction::Target(TargetAction::SetAmount {
                target: TargetId(5),
                amount: 1.,
            })),
        );
        let Table::Factory(F, Input::Targets { base, values }) = job(&rt).table else {
            panic!("expected the compact numerical path")
        };
        assert_eq!(base.rhs(&values).as_ref(), &[3., 1., 4.]);
        assert!(matches!(compare_cold(&mut rt),
            SolveStatus::NotSolved { no_provider, .. } if no_provider.contains(&DualVar::Heat)));
        rt.dispatch(AppMessage::History(HistoryAction::Undo))
            .unwrap();
        compare(&mut rt, 29.);
    }

    #[test]
    fn hard_constraints_always_bypass_an_unbudgeted_template() {
        let mut rt = runtime();
        compare(&mut rt, 29.);
        assert!(matches!(
            job(&rt).table,
            Table::Factory(F, Input::Targets { .. })
        ));
        rt.dispatch(AppMessage::edit(
            P,
            F,
            serde_json::from_value(json!({"set-budgets":{"budgets":[{"metric":"cost","max":1.}]}}))
                .unwrap(),
        ))
        .unwrap();
        assert!(matches!(job(&rt).table, Table::Factory(F, Input::Full(_))));
        assert!(matches!(
            rt.solve_factory(P, F).unwrap().status,
            SolveStatus::NotSolved { .. }
        ));
    }
}
