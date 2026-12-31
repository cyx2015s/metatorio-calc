//! Whole-list commands are one order edit, including rows that don't participate in a solve.
use metatorio_runtime::{analysis::AnalysisScope, *};
use serde_json::json;

const P: ProjectId = ProjectId(1);
const F: AnalysisScope = AnalysisScope::Factory(FactoryId(2));
const U: AnalysisScope = AnalysisScope::Universe(UniverseId(3));
const ORIGINAL: [u64; 4] = [10, 20, 30, 40];
const MOVED: [u64; 4] = [30, 40, 10, 20];

fn fixture(first: u64) -> Runtime {
    // Two scopes may reuse stable IDs. Row 70 is owned only by a third scope.
    let generator = json!({"type":"generator","temperature":165});
    let planet = json!({"kind":"planet","name":"nauvis"});
    let doc = json!({"projects":[{"id":1,
        "factories":[{"id":2,"mechanics":[
            {"id":first,"mechanic":generator},
            {"id":20,"enabled":false,"mechanic":{"type":"solar"}},
            {"id":30,"mechanic":{"type":"boiler"}},
            {"id":40,"mechanic":{"type":"reactor"}}
        ]},{"id":4,"mechanics":[{"id":70,"mechanic":generator}]}],
        "universes":[{"id":3,"mechanics":[
            {"id":first,"mechanic":{"type":"local","location":{"kind":"space"},"mechanic":generator}},
            {"id":20,"enabled":false,"mechanic":{"type":"orbital-drop","location":planet}},
            {"id":30,"mechanic":{"type":"local","location":planet,"mechanic":{"type":"solar"}}},
            {"id":40,"mechanic":{"type":"rocket-export","location":planet}}
        ]}]
    }]});
    Runtime::from_document(serde_json::from_value(doc).unwrap()).unwrap()
}

fn order(scope: AnalysisScope, ids: &[u64]) -> AppMessage {
    let action = json!({"mechanic-list":{"set-order":{"mechanics":ids}}});
    serde_json::from_value(
        json!({"scope":"edit","action":{"project":P,"target":scope,"action":action}}),
    )
    .unwrap()
}

fn assert_order(rt: &Runtime, original: &ProjectDocument, moved: Option<AnalysisScope>) {
    let frame = rt.state().read_snapshot();
    let saved = frame.export_project(P).unwrap();
    for target in [F, U] {
        let rows = frame.scope(P, target).unwrap();
        let ids = if Some(target) == moved {
            MOVED
        } else {
            ORIGINAL
        };
        assert_eq!(rows.len(), ids.len());
        assert_eq!((rows.solve_version(), rows.planning_version()), (0, 0));
        for (i, id) in ids.into_iter().enumerate() {
            let j = ORIGINAL.iter().position(|&x| x == id).unwrap();
            assert_eq!(rows.row(i).id, MechanicId(id));
            assert_eq!(rows.index(MechanicId(id)), Some(i));
            assert_eq!(rows.mechanic_version(MechanicId(id)), Some(0));
            match target {
                AnalysisScope::Factory(_) => assert_eq!(
                    saved.factories().next().unwrap().mechanics[i],
                    original.factories().next().unwrap().mechanics[j]
                ),
                AnalysisScope::Universe(_) => assert_eq!(
                    saved.universes().next().unwrap().mechanics[i],
                    original.universes().next().unwrap().mechanics[j]
                ),
            }
        }
    }
}

fn assert_persist_only(result: &DispatchResult) {
    assert!(result.changed);
    assert_eq!(
        result.commands,
        [RuntimeCommand::Persist {
            project: P,
            path: None
        }]
    );
}

#[test]
fn whole_order_is_one_guarded_edit_without_solve_or_row_changes() {
    for (target, sibling) in [(F, U), (U, F)] {
        let mut rt = fixture(10);
        let guard = rt.edit_guard(P).unwrap();
        // Prime the frozen export so failure to invalidate it is observable.
        let original = rt.state().export_project(P).unwrap();
        let before = rt.state().checkpoint();
        let noop = rt
            .dispatch_checked(&guard, order(target, &ORIGINAL))
            .unwrap();
        assert!(!noop.changed && noop.commands.is_empty());
        assert_eq!(rt.state().checkpoint(), before);

        let edit = rt.dispatch_checked(&guard, order(target, &MOVED)).unwrap();
        assert_persist_only(&edit);
        assert_eq!(edit.revision, noop.revision + 1);
        assert!(edit.history.workspace.undo.is_some() && edit.history.workspace.redo.is_none());
        assert!(rt.state().dirty_projects().contains(&P));
        assert_order(&rt, &original, Some(target));
        rt.check_edit(&guard, &order(sibling, &MOVED)).unwrap();

        let undo = rt.undo().unwrap();
        assert_persist_only(&undo);
        assert!(undo.history.workspace.undo.is_none() && undo.history.workspace.redo.is_some());
        assert_order(&rt, &original, None);

        // The visible permutation is back to the guard's original value (ABA).
        let restored = rt.state().checkpoint();
        let error = rt
            .dispatch_checked(&guard, order(target, &MOVED))
            .unwrap_err();
        assert_eq!(error.code, "stale-edit");
        assert_eq!(rt.state().checkpoint(), restored);
        let redo = rt.redo().unwrap();
        assert_persist_only(&redo);
        assert!(redo.history.workspace.undo.is_some() && redo.history.workspace.redo.is_none());
        assert_order(&rt, &original, Some(target));
    }
}

#[test]
fn partial_repeated_foreign_and_unrepaired_ids_are_atomic_errors() {
    for target in [F, U] {
        for (first, ids) in [
            (10, &[][..]),
            (10, &[40, 30, 10]),
            (10, &[40, 30, 10, 20, 70]),
            (10, &[40, 30, 10, 10]),
            (10, &[40, 30, 10, 70]),
            // The old, ambiguous order must not be accepted even as a no-op.
            (20, &[20, 20, 30, 40]),
            (20, &[40, 30, 20, 10]),
        ] {
            let mut rt = fixture(first);
            if first == 20 {
                let rows = rt.state().read_scope(P, target).unwrap();
                assert_eq!(rows.row_id(0), Some(MechanicId(20)));
                assert_ne!(rows.row_id(1).unwrap(), MechanicId(20));
            }
            let guard = rt.edit_guard(P).unwrap();
            let before = rt.state().checkpoint();
            let version = rt.input_version();
            let error = rt.dispatch_checked(&guard, order(target, ids)).unwrap_err();
            assert_ne!(error.code, "stale-edit");
            assert_eq!(rt.state().checkpoint(), before);
            assert_eq!(rt.input_version(), version);
        }
    }
}
