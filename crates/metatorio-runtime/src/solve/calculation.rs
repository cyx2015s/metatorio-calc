//! Numeric jobs pin a compact calculation table or only ordered amounts
//! and their exact prepared matrix. Both forms release the World before
//! the LP. Plan, analysis and cleanup probes never publish a template.
use super::*;
use crate::{
    FlowTarget, TargetExpression, UniverseDocument, UniverseId, UniverseSolveResult,
    state::read::ReadScope,
    universe::{self, UniverseInputs, UniverseVarId, VarOrigin},
};
use metatorio_core::LocatedDualVar;
use metatorio_production::PreparedTargets;
use metatorio_solver::EditSession;
use std::borrow::Cow;

type FactoryTemplate = Template<FactoryDocument, DualVar, ExpandedVarId, f64>;
type UniverseTemplate = Template<UniverseDocument, LocatedDualVar, UniverseVarId, VarOrigin>;
type Slot<T> = Mutex<Option<Arc<T>>>;
pub(super) type FactorySlot = Slot<FactoryTemplate>;
pub(super) type UniverseSlot = Slot<UniverseTemplate>;
type FactoryInput<'a> = Input<'a, FactoryDocument, DualVar, ExpandedVarId, f64>;
type UniverseInput<'a> = Input<'a, UniverseDocument, LocatedDualVar, UniverseVarId, VarOrigin>;

// One immutable template per scope kind and Runtime, never per project
// or history frame. Do not retain a ProjectSnapshot here: it owns the slots.
#[derive(Debug)]
pub(super) struct Template<D, F: IndexKey, V: IndexKey, O> {
    store: std::sync::Weak<PrototypeStore>,
    game: GameState,
    table: D,
    merged: Option<MergeOrder>,
    costs: crate::document::OrbitalTransportCosts,
    solver: metatorio_solver::LpSolver,
    lp: PreparedTargets<F, V>,
    origins: Origins<V, O>,
}

#[derive(Clone)]
enum Input<'a, D: Clone, F: IndexKey, V: IndexKey, O> {
    Full(Cow<'a, D>),
    Targets {
        base: Arc<Template<D, F, V, O>>,
        values: Vec<f64>,
    },
}

impl<D: Clone, F: IndexKey, V: IndexKey, O> Input<'_, D, F, V, O> {
    fn bind(
        inputs: &ProjectSnapshot,
        slot: &Slot<Template<D, F, V, O>>,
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
    fn document(&self) -> &D {
        match self {
            Self::Full(doc) => doc,
            Self::Targets { base, .. } => &base.table,
        }
    }
}

// Repeated direct demands are legal. Reproduce first-seen order and the
// exact additions used by inputs::targets. Expression RHSs remain separate.
type MergeOrder = (usize, Vec<usize>);

fn merge_order<F: IndexKey>(targets: &[FlowTarget<F>], direct: usize) -> Option<MergeOrder> {
    if direct == targets.len() {
        return None;
    }
    let mut slots = HashMap::with_capacity(direct);
    let indices = targets
        .iter()
        .map(|row| {
            let index = slots.len();
            *slots.entry(&row.flow).or_insert(index)
        })
        .collect();
    debug_assert_eq!(slots.len(), direct);
    Some((direct, indices))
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

impl<D, F: IndexKey, V: IndexKey, O> Template<D, F, V, O> {
    fn install(
        slot: &Slot<Self>,
        inputs: &ProjectSnapshot,
        game: GameState,
        table: D,
        merged: Option<MergeOrder>,
        lp: PreparedTargets<F, V>,
        origins: Origins<V, O>,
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
        values: &[f64],
        session: &EditSession,
    ) -> Result<Option<ProductionSolution<F, V>>, RuntimeError> {
        if self.game != *game {
            return Ok(None);
        }
        check_solve_cancelled()?;
        let result = self.lp.resolve(&self.rhs(values), session);
        // Never convert cancellation into a second solve for diagnostics.
        check_solve_cancelled()?;
        Ok(result)
    }

    fn rhs<'a>(&self, values: &'a [f64]) -> Cow<'a, [f64]> {
        let Some((unique, indices)) = &self.merged else {
            return Cow::Borrowed(values);
        };
        let mut result = vec![0.; *unique];
        for (&slot, &amount) in indices.iter().zip(values) {
            result[slot] += amount;
        }
        result.extend_from_slice(&values[indices.len()..]);
        Cow::Owned(result)
    }
}

