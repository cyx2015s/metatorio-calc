//! An empty cleanup is an observation, not a new transaction. Rates, row
//! identity and order have identical semantics in ordinary and located lists.
use crate::{analysis::AnalysisScope, *};
use metatorio_core::{LocalActivity, LocatedMechanic, Location, OrbitalCargoMechanic};
use std::collections::HashMap;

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
            mechanic: LocalActivity::recipe(Default::default()),
        });
        universe.mechanics.push(UniverseMechanicEntry {
            id,
            enabled: true,
            mechanic: LocatedMechanic::Cargo(OrbitalCargoMechanic {
                platform: metatorio_core::Location::space(),
                transport: metatorio_core::Transport::OrbitalDrop,
                location: Location::planet("nauvis"),
                item: "sample".into(),
            }),
        });
    }
    RuntimeState::new(AppDocument {
        projects: vec![ProjectDocument {
            scopes: vec![factory.into(), universe.into()],
            id: P,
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
    s.apply_cleanup_retaining(P, scope, action, &rates, &[], None)
        .unwrap()
}

fn unchanged(s: &mut RuntimeState, scope: AnalysisScope, action: CleanupAction, rates: [f64; 3]) {
    let before = s.read_snapshot();
    let first = before.scope(P, scope).unwrap().row_entity(0).unwrap();
    let enabled = before.world().get::<state::Enabled>(first).unwrap();
    let status = s.history_status();
    let dirty = s.session.dirty_projects.clone();
    let revision = s.session.revision;
    let outcome = run(s, scope, action, rates);
    assert!(!outcome.changed, "{scope:?} {action:?}");
    assert!(outcome.commands.is_empty());
    assert_eq!(s.session.dirty_projects, dirty);
    assert_eq!(s.session.revision, revision);
    assert_eq!(s.history_status(), status);
    assert!(before.is_current(s));
    assert!(std::ptr::eq(
        enabled,
        s.world().get::<state::Enabled>(first).unwrap()
    ));
    assert_eq!(
        before.export_document(),
        s.read_snapshot().export_document()
    );
}

#[test]
fn a_clean_document_and_a_pending_redo_survive_repeated_cleanup() {
    for scope in [AnalysisScope::Factory(F), AnalysisScope::Universe(U)] {
        let mut s = state();
        for action in [
            CleanupAction::RemoveUnused,
            CleanupAction::SortBySolutionRate,
        ] {
            unchanged(&mut s, scope, action, [2., 2., 1e-12]);
        }
        assert!(s.history_status().workspace.undo.is_none());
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
            s.read_scope(P, AnalysisScope::Factory(F)).unwrap().len(),
            if matches!(scope, AnalysisScope::Factory(_)) {
                2
            } else {
                3
            }
        );
        assert_eq!(
            s.read_scope(P, AnalysisScope::Universe(U)).unwrap().len(),
            if matches!(scope, AnalysisScope::Universe(_)) {
                2
            } else {
                3
            }
        );
        unchanged(&mut s, scope, CleanupAction::RemoveUnused, [2., 0., 1e-12]);
        let after = s.read_snapshot();
        s.undo().unwrap();
        assert!(s.history_status().workspace.redo.is_some());
        unchanged(
            &mut s,
            scope,
            CleanupAction::SortBySolutionRate,
            [2., 2., 1e-12],
        );
        assert!(s.redo().unwrap().changed);
        assert_eq!(s.read_snapshot().export_document(), after.export_document());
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
        let ids: Vec<_> = s
            .read_scope(P, scope)
            .unwrap()
            .rows()
            .map(|r| r.id.0)
            .collect();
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

/// Keep the exact 1e-12 and missing-rate case below the solver tolerance
/// boundary. An LP backend is allowed to round much smaller values to zero.
#[test]
fn universe_cleanup_is_one_undoable_commit_and_keeps_tiny_support() {
    let mechanic = LocatedMechanic::Local(metatorio_core::LocalLocatedMechanic {
        location: Location::planet("nauvis"),
        mechanic: LocalActivity::recipe(metatorio_core::RecipeMechanic {
            recipe: "smelt".into(),
            machine: "assembler".into(),
            ..Default::default()
        }),
    });
    let mut offline = RuntimeState::new(AppDocument {
        projects: vec![ProjectDocument {
            scopes: vec![
                UniverseDocument {
                    id: U,
                    mechanics: [20, 21]
                        .into_iter()
                        .map(|id| UniverseMechanicEntry {
                            id: MechanicId(id),
                            enabled: true,
                            mechanic: mechanic.clone(),
                        })
                        .collect(),
                    ..Default::default()
                }
                .into(),
            ],
            id: P,
            ..Default::default()
        }],
        ..Default::default()
    })
    .unwrap();
    let before = offline.read_snapshot();
    let revision = offline.session.revision;
    let scope = AnalysisScope::Universe(U);
    let used = HashMap::from([(MechanicId(20), 1e-12)]);
    offline
        .apply_cleanup_retaining(P, scope, CleanupAction::RemoveUnused, &used, &[], None)
        .unwrap();
    assert_eq!(offline.session.revision, revision + 1);
    let rows = offline.read_scope(P, scope).unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows.row_id(0), Some(MechanicId(20)));
    offline
        .dispatch(AppMessage::History {
            project: None,
            action: HistoryAction::Undo,
        })
        .unwrap();
    assert_eq!(
        offline.read_snapshot().export_document(),
        before.export_document()
    );
}
