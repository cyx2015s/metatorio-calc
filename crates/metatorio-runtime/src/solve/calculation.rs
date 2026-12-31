//! Numeric jobs pin a compact calculation table or only ordered amounts
//! and their exact prepared matrix. Both forms release the World before
//! the LP. Plan, analysis and cleanup probes never publish a template.
use super::*;
use crate::{
    FlowTarget, TargetExpression,
    analysis::AnalysisScope,
    state::read::ReadScope,
    universe::{self, UniverseInputs},
};
use metatorio_solver::EditSession;
use std::borrow::Cow;

type Slot = Mutex<Option<Arc<Template>>>;
pub(super) type FactorySlot = Slot;

// A template owns no ProjectSnapshot: project inputs own its slot.
// Keep the raw table for edit guards and already bound order for readout.
#[derive(Debug)]
pub(super) struct Template {
    store: StoreIdentity,
    game: GameState,
    table: FactoryFrame,
    orders: Arc<Requirements<metatorio_core::Resource>>,
    merged: Option<inputs::MergeOrder>,
    costs: crate::document::OrbitalTransportCosts,
    solver: metatorio_solver::LpSolver,
    lp: stocks::Prepared<metatorio_core::Resource>,
    origins: Origins<Option<metatorio_core::Location>>,
}

#[derive(Clone)]
enum Input<'a> {
    Full(Cow<'a, FactoryFrame>),
    Targets {
        base: Arc<Template>,
        values: Vec<f64>,
    },
}

