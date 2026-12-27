//! File IDs may repeat in imported documents. A selected configuration
//! must retain its actual entity, including extensions that have no DTO.
use super::*;
use metatorio_core::{LocatedMechanic, Mechanic};
const LOCAL: AnalysisScope = AnalysisScope::Factory(F);
const NETWORK: AnalysisScope = AnalysisScope::Universe(UniverseId(7));

fn annotated(preserve: bool) -> RuntimeState {
    let hot = json!({"type":"generator","temperature":500});
    let cold = json!({"type":"generator","temperature":165});
    let route = json!({"type":"orbital-drop","location":{"kind":"planet","name":"nauvis"}});
    let mut state = RuntimeState::new(serde_json::from_value(json!({
        "projects":[{"id":P,"planning":{"preserve_existing_mechanics":preserve},
            "factories":[{"id":F,"strict_source":true,"mechanics":[
                {"id":3,"mechanic":cold}, {"id":3,"mechanic":hot},
                {"id":4,"mechanic":hot}, {"id":5,"enabled":false,"mechanic":{"type":"solar"}}
            ]}],
            "universes":[{"id":7,"strict_source":true,"mechanics":[
                {"id":3,"mechanic":{"type":"rocket-export","location":route["location"]}},
                {"id":3,"mechanic":route}, {"id":4,"mechanic":route},
                {"id":5,"enabled":false,"mechanic":{"type":"local","location":{"kind":"space"},"mechanic":hot}}
            ]}]
        }]
    })).unwrap()).unwrap();
    let snapshot = state.read_snapshot();
    state
        .edit_components(&snapshot, "mark rows", |edit| {
            for target in [LOCAL, NETWORK] {
                let rows = snapshot.scope(P, target).unwrap();
                for index in 0..rows.len() {
                    let entity = rows.row_entity(index).unwrap();
                    edit.set(entity, Caption(index.to_string()))?;
                }
                edit.set(rows.entity(), Pin(rows.row_entity(1).unwrap()))?;
            }
            Ok(())
        })
        .unwrap();
    state
}

fn apply(state: &mut RuntimeState, target: AnalysisScope, request: &[usize]) -> DispatchResult {
    let rows = state.read_scope(P, target).unwrap();
    match target {
        AnalysisScope::Factory(id) => {
            let plan: Vec<Mechanic> = request
                .iter()
                .map(|&i| rows.factory_entry(i).unwrap().mechanic)
                .collect();
            state.apply_auto_plan(P, id, plan).unwrap()
        }
        AnalysisScope::Universe(id) => {
            let plan: Vec<LocatedMechanic> = request
                .iter()
                .map(|&i| rows.universe_entry(i).unwrap().mechanic)
                .collect();
            state.apply_universe_auto_plan(P, id, plan).unwrap()
        }
    }
}

// Replacing raw rows doesn't carry the strict-source semantics of planning.
#[test]
fn an_empty_replacement_keeps_redo_but_an_empty_plan_can_still_set_strict_supply() {
    let mut state = RuntimeState::new(
        serde_json::from_value(json!({
            "projects":[{"id":P,"factories":[{"id":F,"strict_source":false}]}]
        }))
        .unwrap(),
    )
    .unwrap();
    state
        .dispatch(AppMessage::Factory {
            project: P,
            factory: F,
            action: FactoryAction::SetName {
                name: "redo".into(),
            },
        })
        .unwrap();
    state.undo().unwrap();
    let history = state.history_status();
    let saved = state.read_snapshot();
    let dirty = state.dirty_projects.clone();
    assert!(history.can_redo);
    let unchanged = state.replace_factory_mechanics(P, F, vec![]).unwrap();
    assert!(!unchanged.changed && unchanged.commands.is_empty());
    assert_eq!(state.history_status(), history);
    assert_eq!(state.dirty_projects, dirty);
    assert!(saved.is_current(&state));
    assert!(state.redo().unwrap().changed);
    assert_eq!(state.read_scope(P, LOCAL).unwrap().name(), "redo");

    assert!(state.apply_auto_plan(P, F, vec![]).unwrap().changed);
    assert!(state.read_scope(P, LOCAL).unwrap().strict_source());
    assert!(!state.apply_auto_plan(P, F, vec![]).unwrap().changed);
}

fn check(state: &RuntimeState, target: AnalysisScope, labels: &[Option<usize>]) {
    let rows = state.read_scope(P, target).unwrap();
    assert_eq!(rows.len(), labels.len());
    for (i, &label) in labels.iter().enumerate() {
        let id = rows.row_entity(i).unwrap();
        assert_eq!(
            state.world().get::<Caption>(id).cloned(),
            label.map(|n| Caption(n.to_string())),
            "{target:?} row {i}"
        );
        if label == Some(1) {
            assert_eq!(state.world().get::<Pin>(rows.entity()), Some(&Pin(id)));
        }
    }
}

