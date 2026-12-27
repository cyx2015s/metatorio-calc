//! An empty cleanup is an observation, not a new transaction. Rates, row
//! identity and order have identical semantics in ordinary and located lists.
use metatorio_core::{LocatedMechanic, Location, Mechanic, OrbitalCargoMechanic};
use metatorio_runtime::{analysis::AnalysisScope, *};
use std::{collections::HashMap, sync::Arc};

const P: ProjectId = ProjectId(1);
const F: FactoryId = FactoryId(2);
const U: UniverseId = UniverseId(3);

fn state() -> RuntimeState {
    let mut factory = FactoryDocument {
        id: F,
        ..Default::default()
    };
    let mut universe = UniverseDocument {
        id: U,
        ..Default::default()
    };
    // Reuse the same three row IDs in the two distinct scope namespaces.
    // Neither sparse component order nor ID sorting is the displayed order.
    for id in [8, 4, 7].map(MechanicId) {
        factory.mechanics.push(MechanicEntry {
            id,
            enabled: true,
            mechanic: Mechanic::Recipe(Default::default()),
        });
        universe.mechanics.push(UniverseMechanicEntry {
            id,
            enabled: true,
            mechanic: LocatedMechanic::OrbitalDrop(OrbitalCargoMechanic {
                location: Location::planet("nauvis"),
                item: "sample".into(),
            }),
        });
    }
    RuntimeState::new(AppDocument {
        projects: vec![ProjectDocument {
            id: P,
            factories: vec![factory],
            universes: vec![universe],
            ..Default::default()
        }],
        ..Default::default()
    })
    .unwrap()
}

fn run(
    s: &mut RuntimeState,
    scope: AnalysisScope,
    action: CleanupAction,
    rates: [f64; 3],
) -> DispatchResult {
    let rates: HashMap<_, _> = [8, 4, 7].map(MechanicId).into_iter().zip(rates).collect();
    match scope {
        AnalysisScope::Factory(f) => s.apply_cleanup(P, f, action, &rates),
        AnalysisScope::Universe(u) => s.apply_universe_cleanup(P, u, action, &rates),
    }
    .unwrap()
}

fn unchanged(s: &mut RuntimeState, scope: AnalysisScope, action: CleanupAction, rates: [f64; 3]) {
    let before = s.document_snapshot();
    let status = s.history_status();
    let dirty = s.dirty_projects.clone();
    let revision = s.revision;
    let outcome = run(s, scope, action, rates);
    assert!(!outcome.changed, "{scope:?} {action:?}");
    assert!(outcome.commands.is_empty());
    assert_eq!(s.dirty_projects, dirty);
    assert_eq!(s.revision, revision);
    assert_eq!(s.history_status(), status);
    assert!(Arc::ptr_eq(&before, &s.document_snapshot()));
}

#[test]
fn a_clean_document_and_a_pending_redo_survive_repeated_cleanup() {
    for scope in [AnalysisScope::Factory(F), AnalysisScope::Universe(U)] {
        let mut s = state();
        for action in [
            CleanupAction::RemoveUnused,
            CleanupAction::RemoveUnsolvable,
            CleanupAction::SortBySolutionRate,
        ] {
            unchanged(&mut s, scope, action, [2., 2., 1e-12]);
        }
        assert!(!s.history_status().can_undo);
        let owner = s.scope_entity(P, scope).unwrap();
        let child = s.child_entity(owner, MechanicId(7)).unwrap();
        let first = run(&mut s, scope, CleanupAction::RemoveUnused, [2., 0., 1e-12]);
        assert!(first.changed);
        assert!(first.commands.contains(&RuntimeCommand::Persist {
            project: P,
            path: None
        }));
        assert!(s.child_entity(owner, MechanicId(4)).is_none());
        assert_eq!(s.child_entity(owner, MechanicId(7)), Some(child));
        assert_eq!(
            s.factory(P, F).unwrap().mechanics.len(),
            if matches!(scope, AnalysisScope::Factory(_)) {
                2
            } else {
                3
            }
        );
        assert_eq!(
            s.universe(P, U).unwrap().mechanics.len(),
            if matches!(scope, AnalysisScope::Universe(_)) {
                2
            } else {
                3
            }
        );
        unchanged(&mut s, scope, CleanupAction::RemoveUnused, [2., 0., 1e-12]);
        let after = s.document_snapshot();
        s.undo().unwrap();
        assert!(s.history_status().can_redo);
        unchanged(
            &mut s,
            scope,
            CleanupAction::SortBySolutionRate,
            [2., 2., 1e-12],
        );
        assert!(s.redo().unwrap().changed);
        assert_eq!(s.document(), after.as_ref());
    }
}

#[test]
fn order_is_scoped_stable_and_checked_against_the_published_rows() {
    for scope in [AnalysisScope::Factory(F), AnalysisScope::Universe(U)] {
        let mut s = state();
        let owner = s.scope_entity(P, scope).unwrap();
        let child = s.child_entity(owner, MechanicId(7)).unwrap();
        let rates = [0., 0., 1.];
        assert!(run(&mut s, scope, CleanupAction::SortBySolutionRate, rates).changed);
        let ids: Vec<_> = match scope {
            AnalysisScope::Factory(f) => s
                .factory(P, f)
                .unwrap()
                .mechanics
                .iter()
                .map(|r| r.id.0)
                .collect(),
            AnalysisScope::Universe(u) => s
                .universe(P, u)
                .unwrap()
                .mechanics
                .iter()
                .map(|r| r.id.0)
                .collect(),
        };
        assert_eq!(ids, [7, 8, 4]);
        assert_eq!(s.child_entity(owner, MechanicId(7)), Some(child));
        unchanged(&mut s, scope, CleanupAction::SortBySolutionRate, rates);
        s.undo().unwrap();
        unchanged(
            &mut s,
            scope,
            CleanupAction::SortBySolutionRate,
            [1., 1., 0.],
        );
        assert!(s.redo().unwrap().changed);
        unchanged(&mut s, scope, CleanupAction::SortBySolutionRate, rates);
    }
}
