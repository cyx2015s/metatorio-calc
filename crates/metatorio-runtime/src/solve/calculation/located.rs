//! Compare the numeric reader with an independently rebuilt physical model.
//! A draft may have been changed directly, without a World revision.
use super::*;
use metatorio_core::{Location, Resource};
use metatorio_factorio_engine::{SolveResult, SolveStatus};
use metatorio_factorio_model::{
    ExternalInput, ExternalInputId, FactoryId, FlowTarget, TargetExpression, TargetExpressionId,
    TargetId, TargetTerm, TargetTermId,
};
use metatorio_factorio_project::{FactoryDocument, TargetAction, TargetExpressionAction};
use serde_json::json;

const P: ProjectId = ProjectId(1);
const U: FactoryId = FactoryId(2);

fn catalog() -> PrototypeStore {
    PrototypeStore::load(&json!({"item":{"ore":{"stack_size":50}}, "planet":{"nauvis":{}}}))
        .unwrap()
}

fn located(site: Location, flow: DualVar) -> Resource {
    Resource::new(site, flow)
}

fn runtime() -> Runtime {
    let space = located(Location::space(), DualVar::electricity());
    let planet = located(Location::planet("nauvis"), DualVar::electricity());
    let ore = located(
        Location::space(),
        DualVar::item(IdWithQuality::new("ore", "normal")),
    );
    let u = FactoryDocument {
        id: U,
        strict_source: true,
        strict_sink: true,
        targets: [(3, &space, 1.), (4, &planet, 2.), (5, &space, 3.)]
            .into_iter()
            .map(|(id, flow, amount)| FlowTarget {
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
            .map(|(id, flow, penalty)| ExternalInput {
                id: ExternalInputId(id),
                flow,
                penalty,
            })
            .collect(),
        ..Default::default()
    };
    let mut rt = Runtime::from_document(AppDocument {
        origin: Default::default(),
        projects: vec![metatorio_factorio_project::ProjectDocument {
            scopes: vec![u.into()],
            id: P,
            context_id: Some("main".into()),
            ..Default::default()
        }],
    })
    .unwrap();
    rt.install_context("main".into(), catalog()).unwrap();
    rt
}

fn edit(rt: &mut Runtime, action: metatorio_factorio_project::ScopeAction) {
    rt.dispatch(AppMessage::edit(P, U, action)).unwrap();
}

fn change(rt: &mut Runtime) {
    for (id, amount) in [(3, 4.), (4, 1.), (5, -1.)] {
        edit(
            rt,
            metatorio_factorio_project::ScopeAction::Target(TargetAction::SetAmount {
                target: TargetId(id),
                amount,
            }),
        );
    }
    edit(
        rt,
        metatorio_factorio_project::ScopeAction::TargetExpression(
            TargetExpressionAction::SetConstant {
                expression: TargetExpressionId(6),
                constant: 4.,
            },
        ),
    );
}

fn cold(s: &FactorySnapshot) -> SolveStatus {
    metatorio_factorio_engine::solve(&s.factory_inputs(), None)
        .unwrap()
        .status
}

fn compare(rt: &Runtime, result: &SolveResult, expected: f64) {
    let current = rt.factory_snapshot(P, U).unwrap();
    assert_eq!(result.revision, current.revision);
    assert_eq!(
        result.report.context_generation,
        Some(current.context_generation)
    );
    assert_eq!(result.project, P);
    assert_eq!(result.scope, U.into());
    assert_eq!(result.status, cold(&current));
    let SolveStatus::Solved { cost, .. } = &result.status else {
        panic!("unexpected result {:?}", result.status)
    };
    assert!((cost - expected).abs() < 1e-8, "{cost} vs {expected}");
}

#[test]
fn dual_site_targets_bind_by_location_with_a_separate_expression() {
    let mut rt = runtime();
    compare(&rt, &rt.solve(P, U).unwrap(), 67.);
    change(&mut rt);
    compare(&rt, &rt.solve(P, U).unwrap(), 44.);
    edit(
        &mut rt,
        metatorio_factorio_project::ScopeAction::TargetExpression(
            TargetExpressionAction::SetTermCoefficient {
                expression: TargetExpressionId(6),
                term: TargetTermId(7),
                coefficient: 1.,
            },
        ),
    );
    compare(&rt, &rt.solve(P, U).unwrap(), 66.);
}

#[test]
fn solve_and_delivery_stay_bound_to_the_captured_world_across_reinstall() {
    let mut rt = runtime();
    compare(&rt, &rt.solve(P, U).unwrap(), 67.);
    change(&mut rt);
    let saved = rt.factory_snapshot(P, U).unwrap();
    let answer = saved.solve().unwrap();
    compare(&rt, &answer, 44.);
    let [space, planet, ore] = answer.report.boundary.as_slice() else {
        panic!("expected two site-specific orders and one expression port")
    };
    assert_eq!(space.resource.location, Some(Location::space()));
    assert_eq!(space.direct_target, Some(3.));
    assert_eq!(planet.resource.location, Some(Location::planet("nauvis")));
    assert_eq!(planet.direct_target, Some(1.));
    assert_eq!(ore.direct_target, None);
    assert!(rt.factory_snapshot(P, U).unwrap().delivery(&answer).is_ok());
    let token = metatorio_tasks::CancellationToken::default();
    token.cancel();
    token.scope(|| {
        assert!(matches!(
            saved.solve(),
            Err(metatorio_factorio_model::RuntimeError::SolveCancelled)
        ))
    });
    // Historical names or identical documents cannot substitute a new
    // catalog under the same string ID. A pinned worker finishes on its own.
    rt.install_context("main".into(), catalog()).unwrap();
    edit(
        &mut rt,
        metatorio_factorio_project::ScopeAction::Target(TargetAction::SetAmount {
            target: TargetId(4),
            amount: 2.,
        }),
    );
    compare(&rt, &rt.solve(P, U).unwrap(), 51.);
    let held = saved.solve().unwrap();
    assert_eq!(held.status, answer.status);
    assert!(rt.factory_snapshot(P, U).unwrap().delivery(&held).is_err());
    assert_eq!(held.revision, answer.revision);
    assert_eq!(
        held.report.context_generation,
        answer.report.context_generation
    );
    compare(&rt, &rt.solve(P, U).unwrap(), 51.);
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
fn budget_or_missing_supply_cannot_turn_into_a_partial_numeric_answer() {
    let mut rt = runtime();
    compare(&rt, &rt.solve(P, U).unwrap(), 67.);
    edit(
        &mut rt,
        metatorio_factorio_project::ScopeAction::SetBudgets(
            metatorio_factorio_project::BudgetEdit {
                budgets: vec![metatorio_factorio_model::budget::Budget {
                    metric: metatorio_factorio_model::budget::Indicator::Cost,
                    max: Some(1.),
                    min: None,
                    penalty: None,
                }],
                expected: None,
            },
        ),
    );
    assert!(matches!(
        rt.solve(P, U).unwrap().status,
        SolveStatus::NotSolved { .. }
    ));
    rt.dispatch(AppMessage::History {
        project: None,
        action: metatorio_factorio_project::HistoryAction::Undo,
    })
    .unwrap();
    compare(&rt, &rt.solve(P, U).unwrap(), 67.);
    let heat = located(Location::space(), DualVar::heat());
    edit(
        &mut rt,
        metatorio_factorio_project::ScopeAction::Target(TargetAction::add(heat.clone(), 0.)),
    );
    compare(&rt, &rt.solve(P, U).unwrap(), 67.);
    let target = rt.state().read_scope(P, U).unwrap().target_id(3).unwrap();
    edit(
        &mut rt,
        metatorio_factorio_project::ScopeAction::Target(TargetAction::SetAmount {
            target,
            amount: 2.,
        }),
    );
    let draft = rt.factory_snapshot(P, U).unwrap();
    let missing = draft.solve().unwrap();
    assert_eq!(missing.status, cold(&draft));
    assert!(
        matches!(&missing.status,SolveStatus::NotSolved{no_provider,..} if no_provider.contains(&heat.into()))
    );
}
