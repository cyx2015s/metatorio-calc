//! Compare the numeric reader with an independently rebuilt physical model.
//! A draft may have been changed directly, without a World revision.
use super::*;
use crate::{
    ExternalInputId, LocatedExternalInput, LocatedTarget, TableAction, TargetAction,
    TargetExpression, TargetExpressionAction, TargetExpressionId, TargetId, TargetTerm,
    TargetTermId, UniverseAction, UniverseDocument, UniverseId, UniverseSolveResult,
    UniverseSolveStatus, analysis::AnalysisScope,
};
use metatorio_core::{LocatedDualVar, Location};
use serde_json::json;

const P: ProjectId = ProjectId(1);
const U: UniverseId = UniverseId(2);

fn catalog() -> PrototypeStore {
    PrototypeStore::load(&json!({"item":{"ore":{"stack_size":50}}, "planet":{"nauvis":{}}}))
        .unwrap()
}

fn located(site: Location, flow: DualVar) -> LocatedDualVar {
    LocatedDualVar::new(site, flow)
}

fn runtime() -> Runtime {
    let space = located(Location::Space, DualVar::Electricity);
    let planet = located(Location::planet("nauvis"), DualVar::Electricity);
    let ore = located(
        Location::Space,
        DualVar::Item(IdWithQuality::new("ore", "normal")),
    );
    let u = UniverseDocument {
        id: U,
        strict_source: true,
        strict_sink: true,
        targets: [(3, &space, 1.), (4, &planet, 2.), (5, &space, 3.)]
            .into_iter()
            .map(|(id, flow, amount)| LocatedTarget {
                id: TargetId(id),
                flow: flow.clone(),
                amount,
            })
            .collect(),
        target_expressions: vec![TargetExpression {
            id: TargetExpressionId(6),
            constant: 6.,
            terms: vec![TargetTerm {
                id: TargetTermId(7),
                flow: ore.clone(),
                coefficient: 2.,
            }],
        }],
        external_inputs: [(8, space, 5.), (9, planet, 7.), (10, ore, 11.)]
            .into_iter()
            .map(|(id, flow, penalty)| LocatedExternalInput {
                id: ExternalInputId(id),
                flow,
                penalty,
            })
            .collect(),
        ..Default::default()
    };
    let mut rt = Runtime::from_document(AppDocument {
        origin: Default::default(),
        projects: vec![crate::ProjectDocument {
            id: P,
            context_id: Some("main".into()),
            universes: vec![u],
            ..Default::default()
        }],
    })
    .unwrap();
    rt.install_context("main".into(), catalog()).unwrap();
    rt
}

fn edit(rt: &mut Runtime, action: TableAction<LocatedDualVar>) {
    rt.dispatch(AppMessage::Universe {
        project: P,
        universe: U,
        action: UniverseAction::Table(action),
    })
    .unwrap();
}

fn change(rt: &mut Runtime) {
    for (id, amount) in [(3, 4.), (4, 1.), (5, -1.)] {
        edit(
            rt,
            TableAction::Target(TargetAction::SetAmount {
                target: TargetId(id),
                amount,
            }),
        );
    }
    edit(
        rt,
        TableAction::TargetExpression(TargetExpressionAction::SetConstant {
            expression: TargetExpressionId(6),
            constant: 4.,
        }),
    );
}

fn cold(s: &UniverseSnapshot) -> UniverseSolveStatus {
    crate::universe::solve_universe_probe(&s.universe_inputs(), s.frame())
        .unwrap()
        .status
}

fn compare(rt: &Runtime, result: &UniverseSolveResult, expected: f64) {
    let current = rt.universe_snapshot_inputs(P, U).unwrap();
    assert_eq!(result.revision, current.revision);
    assert_eq!(
        result.report.context_generation,
        Some(current.context_generation)
    );
    assert_eq!(result.project, P);
    assert_eq!(result.universe, U);
    assert_eq!(result.status, cold(&current));
    let UniverseSolveStatus::Solved { cost, .. } = &result.status else {
        panic!("unexpected result {:?}", result.status)
    };
    assert!((cost - expected).abs() < 1e-8, "{cost} vs {expected}");
}