impl Input<'_> {
    fn bind(
        inputs: &ProjectSnapshot,
        slot: &Slot,
        read: impl FnOnce(&FactoryFrame) -> Option<Vec<f64>>,
    ) -> Option<Self> {
        let base = slot.lock().ok()?.clone()?;
        let settings = &inputs.selected.settings;
        if base.store != StoreIdentity::of(&inputs.store)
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

impl Template {
    fn install(
        slot: &Slot,
        inputs: &ProjectSnapshot,
        game: GameState,
        table: FactoryFrame,
        orders: Arc<Requirements<metatorio_core::Resource>>,
        merged: Option<inputs::MergeOrder>,
        lp: stocks::Prepared<metatorio_core::Resource>,
        origins: Origins<Option<metatorio_core::Location>>,
    ) {
        let next = Arc::new(Self {
            store: StoreIdentity::of(&inputs.store),
            game,
            table,
            orders,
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
    ) -> Result<Option<ProductionSolution<metatorio_core::Resource, ExpandedVarId>>, RuntimeError>
    {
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
    id: FactoryId,
    table: Input<'static>,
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
        let table = Input::bind(&inputs, &slots.prepared, |base| base.world_values(scope))
            .unwrap_or_else(|| Input::Full(Cow::Owned(scope.numerical_factory(&inputs.store))));
        Self {
            inputs,
            id: target,
            table,
        }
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
        self.table.solve(&self.inputs, self.id)
    }
}
impl ProjectSnapshot {
    pub(super) fn stamp(&self, mut result: SolveResult) -> ScopedSolution {
        result.revision = self.revision;
        result.report.context_generation = Some(self.context_generation);
        ScopedSolution::calculated(result, self.version())
    }
}

pub(super) fn solve_document(snapshot: &SolveSnapshot) -> Result<ScopedSolution, RuntimeError> {
    check_solve_cancelled()?;
    let draft = snapshot.frame();
    let table = Input::bind(snapshot, &snapshot.edit_sessions.prepared, |base| {
        base.draft_values(draft)
    })
    .unwrap_or(Input::Full(Cow::Borrowed(draft)));
    snapshot.prepare_solve()?;
    table.solve(snapshot, draft.id)
}

impl Input<'_> {
    fn solve(
        &self,
        inputs: &ProjectSnapshot,
        universe: FactoryId,
    ) -> Result<ScopedSolution, RuntimeError> {
        let session = &inputs.edit_sessions.factory;
        let restored;
        let doc = match self {
            Self::Full(doc) => &**doc,
            Self::Targets { base, values } => {
                let game = inputs.base_game_state();
                let rhs = base.rhs(values);
                if let Some(solution) = base.resolve(&game, &rhs, session)? {
                    return Ok(inputs.stamp(base.origins.result(
                        solution,
                        crate::boundary::Boundary::of(
                            &base.orders,
                            base.table.strict_sink,
                            rhs.iter().copied(),
                        ),
                        (inputs.project, universe.into()),
                        base.solver,
                        Default::default(),
                        |site| site.clone(),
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
            let order = current.parts().2.requirements.clone();
            Template::install(
                &inputs.edit_sessions.prepared,
                inputs,
                current.into_game(),
                doc.clone(),
                order.clone(),
                inputs::MergeOrder::for_template(&order.targets, model.direct),
                model.lp,
                model.origins,
            );
        }
        Ok(inputs.stamp(result))
    }
}

#[cfg(test)]
mod located;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        ExternalInputAction, ExternalInputId, HistoryAction, TargetAction, TargetExpressionAction,
        TargetExpressionId, TargetId,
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

    fn edit(rt: &mut Runtime, action: crate::ScopeAction) {
        rt.dispatch(AppMessage::edit(P, F, action)).unwrap();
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
        let updated = rt.solve(P, F).unwrap().into_result();
        let original = rt.solve_snapshot_inputs(P, F).unwrap();
        let inputs = original.universe_inputs();
        let cold = universe::solve_universe_probe(&inputs, inputs.parts().2).unwrap();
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
        assert!(matches!(job(&rt).table, Input::Full(_)));
        compare(&mut rt, 29.);
        edit(
            &mut rt,
            crate::ScopeAction::Target(TargetAction::SetAmount {
                target: TargetId(4),
                amount: 6.,
            }),
        );
        edit(
            &mut rt,
            crate::ScopeAction::TargetExpression(TargetExpressionAction::SetConstant {
                expression: TargetExpressionId(6),
                constant: 6.,
            }),
        );
        let saved = job(&rt);
        let Input::Targets { base, values, .. } = &saved.table else {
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
            crate::ScopeAction::ExternalInput(ExternalInputAction::SetPenalty {
                input: ExternalInputId(9),
                penalty: 9.,
            }),
        );
        assert!(matches!(job(&rt).table, Input::Full(_)));
        compare(&mut rt, 84.);
        rt.dispatch(AppMessage::History {
            project: None,
            action: HistoryAction::Undo,
        })
        .unwrap();
        edit(
            &mut rt,
            crate::ScopeAction::TargetExpression(TargetExpressionAction::SetTermCoefficient {
                expression: TargetExpressionId(6),
                term: crate::TargetTermId(7),
                coefficient: 1.,
            }),
        );
        assert!(matches!(job(&rt).table, Input::Full(_)));
        compare(&mut rt, 77.);
        rt.install_context("main".into(), catalog()).unwrap();
        assert!(matches!(job(&rt).table, Input::Full(_)));
        let pinned = saved.solve().unwrap();
        assert_eq!(pinned.revision, saved.revision);
        let [electricity, ore] = pinned.report.boundary.as_slice() else {
            panic!("three duplicate orders and one expression must yield two ports")
        };
        assert_eq!(electricity.resource.flow, DualVar::electricity());
        assert_eq!(electricity.direct_target, Some(7.));
        assert_eq!(ore.direct_target, None);
        assert_eq!(ore.amount, 3.);
        assert!((cost(pinned.into_result()) - 56.).abs() < 1e-7);
    }

    #[test]
    fn equal_rows_from_a_new_branch_reanchor_the_next_numeric_read() {
        use crate::{MechanicKind, MechanicListAction};
        let mut rt = runtime();
        compare(&mut rt, 29.);
        rt.dispatch(AppMessage::edit(
            P,
            F,
            crate::NewMechanic::new(MechanicKind::Recipe).at(None),
        ))
        .unwrap();
        let mechanic = rt.state.read_scope(P, F).unwrap().row(0).id;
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
            crate::ScopeAction::Target(TargetAction::SetFlow {
                target: TargetId(5),
                resource: DualVar::heat().into(),
            }),
        );
        compare(&mut rt, 29.);
        edit(
            &mut rt,
            crate::ScopeAction::Target(TargetAction::SetAmount {
                target: TargetId(5),
                amount: 1.,
            }),
        );
        let Input::Targets { base, values } = job(&rt).table else {
            panic!("expected the compact numerical path")
        };
        assert_eq!(base.rhs(&values).as_ref(), &[3., 1., 4.]);
        assert!(matches!(compare_cold(&mut rt),
            SolveStatus::NotSolved { no_provider, .. } if no_provider.contains(&DualVar::heat().into())));
        rt.dispatch(AppMessage::History {
            project: None,
            action: HistoryAction::Undo,
        })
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
            rt.solve(P, F).unwrap().status,
            SolveStatus::NotSolved { .. }
        ));
    }
}
