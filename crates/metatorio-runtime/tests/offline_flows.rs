//! A missing catalog postpones name lookup, not identity checks.
use metatorio_core::Resource;
use metatorio_core::{DualVar, IdWithQuality, Location, dual_var::HeatTemperature};
use metatorio_data::store::PrototypeStore;
use metatorio_factorio_engine::SolveStatus;
use metatorio_factorio_model::{
    Diagnostic, ExternalInputId, ExternalPrice, FactoryId, ProjectId, TargetExpressionId, TargetId,
    TargetTermId,
};
use metatorio_factorio_project::{
    AppMessage, ExpressionTerm, ExternalInputAction, NewTarget, RuntimeState, ScopeAction,
    TargetAction, TargetExpressionAction,
};
use metatorio_runtime::*;
use serde_json::json;

const P: ProjectId = ProjectId(1);
const F: FactoryId = FactoryId(2);
const U: FactoryId = FactoryId(3);

fn document() -> serde_json::Value {
    json!({"projects":[{"id":P, "context_id":"game",
        "settings":{"quality_limit":"normal","all_accessible":false},
        "factories":[{"id":F}], "universes":[{"id":U}]
    }]})
}

fn factory(action: ScopeAction) -> AppMessage {
    AppMessage::edit(P, F, action)
}
fn universe(action: ScopeAction) -> AppMessage {
    AppMessage::edit(P, U, action)
}
fn space(flow: DualVar) -> Resource {
    Resource::new(Location::space(), flow)
}
fn game() -> PrototypeStore {
    PrototypeStore::load(&json!({
        "quality":{"normal":{"level":0,"next":"rare"},"rare":{"level":1}},
        "item":{"mod:part":{}}, "fluid":{"water":{"default_temperature":-80, "max_temperature":165}}
    }))
    .unwrap()
}

#[test]
fn placeholder_in_old_rows_does_not_authorize_new_writes_or_prevent_repairs() {
    fn check<T: serde::Serialize + Into<metatorio_core::Resource>>(
        scope: FactoryId,
        locate: impl Fn(DualVar) -> T,
    ) {
        use ScopeAction::{ExternalInput, Target, TargetExpression};
        let edit = |action| AppMessage::edit(P, scope, action);
        let unknown = locate(DualVar::default());
        let mut doc = document();
        let key = if scope == F { "factories" } else { "universes" };
        let owner = &mut doc["projects"][0][key][0];
        owner["targets"] = json!([{"id":4,"flow":unknown,"amount":1}]);
        owner["target_expressions"] = json!([{"id":5,"terms":[{"id":6,"flow":unknown}]}]);
        owner["external_inputs"] = json!([{"id":7,"flow":unknown,"penalty":1}]);
        let mut state = RuntimeState::new(serde_json::from_value(doc).unwrap()).unwrap();

        let unknown: metatorio_core::Resource = unknown.into();
        let target = |resource| {
            Target(TargetAction::SetFlow {
                target: TargetId(4),
                resource,
            })
        };
        let expression = TargetExpressionId(5);
        let term = |resource| {
            TargetExpression(TargetExpressionAction::SetTermFlow {
                expression,
                term: TargetTermId(6),
                resource,
            })
        };
        let input = |resource| {
            ExternalInput(ExternalInputAction::SetFlow {
                input: ExternalInputId(7),
                resource,
            })
        };
        let valid: metatorio_core::Resource =
            locate(DualVar::custom("mod:uninstalled".into())).into();
        state.dispatch(edit(target(valid.clone()))).unwrap();
        state.undo().unwrap();
        let before = state.read_snapshot();
        let history = state.history_status();
        assert!(history.workspace.redo.is_some());

        // Even a no-op on the same ID or a hit on an existing quote must
        // check the supplied key. These edits must leave redo available.
        for action in [
            Target(TargetAction::add(unknown.clone(), 1.)),
            target(unknown.clone()),
            TargetExpression(TargetExpressionAction::Add {
                id: None,
                constant: 1.,
                terms: vec![ExpressionTerm {
                    id: None,
                    resource: unknown.clone(),
                    coefficient: 0.,
                }],
            }),
            TargetExpression(TargetExpressionAction::AddTerm {
                expression,
                id: None,
                resource: unknown.clone(),
                coefficient: 0.,
            }),
            term(unknown.clone()),
            ExternalInput(ExternalInputAction::add(unknown.clone(), 1.)),
            input(unknown.clone()),
            ExternalInput(ExternalInputAction::SetPrices {
                prices: vec![
                    ExternalPrice {
                        resource: valid.clone(),
                        penalty: 2.,
                    },
                    ExternalPrice {
                        resource: unknown.clone(),
                        penalty: 3.,
                    },
                ],
            }),
        ] {
            let diagnostic = Diagnostic::from(state.dispatch(edit(action)).unwrap_err());
            assert_eq!(diagnostic.code, "invalid-flow");
            assert_eq!(diagnostic.flows.as_slice(), std::slice::from_ref(&unknown));
        }
        assert!(before.is_current(&state));
        assert_eq!(state.history_status(), history);
        assert!(state.redo().unwrap().changed);
        assert!(!state.dispatch(edit(target(valid.clone()))).unwrap().changed);
        assert!(state.dispatch(edit(term(valid.clone()))).unwrap().changed);
        assert!(state.dispatch(edit(input(valid))).unwrap().changed);
        assert_eq!(
            state.read_scope(P, scope).unwrap().external_input_count(),
            1
        );
        let receipt = state
            .dispatch(edit(Target(TargetAction::add(
                locate(DualVar::fluid_fuel(String::new())),
                0.,
            ))))
            .unwrap();
        assert_eq!(receipt.created.targets, [TargetId(8)]);
    }
    check(F, |flow| flow);
    check(U, space);
}