#[test]
fn dual_site_targets_bind_by_location_with_a_separate_expression() {
    let mut rt = runtime();
    let first = rt.universe_snapshot_inputs(P, U).unwrap();
    let base = first.frame();
    compare(&rt, &rt.solve_universe(P, U).unwrap(), 67.);
    change(&mut rt);
    let live = rt
        .state()
        .read_scope(P, AnalysisScope::Universe(U))
        .unwrap();
    let current = live.numerical_universe();
    let amounts = vec![4., 1., -1., 4.];
    assert_eq!(base.world_values(live), Some(amounts.clone()));
    assert_eq!(base.draft_values(&current), Some(amounts));
    compare(&rt, &rt.solve_universe(P, U).unwrap(), 44.);
    for mutate in [
        (|d: &mut crate::UniverseFrame| d.external_inputs[0].penalty += 1.)
            as fn(&mut crate::UniverseFrame),
        |d| d.external_inputs.swap(0, 1),
        |d| d.targets.swap(0, 1),
        |d| d.targets[1].flow.location = Location::Space,
        |d| d.strict_source = false,
        |d| d.strict_sink = false,
        |d| d.target_expressions[0].terms[0].coefficient = 0.,
        |d| d.target_expressions[0].terms[0].flow.location = Location::planet("nauvis"),
        |d| d.mechanics = Vec::new().into(),
    ] {
        let mut next = current.clone();
        mutate(&mut next);
        assert_eq!(base.draft_values(&next), None);
    }
    edit(
        &mut rt,
        TableAction::TargetExpression(TargetExpressionAction::SetTermCoefficient {
            expression: TargetExpressionId(6),
            term: TargetTermId(7),
            coefficient: 1.,
        }),
    );
    let live = rt
        .state()
        .read_scope(P, AnalysisScope::Universe(U))
        .unwrap();
    assert_eq!(base.world_values(live), None);
    compare(&rt, &rt.solve_universe(P, U).unwrap(), 66.);
}

fn job(rt: &Runtime) -> Calculation {
    rt.calculation(P, U.into()).unwrap().resolve().unwrap()
}
fn slot(rt: &Runtime) -> Arc<UniverseTemplate> {
    rt.edit_sessions
        .universe_prepared
        .lock()
        .unwrap()
        .clone()
        .unwrap()
}

#[test]
fn a_bound_job_owns_the_matching_matrix_and_never_consults_a_replaced_slot() {
    let mut rt = runtime();
    assert!(matches!(job(&rt).table, Table::Universe(U, Input::Full(_))));
    compare(&rt, &rt.solve_universe(P, U).unwrap(), 67.);
    let original = slot(&rt);
    change(&mut rt);
    let saved = job(&rt);
    let Table::Universe(U, Input::Targets { base, values }) = &saved.table else {
        panic!("universe did not reuse its LP")
    };
    assert!(Arc::ptr_eq(&original, base));
    assert_eq!(values, &[4., 1., -1., 4.]);
    assert_eq!(&*base.rhs(values), &[3., 1., 4.]);
    let ScopedSolution::Universe(answer) = saved.solve().unwrap() else {
        panic!("wrong scope")
    };
    compare(&rt, &answer, 44.);
    let [space, planet, ore] = answer.report.boundary.as_slice() else {
        panic!("expected two site-specific orders and one expression port")
    };
    assert_eq!(space.resource.location, Some(Location::Space));
    assert_eq!(space.direct_target, Some(3.));
    assert_eq!(planet.resource.location, Some(Location::planet("nauvis")));
    assert_eq!(planet.direct_target, Some(1.));
    assert_eq!(ore.direct_target, None);
    assert!(
        rt.universe_snapshot_inputs(P, U)
            .unwrap()
            .delivery(&answer)
            .is_ok()
    );
    assert!(Arc::ptr_eq(&slot(&rt), base));
    let token = metatorio_tasks::CancellationToken::default();
    token.cancel();
    token.scope(|| {
        assert!(matches!(
            saved.solve(),
            Err(crate::RuntimeError::SolveCancelled)
        ))
    });
    // Historical names or identical documents cannot substitute a new
    // catalog under the same string ID. A pinned worker finishes on its own.
    rt.install_context("main".into(), catalog()).unwrap();
    assert!(matches!(job(&rt).table, Table::Universe(U, Input::Full(_))));
    edit(
        &mut rt,
        TableAction::Target(TargetAction::SetAmount {
            target: TargetId(4),
            amount: 2.,
        }),
    );
    compare(&rt, &rt.solve_universe(P, U).unwrap(), 51.);
    let next = slot(&rt);
    assert!(!Arc::ptr_eq(base, &next));
    let ScopedSolution::Universe(held) = saved.solve().unwrap() else {
        panic!("wrong scope")
    };
    assert_eq!(held.status, answer.status);
    assert!(
        rt.universe_snapshot_inputs(P, U)
            .unwrap()
            .delivery(&held)
            .is_err()
    );
    assert_eq!(held.revision, answer.revision);
    assert_eq!(
        held.report.context_generation,
        answer.report.context_generation
    );
    assert!(Arc::ptr_eq(&slot(&rt), &next));
    // Neither the template nor the session should keep each other or
    // an obsolete catalog alive after the last in-flight reader finishes.
    let retired = Arc::downgrade(&saved.store);
    let shared = Arc::downgrade(&rt.edit_sessions);
    drop(saved);
    assert!(retired.upgrade().is_none());
    drop(rt);
    assert!(shared.upgrade().is_none());
}

