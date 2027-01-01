//! Warm and cold solves read exactly the same immutable World.
//! Reading an old snapshot never requires reconstructing an editable draft.
use super::*;
use crate::universe::{self, UniverseInputs};
use metatorio_factorio_project::frame::Requirements;
use std::borrow::Cow;

pub(super) type FactorySlot = Mutex<Option<Arc<Template>>>;

// Keep both the original order for comparison and the bound one for readout.
// Never retain a World, session, or catalog through the template.
#[derive(Debug)]
pub(super) struct Template {
    store: StoreIdentity,
    game: GameState,
    table: FactoryFrame,
    orders: Arc<Requirements>,
    merged: Option<inputs::MergeOrder>,
    costs: metatorio_factorio_project::document::OrbitalTransportCosts,
    solver: metatorio_solver::LpSolver,
    lp: Prepared,
    origins: Origins,
}

impl Template {
    fn solve(&self, inputs: &FactorySnapshot) -> Result<Option<ScopedSolution>, RuntimeError> {
        let settings = &inputs.selected.settings;
        if self.store != StoreIdentity::of(&inputs.store)
            || self.solver != settings.solver
            || self.costs != settings.orbital_transport_costs
        {
            return Ok(None);
        }
        let Some(values) = self.table.world_values(inputs.scope()) else {
            return Ok(None);
        };
        if self.game != inputs.base_game_state() {
            return Ok(None);
        }
        let rhs = self.rhs(&values);
        check_solve_cancelled()?;
        let result = self.lp.resolve(&rhs, &inputs.edit_sessions().factory);
        check_solve_cancelled()?;
        Ok(result.map(|solution| {
            inputs.stamp(self.origins.result(
                solution,
                crate::boundary::Boundary::of(
                    &self.orders,
                    self.table.strict_sink,
                    rhs.iter().copied(),
                ),
                (inputs.project, inputs.factory_id()),
                self.solver,
                Default::default(),
            ))
        }))
    }
    fn rhs<'a>(&self, values: &'a [f64]) -> Cow<'a, [f64]> {
        match &self.merged {
            None => Cow::Borrowed(values),
            Some(order) => Cow::Owned(order.rhs(values)),
        }
    }
}
impl ProjectSnapshot {
    pub(super) fn stamp(&self, mut result: SolveResult) -> ScopedSolution {
        result.revision = self.revision;
        result.report.context_generation = Some(self.context_generation);
        ScopedSolution::calculated(result, self.version())
    }
}

impl FactorySnapshot {
    pub fn solve(&self) -> Result<ScopedSolution, RuntimeError> {
        self.prepare_solve()?;
        let sessions = self.edit_sessions();
        // Take the reference out of the lock before reading the World or calling HiGHS.
        let previous = sessions
            .prepared
            .lock()
            .ok()
            .and_then(|guard| guard.clone());
        if let Some(template) = previous
            && let Some(result) = template.solve(self)?
        {
            return Ok(result);
        }
        let table = self.scope().numerical_factory(&self.store);
        let current = UniverseInputs::new(self, &table);
        let (result, prepared) = universe::solve_for_calculation(&current, &sessions.factory)?;
        if let Some(model) = prepared {
            let orders = current.parts().2.requirements.clone();
            let game = current.into_game();
            let next = Arc::new(Template {
                store: StoreIdentity::of(&self.store),
                game,
                table,
                merged: inputs::MergeOrder::for_template(&orders.targets, model.direct),
                orders,
                costs: self.selected.settings.orbital_transport_costs,
                solver: self.selected.settings.solver,
                lp: model.lp,
                origins: model.origins,
            });
            let _retired = sessions
                .prepared
                .lock()
                .ok()
                .and_then(|mut guard| guard.replace(next));
        }
        Ok(self.stamp(result))
    }
}

#[cfg(test)]
mod located;

#[cfg(test)]
mod tests {
    use super::*;
    use metatorio_factorio_project::{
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

    fn edit(rt: &mut Runtime, action: metatorio_factorio_project::ScopeAction) {
        rt.dispatch(AppMessage::edit(P, F, action)).unwrap();
    }

    fn cost(result: SolveResult) -> f64 {
        let SolveStatus::Solved { cost, .. } = result.status else {
            panic!("not solved: {:?}", result.status)
        };
        cost
    }

    fn compare_cold(rt: &mut Runtime) -> SolveStatus {
        let updated = rt.solve(P, F).unwrap().into_result();
        let original = rt.factory_snapshot(P, F).unwrap();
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
    fn demand_edits_history_and_reinstallation_keep_the_captured_order() {
        let mut rt = runtime();
        compare(&mut rt, 29.);
        edit(
            &mut rt,
            metatorio_factorio_project::ScopeAction::Target(TargetAction::SetAmount {
                target: TargetId(4),
                amount: 6.,
            }),
        );
        edit(
            &mut rt,
            metatorio_factorio_project::ScopeAction::TargetExpression(
                TargetExpressionAction::SetConstant {
                    expression: TargetExpressionId(6),
                    constant: 6.,
                },
            ),
        );
        let saved = rt.factory_snapshot(P, F).unwrap();
        compare(&mut rt, 56.);
        edit(
            &mut rt,
            metatorio_factorio_project::ScopeAction::ExternalInput(
                ExternalInputAction::SetPenalty {
                    input: ExternalInputId(9),
                    penalty: 9.,
                },
            ),
        );
        compare(&mut rt, 84.);
        rt.dispatch(AppMessage::History {
            project: None,
            action: HistoryAction::Undo,
        })
        .unwrap();
        edit(
            &mut rt,
            metatorio_factorio_project::ScopeAction::TargetExpression(
                TargetExpressionAction::SetTermCoefficient {
                    expression: TargetExpressionId(6),
                    term: metatorio_factorio_project::TargetTermId(7),
                    coefficient: 1.,
                },
            ),
        );
        compare(&mut rt, 77.);
        rt.install_context("main".into(), catalog()).unwrap();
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
    fn missing_supply_after_numeric_edit_restores_the_individual_demands_for_diagnostics() {
        let mut rt = runtime();
        edit(
            &mut rt,
            metatorio_factorio_project::ScopeAction::Target(TargetAction::SetFlow {
                target: TargetId(5),
                resource: DualVar::heat().into(),
            }),
        );
        compare(&mut rt, 29.);
        edit(
            &mut rt,
            metatorio_factorio_project::ScopeAction::Target(TargetAction::SetAmount {
                target: TargetId(5),
                amount: 1.,
            }),
        );
        assert!(matches!(compare_cold(&mut rt),
            SolveStatus::NotSolved { no_provider, .. } if no_provider.contains(&DualVar::heat().into())));
        rt.dispatch(AppMessage::History {
            project: None,
            action: HistoryAction::Undo,
        })
        .unwrap();
        compare(&mut rt, 29.);
    }
}