fn goals<T: Into<metatorio_core::Resource>>(first: T, last: T) -> ScopeAction {
    ScopeAction::Target(TargetAction::AddMany {
        targets: vec![
            NewTarget {
                resource: first.into(),
                amount: -1.,
            },
            NewTarget {
                resource: last.into(),
                amount: 3.,
            },
        ],
    })
}

#[test]
fn batch_rejects_invalid_final_key_with_or_without_a_catalog() {
    let water = |temperature: [i32; 2]| DualVar::fluid("water".into(), temperature.map(Into::into));
    let heat = |value| DualVar::heat_grade(HeatTemperature(value));
    let first = DualVar::item(IdWithQuality::new("mod:part", "rare"));
    let mut runtime = Runtime::from_document(serde_json::from_value(document()).unwrap()).unwrap();
    for mounted in [false, true] {
        if mounted {
            runtime.install_context("game".into(), game()).unwrap();
        }
        let before = runtime.state().read_snapshot();
        for bad in [
            DualVar::default(),
            heat(f64::NAN),
            heat(f64::INFINITY),
            heat(15.),
            water([165, 15]),
            DualVar::entity(IdWithQuality::new("", "normal")),
            DualVar::item(IdWithQuality::new("mod:part", "")),
            DualVar::virtual_science(String::new()),
        ] {
            let site = Location::space().named("卸货区");
            for (location, message) in [
                (None, factory(goals(first.clone(), bad.clone()))),
                (
                    Some(site.clone()),
                    universe(goals(
                        space(first.clone()),
                        Resource::new(site, bad.clone()),
                    )),
                ),
            ] {
                let error = Diagnostic::from(runtime.dispatch(message).unwrap_err());
                assert_eq!(error.code, "invalid-flow");
                assert_eq!(
                    error.flows,
                    [metatorio_core::Resource {
                        dimensions: Default::default(),
                        location,
                        flow: bad.clone()
                    }]
                );
            }
        }
        let missing = Resource::new(Location::planet(""), DualVar::heat());
        assert!(
            runtime
                .dispatch(universe(goals(space(first.clone()), missing)))
                .is_err()
        );
        if mounted {
            // A structurally valid grade still cannot bypass a mounted catalog.
            for message in [
                factory(goals(first.clone(), water([-90, -81]))),
                universe(goals(space(first.clone()), space(water([166, 170])))),
            ] {
                let error = Diagnostic::from(runtime.dispatch(message).unwrap_err());
                assert_eq!(error.code, "invalid-flow");
            }
        }
        assert!(before.is_current(runtime.state()));
        assert!(runtime.state().history_status().workspace.undo.is_none());
    }
    let receipt = runtime
        .dispatch(factory(goals(water([-80, -40]), water([-40, -40]))))
        .unwrap();
    assert_eq!(receipt.created.targets, [TargetId(4), TargetId(5)]);
    assert_eq!(
        runtime.effective_quality_limit(P, None).unwrap().as_deref(),
        Some("normal")
    );
}

#[cfg(feature = "highs")]
#[test]
fn offline_repeated_signed_targets_solve_at_their_actual_grade_after_mount() {
    let mut runtime = Runtime::from_document(serde_json::from_value(document()).unwrap()).unwrap();
    let part = DualVar::item(IdWithQuality::new("mod:part", "rare"));
    for message in [
        factory(goals(part.clone(), part.clone())),
        universe(goals(space(part.clone()), space(part.clone()))),
        factory(ScopeAction::ExternalInput(ExternalInputAction::add(
            part.clone(),
            4.,
        ))),
        universe(ScopeAction::ExternalInput(ExternalInputAction::add(
            space(part),
            4.,
        ))),
    ] {
        assert!(runtime.dispatch(message).unwrap().changed);
    }
    let before = runtime.state().read_snapshot();
    runtime.install_context("game".into(), game()).unwrap();
    assert_eq!(
        runtime.effective_quality_limit(P, None).unwrap().as_deref(),
        Some("rare")
    );
    let SolveStatus::Solved { cost, .. } = runtime.solve(P, F).unwrap().status else {
        panic!()
    };
    let SolveStatus::Solved { cost: located, .. } = runtime.solve(P, U).unwrap().status else {
        panic!()
    };
    assert_eq!((cost, located), (8., 8.));
    assert!(before.is_current(runtime.state()));
}
