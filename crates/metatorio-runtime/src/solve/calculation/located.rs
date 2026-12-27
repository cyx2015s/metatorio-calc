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
        schema_version: crate::DOCUMENT_SCHEMA_VERSION,
        projects: vec![ProjectDocument {
            id: P,
            context_id: Some("main".into()),
            universes: vec![u],
            ..Default::default()
        }],
    })
    .unwrap();
    rt.install_context("main".into(), catalog());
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
    let access = s.resolve_accessibility();
    crate::universe::solve_universe_probe(&s.universe_inputs(&access), &s.universe_doc)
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
    assert_eq!(
        result.report.accessibility_epoch,
        current.accessibility_epoch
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
    let base = &first.universe_doc;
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
        (|d: &mut UniverseDocument| d.external_inputs[0].penalty += 1.)
            as fn(&mut UniverseDocument),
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