#[test]
fn same_revision_drafts_cannot_borrow_a_changed_constraint_or_environment() {
    let rt = runtime();
    compare(&rt, &rt.solve_universe(P, U).unwrap(), 67.);
    let snapshot = rt.universe_snapshot_inputs(P, U).unwrap();
    let check = |draft: &UniverseSnapshot| {
        assert_eq!(draft.revision, snapshot.revision);
        let result = draft.solve().unwrap();
        assert_eq!(result.status, cold(draft));
        result
    };
    let first = slot(&rt);
    let mut rhs = snapshot.clone();
    rhs.trial().targets[0].amount = 8.;
    rhs.trial().target_expressions[0].constant = 8.;
    assert!(
        matches!(check(&rhs).status,UniverseSolveStatus::Solved{cost,..} if (cost-113.).abs()<1e-8)
    );
    assert!(Arc::ptr_eq(&slot(&rt), &first));
    // A price or a transport cost may leave the same physical matrix but
    // changes the objective. Production settings are checked after access.
    let mut price = rt.universe_snapshot_inputs(P, U).unwrap();
    *price.trial() = rhs.frame().clone();
    price.trial().external_inputs[1].penalty = 1.;
    assert!(
        matches!(check(&price).status,UniverseSolveStatus::Solved{cost,..} if (cost-101.).abs()<1e-8)
    );
    let second = slot(&rt);
    assert!(!Arc::ptr_eq(&second, &first));
    price
        .trial_settings()
        .orbital_transport_costs
        .rocket_export_per_kg += 1.;
    check(&price);
    let third = slot(&rt);
    assert!(!Arc::ptr_eq(&third, &second));
    price
        .trial_settings()
        .reactor_neighbours
        .insert("reactor".into(), 3);
    check(&price);
    assert!(!Arc::ptr_eq(&third, &slot(&rt)));
    // Same coefficient and same site as the ore expression, but this
    // now also constrains the direct electrical balance to a different RHS.
    let flow = price.frame().targets[0].flow.clone();
    price.trial().target_expressions[0].terms[0].flow = flow;
    assert!(matches!(
        check(&price).status,
        UniverseSolveStatus::NotSolved { .. }
    ));
}

#[test]
fn budget_or_missing_supply_cannot_turn_into_a_partial_numeric_answer() {
    let mut rt = runtime();
    compare(&rt, &rt.solve_universe(P, U).unwrap(), 67.);
    let first = slot(&rt);
    rt.dispatch(AppMessage::edit(
        P,
        U,
        serde_json::from_value(json!({
            "set-budgets":{"budgets":[{"metric":"cost","max":1.}]}
        }))
        .unwrap(),
    ))
    .unwrap();
    assert!(matches!(job(&rt).table, Table::Universe(U, Input::Full(_))));
    assert!(matches!(
        rt.solve_universe(P, U).unwrap().status,
        UniverseSolveStatus::NotSolved { .. }
    ));
    assert!(Arc::ptr_eq(&first, &slot(&rt)));
    rt.dispatch(AppMessage::History(crate::HistoryAction::Undo))
        .unwrap();
    compare(&rt, &rt.solve_universe(P, U).unwrap(), 67.);
    let mut draft = rt.universe_snapshot_inputs(P, U).unwrap();
    let heat = located(Location::Space, DualVar::Heat);
    draft.trial().targets.push(LocatedTarget {
        id: TargetId(12),
        flow: heat.clone(),
        amount: 0.,
    });
    assert!(matches!(
        draft.solve().unwrap().status,
        UniverseSolveStatus::Solved { .. }
    ));
    let cached = slot(&rt);
    draft.trial().targets[3].amount = 2.;
    assert!(cached.table.draft_values(draft.frame()).is_some());
    let missing = draft.solve().unwrap();
    assert_eq!(missing.status, cold(&draft));
    assert!(
        matches!(&missing.status,UniverseSolveStatus::NotSolved{no_provider,..} if no_provider.contains(&heat))
    );
    assert!(Arc::ptr_eq(&cached, &slot(&rt)));
}