#[test]
fn replacement_keeps_the_selected_entities_and_consumes_ties_in_row_order() {
    for target in [LOCAL, NETWORK] {
        let mut state = annotated(false);
        let pin = state.read_snapshot();
        let before = pin.scope(P, target).unwrap();
        let published = apply(&mut state, target, &[2, 3, 1]);
        assert_eq!(published.created.mechanics.len(), 1);
        let next = state.read_scope(P, target).unwrap();
        assert_eq!(next.row_entity(0), before.row_entity(1), "{target:?}");
        assert_eq!(next.row_entity(2), before.row_entity(2));
        assert!(!state.world().contains(before.row_entity(0).unwrap()));
        assert_eq!(next.row_id(1), Some(published.created.mechanics[0]));
        assert!(next.rows().all(|row| row.enabled));
        let after = [Some(1), None, Some(2)];
        check(&state, target, &after);
        assert_eq!(next.mechanic_version(M), Some(published.revision));
        state.undo().unwrap();
        check(&state, target, &[Some(0), Some(1), Some(2), Some(3)]);
        state.redo().unwrap();
        check(&state, target, &after);
        let unchanged = apply(&mut state, target, &[2, 0, 1]);
        assert!(!unchanged.changed);
        assert!(unchanged.created.mechanics.is_empty());
        check(&state, target, &after);
    }
}

#[test]
fn append_keeps_disabled_drafts_and_creates_each_missing_configuration_once() {
    for target in [LOCAL, NETWORK] {
        let mut state = annotated(true);
        let published = apply(&mut state, target, &[3, 2, 1, 3, 0]);
        assert_eq!(published.created.mechanics.len(), 1);
        check(&state, target, &[Some(0), Some(1), Some(2), Some(3), None]);
        let rows = state.read_scope(P, target).unwrap();
        assert!(!rows.row(3).enabled);
        assert!(rows.row(4).enabled);
        assert_eq!(rows.row_id(4), Some(published.created.mechanics[0]));
        assert!(!apply(&mut state, target, &[3, 4, 0]).changed);
    }
}

#[test]
fn an_exact_ordinary_plan_reactivates_in_place_even_if_requested_in_reverse() {
    let mut state = annotated(false);
    let pin = state.read_snapshot();
    let changed = apply(&mut state, LOCAL, &[3, 2, 1, 0]);
    assert!(changed.changed && changed.created.mechanics.is_empty());
    let rows = state.read_scope(P, LOCAL).unwrap();
    let before = pin.scope(P, LOCAL).unwrap();
    for i in 0..4 {
        assert_eq!(before.row_entity(i), rows.row_entity(i));
        assert!(rows.row(i).enabled);
    }
    assert!(!before.row(3).enabled);
    check(&state, LOCAL, &[Some(0), Some(1), Some(2), Some(3)]);
}

// Straight-line reference independent of buckets, generation stamps and
// ECS lookups. Label 2 is a second occurrence of physical configuration 1.
fn reference(
    target: AnalysisScope,
    preserve: bool,
    request: &[usize],
) -> Vec<(Option<usize>, usize, bool)> {
    let mut rows = vec![
        (Some(0), 0, true),
        (Some(1), 1, true),
        (Some(2), 1, true),
        (Some(3), 3, false),
    ];
    let wanted = request
        .iter()
        .map(|&i| if i == 2 { 1 } else { i })
        .collect::<Vec<_>>();
    if preserve {
        for key in wanted {
            if !rows.iter().any(|&(_, old, enabled)| enabled && old == key) {
                rows.push((None, key, true));
            }
        }
        return rows;
    }
    if target == LOCAL {
        let mut sorted = wanted.clone();
        sorted.sort_unstable();
        if sorted == [0, 1, 1, 3] {
            rows[3].2 = true;
            return rows;
        }
    }
    wanted
        .into_iter()
        .map(|key| {
            let id = rows
                .iter()
                .position(|&(_, old, enabled)| enabled && old == key)
                .map(|i| rows.remove(i).0.unwrap());
            (id, key, true)
        })
        .collect()
}

#[test]
fn writeback_matches_independent_fifo_selection_across_short_plans() {
    // All sequences of 0..4 requests, including repeated and reversed drafts.
    for preserve in [false, true] {
        let base = annotated(preserve);
        for target in [LOCAL, NETWORK] {
            for size in 0..=4 {
                for digits in 0..4usize.pow(size) {
                    let request: Vec<_> = (0..size).map(|p| digits / 4usize.pow(p) % 4).collect();
                    let mut state = base.clone();
                    let before = state.read_snapshot();
                    let old = before.scope(P, target).unwrap();
                    let expected = reference(target, preserve, &request);
                    let receipt = apply(&mut state, target, &request);
                    let rows = state.read_scope(P, target).unwrap();
                    assert_eq!(rows.len(), expected.len());
                    let mut created = receipt.created.mechanics.iter();
                    for (i, (label, key, enabled)) in expected.into_iter().enumerate() {
                        let e = rows.row_entity(i).unwrap();
                        if let Some(original) = label {
                            assert_eq!(
                                Some(e),
                                old.row_entity(original),
                                "{target:?}, {request:?}, {i}"
                            );
                        } else {
                            assert_eq!(rows.row_id(i), created.next().copied());
                            assert!(!before.world().contains(e));
                        }
                        assert_eq!(rows.row(i).enabled, enabled);
                        match target {
                            AnalysisScope::Factory(_) => assert_eq!(
                                rows.factory_entry(i).unwrap().mechanic,
                                old.factory_entry(key).unwrap().mechanic
                            ),
                            AnalysisScope::Universe(_) => assert_eq!(
                                rows.universe_entry(i).unwrap().mechanic,
                                old.universe_entry(key).unwrap().mechanic
                            ),
                        }
                    }
                    assert!(created.next().is_none());
                }
            }
        }
    }
}
