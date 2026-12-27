//! Numeric jobs pin either a compact factory or the ordered amounts and
//! their exact prepared matrix. Both forms release the World before the LP.
use super::*;
use crate::state::read::ReadScope;
use std::borrow::Cow;

#[derive(Clone)]
pub struct FactoryCalculation {
    inputs: ProjectSnapshot,
    factory: FactoryId,
    table: Input<'static>,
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
            scope.target_values(base)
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
        let settings = match &self.table {
            Input::Full(doc) => &doc.settings,
            Input::Targets { base, .. } => &base.factory.settings,
        };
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

type Templates = Mutex<Option<Arc<FactoryTemplate>>>;

#[derive(Clone)]
enum Input<'a> {
    Full(Cow<'a, FactoryDocument>),
    Targets {
        base: Arc<FactoryTemplate>,
        values: Vec<f64>,
    },
}

impl Input<'_> {
    fn bind(
        inputs: &ProjectSnapshot,
        slot: &Templates,
        read: impl FnOnce(&FactoryDocument) -> Option<Vec<f64>>,
    ) -> Option<Self> {
        // Clone the handle under the lock. Never hold it while reading rows.
        let base = slot.lock().ok()?.clone()?;
        let settings = &inputs.selected.settings;
        if base.store.as_ptr() != Arc::as_ptr(&inputs.store)
            || base.solver != settings.solver
            || base.costs != settings.orbital_transport_costs
        {
            return None;
        }
        let values = read(&base.factory)?;
        Some(Self::Targets { base, values })
    }

    fn solve(
        &self,
        inputs: &ProjectSnapshot,
        factory: FactoryId,
        game: Cow<'_, GameState>,
        session: &metatorio_solver::EditSession,
        slot: &Templates,
    ) -> Result<SolveResult, RuntimeError> {
        check_solve_cancelled()?;
        let restored;
        let doc = match self {
            Self::Full(doc) => &**doc,
            Self::Targets { base, values } => {
                if base.game == *game
                    && let Some(solution) = base.lp.resolve(&base.rhs(values), session)
                {
                    check_solve_cancelled()?;
                    return Ok(factory_result(
                        solution,
                        &base.variable_costs,
                        inputs.project,
                        factory,
                        base.solver,
                        HashMap::new(),
                    ));
                }
                // The game changed, or we need the full feasibility diagnostics.
                // Keep all individual demands even for repeated target keys.
                check_solve_cancelled()?;
                restored = base.restore(factory, values);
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
    templates: Option<&Templates>,
    witnesses: Option<&mut Vec<MechanicId>>,
) -> Result<SolveResult, RuntimeError> {
    check_solve_cancelled()?;
    let factory = &snapshot.factory_doc;
    if let (Some(session), Some(slot), None) = (session, templates, &witnesses) {
        let table = Input::bind(snapshot, slot, |base| {
            if !base.mechanics.same_storage(&factory.mechanics) {
                return None;
            }
            base.target_values(
                &factory.settings,
                (factory.strict_source, factory.strict_sink),
                &factory.budgets,
                factory.external_inputs.iter(),
                factory.targets.iter(),
                factory
                    .target_expressions
                    .iter()
                    .map(|row| (row.constant, row.terms.iter())),
            )
        })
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

impl FactoryTemplate {
    fn restore(&self, factory: FactoryId, values: &[f64]) -> FactoryDocument {
        let mut doc = self.factory.clone();
        doc.id = factory;
        let (direct, constants) = values.split_at(doc.targets.len());
        for (row, &amount) in doc.targets.iter_mut().zip(direct) {
            row.amount = amount;
        }
        for (row, &constant) in doc.target_expressions.iter_mut().zip(constants) {
            row.constant = constant;
        }
        doc
    }

    fn rhs<'a>(&self, values: &'a [f64]) -> std::borrow::Cow<'a, [f64]> {
        let Some((unique, indices)) = &self.merged else {
            return std::borrow::Cow::Borrowed(values);
        };
        let mut result = vec![0.; *unique];
        for (&slot, &amount) in indices.iter().zip(values) {
            result[slot] += amount;
        }
        result.extend_from_slice(&values[indices.len()..]);
        std::borrow::Cow::Owned(result)
    }
}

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
            std::borrow::Cow::Owned(original.game_state(&access)),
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