#[derive(Clone)]
pub struct FactoryCalculation {
    inputs: ProjectSnapshot,
    factory: FactoryId,
    table: FactoryInput<'static>,
}

impl std::ops::Deref for FactoryCalculation {
    type Target = ProjectSnapshot;
    fn deref(&self) -> &Self::Target {
        &self.inputs
    }
}

impl FactoryCalculation {
    pub(super) fn read(scope: ReadScope<'_>, inputs: ProjectSnapshot, factory: FactoryId) -> Self {
        let table = Input::bind(&inputs, &inputs.edit_sessions.prepared, |base| {
            base.world_values(scope)
        })
        .unwrap_or_else(|| Input::Full(Cow::Owned(scope.numerical_factory())));
        Self {
            inputs,
            factory,
            table,
        }
    }

    pub fn solve_with(&self, access: &Accessibility) -> Result<SolveResult, RuntimeError> {
        check_solve_cancelled()?;
        let settings = &self.table.document().settings;
        let game = self.inputs.factory_game_state(settings, access);
        let result = self.table.solve(
            &self.inputs,
            self.factory,
            Cow::Owned(game),
            &self.inputs.edit_sessions.factory,
            &self.inputs.edit_sessions.prepared,
        )?;
        Ok(self.inputs.stamp(result))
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
                if let Some(solution) = base.resolve(&game, values, session)? {
                    return Ok(factory_result(
                        solution,
                        &base.origins,
                        inputs.project,
                        factory,
                        base.solver,
                        HashMap::new(),
                    ));
                }
                // The game changed, or we need the full feasibility diagnostics.
                // Keep all individual demands even for repeated target keys.
                let mut draft = base.table.clone();
                draft.id = factory;
                restore(&mut draft.targets, &mut draft.target_expressions, values);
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

pub(super) fn solve_document(
    snapshot: &SolveSnapshot,
    game: Cow<'_, GameState>,
    session: Option<&metatorio_solver::EditSession>,
    templates: Option<&FactorySlot>,
    witnesses: Option<&mut Vec<MechanicId>>,
) -> Result<SolveResult, RuntimeError> {
    check_solve_cancelled()?;
    let factory = &snapshot.factory_doc;
    if let (Some(session), Some(slot), None) = (session, templates, &witnesses) {
        let table = Input::bind(snapshot, slot, |base| base.draft_values(factory))
            .unwrap_or(Input::Full(Cow::Borrowed(factory)));
        return table.solve(snapshot, snapshot.factory, game, session, slot);
    }
    solve_cold(
        snapshot,
        (snapshot.factory, factory),
        game,
        session,
        templates,
        witnesses,
    )
}

impl ProjectSnapshot {
    pub(super) fn stamp(&self, mut result: SolveResult) -> SolveResult {
        result.revision = self.revision;
        result.report.accessibility_epoch = self.accessibility_epoch;
        result.report.context_generation = Some(self.context_generation);
        result
    }
}

fn solve_cold(
    snapshot: &ProjectSnapshot,
    (factory_id, factory): (FactoryId, &FactoryDocument),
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
    let finish = |solution, costs: &Origins<_, _>, receipts| {
        let mut result = factory_result(
            solution,
            costs,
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
    let target = inputs::targets(&factory.targets);
    let direct = target.len();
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
        .map(|_| {
            support::ConversionSupport::collect(&problem, &routing, |id| id.mechanic().is_some())
        })
        .transpose()?;
    check_solve_cancelled()?;
    let mut prepared = None;
    // Explicit energy outlets have RHS-dependent direction and capacity.
    let templates = templates.filter(|_| !routing.active());
    let (mut solution, budgets) = if factory.budgets.is_empty() && !routing.ambiguous() {
        (
            problem.solve_and_prepare(session, |_| {}, templates.map(|_| &mut prepared)),
            vec![],
        )
    } else {
        crate::analysis::solve_factory_budgets(problem, factory, &routing.exclusive, session)?
    };
    check_solve_cancelled()?;
    if let (Some(conversions), Some(witnesses), ProductionSolution::Solved { prim, .. }) =
        (conversions, witnesses, &solution)
    {
        witnesses.extend(conversions.active(prim).filter_map(|id| id.mechanic()));
    }
    let receipts = routing.decode(&mut solution, |id| {
        id.mechanic().expect("physical fuel row")
    })?;
    let mut result = finish(solution, &origins, receipts);
    result.report.budgets = budgets;
    if let (Some(slot), Some(lp)) = (templates, prepared) {
        Template::install(
            slot,
            snapshot,
            game.into_owned(),
            FactoryDocument {
                id: factory.id,
                settings: factory.settings.clone(),
                targets: factory.targets.clone(),
                target_expressions: factory.target_expressions.clone(),
                external_inputs: factory.external_inputs.clone(),
                mechanics: factory.mechanics.clone(),
                strict_source: factory.strict_source,
                strict_sink: factory.strict_sink,
                name: String::new(),
                budgets: Vec::new(),
                overrides: Default::default(),
                inspection_settings: Default::default(),
            },
            merge_order(&factory.targets, direct),
            lp,
            origins,
        );
    }
    Ok(result)
}

#[derive(Clone)]
pub struct UniverseCalculation {
    inputs: ProjectSnapshot,
    universe: UniverseId,
    table: UniverseInput<'static>,
}

impl std::ops::Deref for UniverseCalculation {
    type Target = ProjectSnapshot;
    fn deref(&self) -> &Self::Target {
        &self.inputs
    }
}

impl UniverseCalculation {
    pub(super) fn read(
        scope: ReadScope<'_>,
        inputs: ProjectSnapshot,
        universe: UniverseId,
    ) -> Self {
        let table = Input::bind(&inputs, &inputs.edit_sessions.universe_prepared, |base| {
            base.world_values(scope)
        })
        .unwrap_or_else(|| Input::Full(Cow::Owned(scope.numerical_universe())));
        Self {
            inputs,
            universe,
            table,
        }
    }

    pub fn solve_with(&self, access: &Accessibility) -> Result<UniverseSolveResult, String> {
        self.table.solve(&self.inputs, self.universe, access)
    }
}

pub(super) fn solve_universe_document(
    snapshot: &UniverseSnapshot,
    access: &Accessibility,
) -> Result<UniverseSolveResult, String> {
    let draft = &snapshot.universe_doc;
    let table = Input::bind(
        snapshot,
        &snapshot.edit_sessions.universe_prepared,
        |base| base.draft_values(draft),
    )
    .unwrap_or(Input::Full(Cow::Borrowed(draft)));
    table.solve(snapshot, draft.id, access)
}

impl UniverseInput<'_> {
    fn solve(
        &self,
        inputs: &ProjectSnapshot,
        universe: UniverseId,
        access: &Accessibility,
    ) -> Result<UniverseSolveResult, String> {
        check_solve_cancelled().map_err(|e| e.to_string())?;
        let session = &inputs.edit_sessions.universe;
        let stamp = |mut result: UniverseSolveResult| {
            result.revision = inputs.revision;
            result.report.accessibility_epoch = inputs.accessibility_epoch;
            result.report.context_generation = Some(inputs.context_generation);
            result
        };
        let restored;
        let doc = match self {
            Self::Full(doc) => &**doc,
            Self::Targets { base, values } => {
                let game = inputs.selected.game_state(&inputs.store, access);
                if let Some(solution) = base
                    .resolve(&game, values, session)
                    .map_err(|e| e.to_string())?
                {
                    return Ok(stamp(universe::universe_result(
                        solution,
                        &base.origins,
                        inputs.project,
                        universe,
                        base.solver,
                        HashMap::new(),
                    )));
                }
                // Failed RHS solves need the original rows, including
                // individual demands, for infeasibility diagnostics.
                let mut draft = base.table.clone();
                draft.id = universe;
                restore(&mut draft.targets, &mut draft.target_expressions, values);
                restored = draft;
                &restored
            }
        };
        let current =
            UniverseInputs::selected(&inputs.store, inputs.project, &inputs.selected, doc, access);
        let (result, prepared) = universe::solve_for_calculation(&current, session)?;
        if let Some(model) = prepared {
            Template::install(
                &inputs.edit_sessions.universe_prepared,
                inputs,
                current.into_game(),
                UniverseDocument {
                    id: doc.id,
                    targets: doc.targets.clone(),
                    target_expressions: doc.target_expressions.clone(),
                    external_inputs: doc.external_inputs.clone(),
                    mechanics: doc.mechanics.clone(),
                    strict_source: doc.strict_source,
                    strict_sink: doc.strict_sink,
                    name: String::new(),
                    budgets: Vec::new(),
                    overrides: Default::default(),
                    inspection_settings: Default::default(),
                },
                merge_order(&doc.targets, model.direct),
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
        rt.install_context("main".into(), catalog());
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

    fn job(rt: &Runtime) -> FactoryCalculation {
        rt.factory_calculation(P, F)
            .unwrap()
            .resolve()
            .unwrap()
            .into_inner()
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
        let access = original.resolve_accessibility();
        let cold = solve_document(
            &original,
            Cow::Owned(original.game_state(&access)),
            None,
            None,
            None,
        )
        .unwrap();
        assert_eq!(updated.status, cold.status);
        assert_eq!(updated.revision, rt.state.revision);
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
        assert!(matches!(job(&rt).table, Input::Full(_)));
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
        let Input::Targets { base, values, .. } = &saved.table else {
            panic!("lost the prepared structure")
        };
        assert_eq!(values, &[1., 6., 0., 6.]);
        assert_eq!(&*base.rhs(values), &[7., 6.]);
        // Duplicate addition must follow the original row order.
        assert_eq!(base.rhs(&[1e16, 1., 1., 6.])[0], 1e16);
        assert_eq!(base.rhs(&[1., 1., 1e16, 6.])[0], 1e16 + 2.);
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
        assert!(matches!(job(&rt).table, Input::Full(_)));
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
        assert!(matches!(job(&rt).table, Input::Full(_)));
        compare(&mut rt, 77.);
        rt.install_context("main".into(), catalog());
        assert!(matches!(job(&rt).table, Input::Full(_)));
        let pinned = saved.solve_with(&saved.resolve_accessibility()).unwrap();
        assert_eq!(pinned.revision, saved.revision);
        assert!((cost(pinned) - 56.).abs() < 1e-7);
    }

    #[test]
    fn equal_rows_from_a_new_branch_reanchor_the_next_numeric_read() {
        use crate::{MechanicKind, MechanicListAction, analysis::AnalysisScope};
        let mut rt = runtime();
        compare(&mut rt, 29.);
        edit(
            &mut rt,
            FactoryAction::AddMechanic(crate::NewMechanic::new(MechanicKind::Recipe)),
        );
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
        assert!(matches!(job(&rt).table, Input::Full(_)));
        compare(&mut rt, 29.);
        assert!(matches!(job(&rt).table, Input::Targets { .. }));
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
        let Input::Targets { base, values } = job(&rt).table else {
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
        assert!(matches!(job(&rt).table, Input::Targets { .. }));
        rt.dispatch(AppMessage::edit(
            P,
            F,
            serde_json::from_value(json!({"set-budgets":{"budgets":[{"metric":"cost","max":1.}]}}))
                .unwrap(),
        ))
        .unwrap();
        assert!(matches!(job(&rt).table, Input::Full(_)));
        assert!(matches!(
            rt.solve_factory(P, F).unwrap().status,
            SolveStatus::NotSolved { .. }
        ));
    }
}
