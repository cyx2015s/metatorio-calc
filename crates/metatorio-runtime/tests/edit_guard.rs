//! A guard is sampled with the displayed values, never at the end of a
//! dialog, network round trip or catalog request.
#[path = "support/edit_project.rs"]
mod edit_project;
use edit_project::P;
use metatorio_core::{BoilerMechanic, LocalActivity};
use metatorio_factorio_catalog::preset::{MechanicAction, TemperatureEdit};
use metatorio_factorio_model::{
    ExternalInput, ExternalInputId, FactoryId, FlowTarget, MechanicId, ProductionEntry, ProjectId,
    TargetExpression, TargetExpressionId, TargetId, TargetTerm, TargetTermId,
};
use metatorio_factorio_project::state::read::ReadScope;
use metatorio_factorio_project::{
    AppDocument, AppMessage, ApplicationAction, ExternalInputAction, FactoryDocument,
    HistoryAction, MechanicListAction, ProjectAction, ProjectDocument, ScopeAction, SettingAction,
    TargetAction, TargetExpressionAction, TimeScale, settings,
};
use metatorio_runtime::*;
use serde_json::json;

const FACTORY: FactoryId = FactoryId(2);
const UNIVERSE: FactoryId = FactoryId(6);

fn document() -> AppDocument {
    let boiler = LocalActivity::boiler(BoilerMechanic::default());
    let mut first = edit_project::project(
        "A",
        FactoryId(6),
        [([MechanicId(3), MechanicId(7)], boiler.clone())],
    );
    first
        .factories_mut()
        .next()
        .unwrap()
        .mechanics
        .push(ProductionEntry {
            id: MechanicId(4),
            enabled: true,
            mechanic: boiler.into(),
        });
    let empty = |id| FactoryDocument {
        id: FactoryId(id),
        ..Default::default()
    };
    first.scopes.push(empty(5));
    let second = ProjectDocument {
        scopes: vec![empty(9)],
        id: ProjectId(8),
        ..Default::default()
    };
    AppDocument::from_projects(vec![first, second])
}

fn fixture() -> Runtime {
    Runtime::from_document(document()).unwrap()
}

fn assert_rows(scope: ReadScope<'_>, saved: ReadScope<'_>) {
    assert_eq!(scope.len(), saved.len());
    for i in 0..saved.len() {
        let (a, b) = (scope.row(i), saved.row(i));
        assert_eq!((a.id, a.enabled, a.location), (b.id, b.enabled, b.location));
        assert_eq!(scope.row(i).content, saved.row(i).content);
    }
}

fn project(project: ProjectId, action: ProjectAction) -> AppMessage {
    AppMessage::Project { project, action }
}
fn defaults(project: ProjectId, action: SettingAction) -> AppMessage {
    AppMessage::Settings {
        project,
        target: None,
        action,
    }
}

fn factory(action: ScopeAction) -> AppMessage {
    AppMessage::edit(P, FACTORY, action)
}

fn enabled(id: u64, value: bool) -> AppMessage {
    AppMessage::edit(
        P,
        FACTORY,
        ScopeAction::MechanicList(MechanicListAction::SetEnabled {
            mechanic: MechanicId(id),
            enabled: value,
        }),
    )
}

fn temperature(id: u64, value: i32) -> AppMessage {
    let action = MechanicAction::SetTemperature(TemperatureEdit::Output(Some(value.into())));
    let mechanic = MechanicId(id);
    AppMessage::edit(
        P,
        if id == 7 { UNIVERSE } else { FACTORY },
        ScopeAction::Mechanic { mechanic, action },
    )
}

fn stamps(r: &Runtime) -> (u64, u64, u64) {
    // A synchronization is keyed by (project, scope), independently of
    // how the user arranges local and interplanetary factories in the tabs.
    let versions = r
        .sync_document(Some(r.state().revision()))
        .solve_generations;
    let read = |target| {
        versions
            .iter()
            .find(|&&(p, f, _)| p == P && f == target)
            .unwrap()
            .2
    };
    (read(FACTORY), read(FactoryId(5)), read(UNIVERSE))
}

fn stale(r: &mut Runtime, guard: &EditGuard, action: AppMessage) {
    let before = r.state().checkpoint();
    let version = r.input_version();
    let error = r.dispatch_checked(guard, action).unwrap_err();
    assert_eq!(error.code, "stale-edit");
    assert_eq!(r.state().checkpoint(), before);
    assert_eq!(r.input_version(), version);
}

#[test]
fn guarded_names_follow_only_the_addressed_scope_and_reject_aba() {
    for (target, peer, own) in [(FACTORY, 7, 3), (UNIVERSE, 3, 7)] {
        let mut r = fixture();
        let draft = r.edit_guard(P).unwrap();
        let rename = AppMessage::edit(
            P,
            target,
            ScopeAction::SetName {
                name: "draft".into(),
            },
        );
        r.dispatch(temperature(peer, 135)).unwrap();
        let numbers = stamps(&r);
        assert!(r.dispatch_checked(&draft, rename.clone()).unwrap().changed);
        assert_eq!(stamps(&r), numbers);
        stale(&mut r, &draft, rename.clone());
        r.undo().unwrap();
        stale(&mut r, &draft, rename.clone());
        let fresh = r.edit_guard(P).unwrap();
        r.dispatch(temperature(own, 120)).unwrap();
        stale(&mut r, &fresh, rename.clone());
        let fresh = r.edit_guard(P).unwrap();
        r.install_context(
            "A".into(),
            metatorio_data::store::PrototypeStore::load(&json!({})).unwrap(),
        )
        .unwrap();
        stale(&mut r, &fresh, rename);
    }
}

#[test]
fn independent_drafts_commit_and_aba_is_rejected_in_either_scope() {
    let mut r = fixture();
    let guard = r.edit_guard(P).unwrap();
    let wire = serde_json::to_value(&guard).unwrap();
    let guard: EditGuard = serde_json::from_value(wire).unwrap();
    r.dispatch(project(
        ProjectId(8),
        ProjectAction::SetName {
            name: "another".into(),
        },
    ))
    .unwrap();
    let initial = r.state().read_snapshot();
    for id in [3, 4, 7] {
        let action = temperature(id, 135);
        assert!(r.dispatch_checked(&guard, action.clone()).unwrap().changed);
        stale(&mut r, &guard, action);
    }
    assert_eq!(stamps(&r), (3, 0, 4));
    for _ in 0..3 {
        r.undo().unwrap();
    }
    for scope in [FACTORY, UNIVERSE] {
        assert_rows(
            r.state().read_scope(P, scope).unwrap(),
            initial.scope(P, scope).unwrap(),
        );
    }
    assert_eq!(
        r.state().read_project(ProjectId(8)).unwrap().name(),
        "another"
    );
    assert_eq!(stamps(&r), (7, 0, 5));
    for id in [3, 4, 7] {
        stale(&mut r, &guard, temperature(id, 160));
    }
    let restored = r.edit_guard(P).unwrap();
    r.redo().unwrap();
    r.undo().unwrap();
    stale(&mut r, &restored, temperature(3, 160));
    assert!(
        r.dispatch_checked(&restored, temperature(4, 160))
            .unwrap()
            .changed
    );
    assert!(r.state().history_status().workspace.redo.is_none());
}

#[test]
fn project_positions_follow_membership_and_order_but_not_unrelated_edits() {
    let mut r = fixture();
    let guard = r.edit_guard(P).unwrap();
    let reorder = |project, position| {
        AppMessage::Application(ApplicationAction::ReorderProject { project, position })
    };
    r.dispatch(project(
        ProjectId(8),
        ProjectAction::SetName {
            name: "peer".into(),
        },
    ))
    .unwrap();
    assert!(r.check_edit(&guard, &reorder(P, 1)).is_ok());
    assert!(r.dispatch(reorder(ProjectId(8), 0)).unwrap().changed);
    stale(&mut r, &guard, reorder(P, 0));
    r.undo().unwrap();
    stale(&mut r, &guard, reorder(P, 1));
    let fresh = r.edit_guard(P).unwrap();
    r.close_project(ProjectId(8)).unwrap();
    stale(&mut r, &fresh, reorder(P, 1));
}

#[test]
fn reordering_preserves_row_identity_but_removal_and_reinsertion_do_not() {
    let mut r = fixture();
    let start = r.edit_guard(P).unwrap();
    let original = r
        .state()
        .read_scope(P, FACTORY)
        .unwrap()
        .row_entity(0)
        .unwrap();
    let list = |action| AppMessage::edit(P, FACTORY, ScopeAction::MechanicList(action));
    r.dispatch(list(MechanicListAction::Reorder {
        mechanic: MechanicId(3),
        position: 1,
    }))
    .unwrap();
    let rows = r.state().read_scope(P, FACTORY).unwrap();
    assert_eq!(rows.row_id(1), Some(MechanicId(3)));
    assert_eq!(rows.row_entity(1), Some(original));
    assert_eq!(stamps(&r), (0, 0, 0));
    r.dispatch_checked(&start, temperature(3, 180)).unwrap();
    let opened = r.edit_guard(P).unwrap();
    r.dispatch(list(MechanicListAction::Remove {
        mechanic: MechanicId(3),
    }))
    .unwrap();
    assert!(!r.state().world().contains(original));
    r.undo().unwrap();
    let restored = r.state().read_scope(P, FACTORY).unwrap();
    assert_eq!(restored.row_id(1), Some(MechanicId(3)));
    assert_ne!(restored.row_entity(1), Some(original));
    stale(&mut r, &opened, enabled(3, false));
    assert!(
        r.dispatch_checked(&start, enabled(4, false))
            .unwrap()
            .changed
    );
    let opened = r.edit_guard(P).unwrap();
    r.dispatch(project(
        P,
        ProjectAction::RemoveScope {
            target: FactoryId(2),
        },
    ))
    .unwrap();
    r.undo().unwrap();
    stale(&mut r, &opened, temperature(3, 190));
    r.dispatch_checked(&start, temperature(7, 130)).unwrap();
}

#[test]
fn guard_expires_on_project_or_game_replacement_even_for_equal_bytes() {
    let mut r = fixture();
    let edit = project(
        P,
        ProjectAction::SetName {
            name: "new name".into(),
        },
    );
    let first = r.edit_guard(P).unwrap();
    stale(&mut fixture(), &first, edit.clone());
    stale(
        &mut r,
        &first,
        project(
            ProjectId(8),
            ProjectAction::SetName {
                name: "wrong".into(),
            },
        ),
    );
    stale(
        &mut r,
        &first,
        AppMessage::History {
            project: None,
            action: HistoryAction::Undo,
        },
    );
    let future = EditGuard {
        revision: 1,
        ..first.clone()
    };
    stale(&mut r, &future, edit.clone());
    let store = || metatorio_data::store::PrototypeStore::load(&json!({})).unwrap();
    r.install_context("A".into(), store()).unwrap();
    stale(&mut r, &first, edit.clone());
    let pinned = r.edit_guard(P).unwrap();
    r.install_context("B".into(), store()).unwrap();
    r.set_active_context(Some("B".into()));
    r.check_edit(&pinned, &edit).unwrap();
    let other = r.edit_guard(ProjectId(8)).unwrap();
    r.set_active_context(Some("A".into()));
    r.set_active_context(Some("B".into()));
    stale(
        &mut r,
        &other,
        defaults(
            ProjectId(8),
            SettingAction::replace::<settings::fields::AllAccessible>(true),
        ),
    );
    r.check_edit(&pinned, &edit).unwrap();
    r.install_context("A".into(), store()).unwrap();
    stale(&mut r, &pinned, edit.clone());
    let opened = r.edit_guard(P).unwrap();
    r.close_project(P).unwrap();
    stale(&mut r, &opened, edit.clone());
    r.undo().unwrap();
    stale(&mut r, &opened, edit);
    let file = serde_json::to_string(&r.document_for_save(P).unwrap()).unwrap();
    assert!(!file.contains(&pinned.session));
    assert!(!file.contains("generation"));
}

#[test]
fn numerical_generations_ignore_display_edits_and_follow_actual_changes() {
    let mut r = fixture();
    r.dispatch(project(
        P,
        ProjectAction::SetName {
            name: "title".into(),
        },
    ))
    .unwrap();
    r.dispatch(AppMessage::edit(
        P,
        FACTORY,
        ScopeAction::SetName {
            name: "factory".into(),
        },
    ))
    .unwrap();
    r.dispatch(defaults(
        P,
        SettingAction::replace::<settings::fields::TimeScale>(TimeScale::Minutes),
    ))
    .unwrap();
    r.dispatch(AppMessage::edit(
        P,
        UNIVERSE,
        ScopeAction::SetName {
            name: "other".into(),
        },
    ))
    .unwrap();
    assert_eq!(stamps(&r), (0, 0, 0));
    let guard = r.edit_guard(P).unwrap();
    r.dispatch(AppMessage::edit(
        P,
        FACTORY,
        ScopeAction::SetStrictSource { strict: true },
    ))
    .unwrap();
    assert_eq!(stamps(&r), (5, 0, 0));
    stale(&mut r, &guard, enabled(3, false));
    let updated = r.edit_guard(P).unwrap();
    r.dispatch(defaults(
        P,
        SettingAction::replace::<settings::fields::MiningProductivity>(0.1),
    ))
    .unwrap();
    assert_eq!(stamps(&r), (6, 6, 6));
    stale(&mut r, &updated, enabled(3, false));
    r.undo().unwrap();
    assert_eq!(stamps(&r), (7, 7, 7));
    stale(&mut r, &updated, temperature(7, 160));
}

#[test]
fn disconnected_drafts_cannot_authorize_edits_even_when_bytes_match_again() {
    let mut r = fixture();
    let opened = r.edit_guard(P).unwrap();
    let original = r.state().read_snapshot();
    let mut detached = original.export_document();
    detached.projects[0].name = "off protocol".into();
    let mut fork = Runtime::from_document(detached).unwrap();
    let foreign = fork.edit_guard(P).unwrap();
    assert_eq!(foreign.revision, opened.revision);
    assert_eq!(foreign.context_generation, opened.context_generation);
    assert_ne!(foreign.session, opened.session);
    stale(&mut fork, &opened, enabled(4, false));
    stale(&mut r, &foreign, enabled(4, false));

    // A document-only reader lacks a runtime session even at the same revision.
    let detached = fork.state().sync_document(None);
    assert!(detached.session.is_empty());
    let anonymous = EditGuard {
        session: detached.session,
        ..opened.clone()
    };
    stale(&mut r, &anonymous, enabled(4, false));

    // The original guard is still valid. A real edit and undo must invalidate
    // both native and GUI drafts for that row even after the bytes return.
    assert!(
        r.dispatch_checked(&opened, enabled(4, false))
            .unwrap()
            .changed
    );
    stale(&mut r, &opened, enabled(4, true));
    let native = r.edit_guard(P).unwrap();
    let reply = r.sync_document(None);
    assert_eq!(
        reply.solve_generations,
        r.sync_document(Some(reply.revision)).solve_generations
    );
    let gui = EditGuard {
        session: reply.session,
        revision: reply.revision,
        context_generation: reply
            .offline_generations
            .iter()
            .find_map(|(id, v)| (*id == P).then_some(*v))
            .unwrap(),
        project: P,
    };
    assert_eq!(gui, native);
    r.undo().unwrap();
    assert_eq!(
        r.state().read_snapshot().export_document(),
        original.export_document()
    );
    stale(&mut r, &opened, enabled(4, false));
    stale(&mut r, &native, enabled(4, false));
    stale(&mut r, &gui, enabled(4, false));
    let published = r.edit_guard(P).unwrap();
    assert!(
        r.dispatch_checked(&published, enabled(4, false))
            .unwrap()
            .changed
    );
}

#[test]
fn replacing_the_world_expires_guards_and_plans_even_at_the_same_revision() {
    let mut r = fixture();
    r.install_context(
        "A".into(),
        metatorio_data::store::PrototypeStore::load(&json!({})).unwrap(),
    )
    .unwrap();
    let old = r.edit_guard(P).unwrap();
    let ordinary = r.factory_snapshot(P, FactoryId(2)).unwrap();
    let universe = r.factory_snapshot(P, FactoryId(6)).unwrap();
    let version = r.input_version();
    r.replace_workspace(r.state().clone()).unwrap();
    let fresh = r.edit_guard(P).unwrap();
    assert_eq!(old.revision, fresh.revision);
    assert_eq!(old.context_generation, fresh.context_generation);
    assert_ne!(old.session, fresh.session);
    assert_eq!(r.sync_document(None).session, fresh.session);
    assert_ne!(r.input_version(), version);
    stale(&mut r, &old, enabled(3, false));
    assert!(!ordinary.current(&r));
    assert!(!universe.current(&r));
    assert!(
        r.dispatch_checked(&fresh, enabled(3, false))
            .unwrap()
            .changed
    );
}

#[test]
fn planning_snapshots_reject_same_scope_aba_without_blocking_other_work() {
    let mut r = fixture();
    r.install_context(
        "A".into(),
        metatorio_data::store::PrototypeStore::load(&json!({})).unwrap(),
    )
    .unwrap();
    let ordinary = r.factory_snapshot(P, FactoryId(2)).unwrap();
    let universe = r.factory_snapshot(P, FactoryId(6)).unwrap();
    let original = r.state().read_snapshot();
    let assert_restored = |r: &Runtime| {
        for scope in [FACTORY, UNIVERSE] {
            let current = r.state().read_scope(P, scope).unwrap();
            let saved = original.scope(P, scope).unwrap();
            assert_eq!(current.strict_source(), saved.strict_source());
            assert_eq!(current.strict_sink(), saved.strict_sink());
            assert_rows(current, saved);
        }
    };
    for strict in [true, false] {
        r.dispatch(AppMessage::edit(
            P,
            FACTORY,
            ScopeAction::SetStrictSource { strict },
        ))
        .unwrap();
        assert!(!ordinary.current(&r));
        assert!(universe.current(&r));
    }
    assert_restored(&r);
    let newer = r.factory_snapshot(P, FactoryId(2)).unwrap();
    for strict in [true, false] {
        r.dispatch(AppMessage::edit(
            P,
            FactoryId(6),
            ScopeAction::SetStrictSource { strict },
        ))
        .unwrap();
        assert!(!universe.current(&r));
        assert!(newer.current(&r));
    }
    assert_restored(&r);
    assert!(!ordinary.current(&r));
    assert!(r.factory_snapshot(P, FactoryId(6)).unwrap().current(&r));
}

#[test]
fn restored_planning_preferences_retire_both_plans_without_expiring_numeric_results() {
    use metatorio_factorio_project::settings::fields::PreserveExistingMechanics;
    let mut r = fixture();
    r.install_context(
        "A".into(),
        metatorio_data::store::PrototypeStore::load(&json!({})).unwrap(),
    )
    .unwrap();
    let f = r.factory_snapshot(P, FactoryId(2)).unwrap();
    let u = r.factory_snapshot(P, FactoryId(6)).unwrap();
    let original = *r
        .state()
        .read_project(P)
        .unwrap()
        .setting::<PreserveExistingMechanics>()
        .unwrap();
    for preserve in [!original, original] {
        r.dispatch(AppMessage::Settings {
            project: P,
            target: None,
            action: SettingAction::replace::<settings::fields::PreserveExistingMechanics>(preserve),
        })
        .unwrap();
        assert!(!f.current(&r));
        assert!(!u.current(&r));
        for scope in [FactoryId(2), FactoryId(6)] {
            let rows = r.state().read_scope(P, scope).unwrap();
            assert_eq!(rows.solve_version(), f.revision);
            assert_eq!(rows.planning_version(), r.state().revision());
            assert_eq!(
                *rows.setting::<PreserveExistingMechanics>().unwrap(),
                preserve
            );
        }
    }
}

#[test]
fn a_task_keeps_its_captured_catalog_and_graph_when_the_active_context_changes() {
    let mut runtime = fixture();
    for key in ["A", "B"] {
        runtime
            .install_context(
                key.to_owned(),
                metatorio_data::store::PrototypeStore::load(
                    &json!({"item":{(key): {"type":"item","name":key,"stack_size":1}}}),
                )
                .unwrap(),
            )
            .unwrap();
    }
    runtime.set_active_context(Some("A".into()));
    let following = |rt: &Runtime| rt.factory_snapshot(ProjectId(8), FactoryId(9)).unwrap();
    let first = following(&runtime);
    runtime.set_active_context(Some("B".into()));
    let second = following(&runtime);
    let pinned = runtime.factory_snapshot(P, FactoryId(2)).unwrap();
    assert_eq!(first.resolved_context_id, "A");
    assert_eq!(second.resolved_context_id, "B");
    assert_eq!(pinned.resolved_context_id, "A");
    assert_eq!(runtime.state().project_context(P).unwrap(), Some("A"));
    for task in [&pinned, &first] {
        assert!(task.store.item("A").is_some());
        assert!(task.store.item("B").is_none());
    }
    assert!(second.store.item("B").is_some());
    assert!(second.store.item("A").is_none());
}

#[path = "edit_guard/inputs.rs"]
mod inputs;

#[cfg(feature = "highs")]
#[test]
fn replanning_matches_duplicate_rows_individually_and_keeps_the_surviving_editor() {
    let mut doc = document();
    doc.projects[0].scopes[0].settings.planet = Some("nauvis".into());
    let mut r = Runtime::from_document(doc).unwrap();
    r.install_context(
        "A".into(),
        metatorio_data::store::PrototypeStore::load(&json!({"planet":{"nauvis":{}}})).unwrap(),
    )
    .unwrap();
    let old = r
        .state()
        .read_scope(P, FACTORY)
        .unwrap()
        .row(0)
        .content
        .to_activity()
        .unwrap();
    let mut plan = [old.clone(), old];
    r.factory_snapshot(P, FACTORY)
        .unwrap()
        .publish(&mut r, &plan)
        .unwrap();
    plan[0] = LocalActivity::boiler(BoilerMechanic {
        output_temperature: Some(500.into()),
        ..Default::default()
    });
    let guard = r.edit_guard(P).unwrap();
    let before = r.state().read_snapshot();
    let survivor = before.scope(P, FACTORY).unwrap().row_entity(0).unwrap();
    // Solver output carries physical sites. A matched row must keep following
    // the table's default instead of silently acquiring a fixed address.
    let plan = plan.map(|row| {
        metatorio_core::PlanColumn::placed(row, Some(metatorio_core::Location::planet("nauvis")))
    });
    let patch = r
        .factory_snapshot(P, FACTORY)
        .unwrap()
        .publish(&mut r, &plan)
        .unwrap();
    let after = r.state().read_snapshot();
    let entries = after.scope(P, FACTORY).unwrap();
    assert_eq!(entries.row_id(1), Some(MechanicId(3)));
    assert_eq!(entries.row_entity(1), Some(survivor));
    assert_eq!(entries.row(1).location, None);
    let new_id = entries.row_id(0).unwrap();
    assert_ne!(new_id, MechanicId(4));
    assert_eq!(patch.created.mechanics, [new_id]);
    r.check_edit(&guard, &temperature(3, 160)).unwrap();
    r.undo().unwrap();
    let restored = r.state().read_scope(P, FACTORY).unwrap();
    assert_rows(restored, before.scope(P, FACTORY).unwrap());
    assert_eq!(restored.row_entity(0), Some(survivor));
    r.check_edit(&guard, &temperature(3, 160)).unwrap();
    assert_eq!(
        r.check_edit(&guard, &temperature(4, 160)).unwrap_err().code,
        "stale-edit"
    );
    r.redo().unwrap();
    let redone = r.state().read_scope(P, FACTORY).unwrap();
    assert_rows(redone, entries);
    assert_eq!(redone.row_entity(1), Some(survivor));
    r.dispatch_checked(&guard, temperature(3, 160)).unwrap();
}

#[test]
fn offline_edit_versions_are_scoped_to_pins_and_follow_default_only_when_unbound() {
    let mut runtime = fixture();
    let store = || metatorio_data::store::PrototypeStore::load(&json!({})).unwrap();
    let other = ProjectId(8);
    let synchronized = |r: &Runtime| {
        let sync = r.sync_document(Some(r.state().revision()));
        let wire = serde_json::to_value(&sync).unwrap();
        let read = |p| {
            let loaded = sync.context_generations.iter().find(|(id, _)| *id == p);
            let offline = sync.offline_generations.iter().find(|(id, _)| *id == p);
            assert!(loaded.is_some() ^ offline.is_some());
            assert_eq!(loaded.map(|(_, v)| *v), r.context_generation(p));
            let guard = EditGuard {
                session: sync.session.clone(),
                project: p,
                revision: sync.revision,
                context_generation: loaded.or(offline).unwrap().1,
            };
            assert_eq!(r.edit_guard(p).unwrap(), guard);
            guard
        };
        assert_eq!(
            wire["offline_generations"].as_array().unwrap().len(),
            sync.offline_generations.len()
        );
        (read(P), read(other))
    };
    let original = synchronized(&runtime);
    runtime.install_context("B".into(), store()).unwrap();
    assert_eq!(synchronized(&runtime), original);
    runtime.set_active_context(Some("B".into()));
    let active = synchronized(&runtime);
    assert_eq!(active.0, original.0);
    assert_ne!(active.1, original.1);
    runtime.remove_context("B");
    let detached = synchronized(&runtime);
    assert_eq!(detached.0, original.0);
    assert_ne!(detached.1, original.1);
    stale(
        &mut runtime,
        &original.1,
        project(other, ProjectAction::SetName { name: "old".into() }),
    );
    runtime.install_context("A".into(), store()).unwrap();
    let loaded = synchronized(&runtime);
    assert_ne!(loaded.0, original.0);
    assert_eq!(loaded.1, detached.1);
    runtime.remove_context("A");
    let after = synchronized(&runtime);
    assert_ne!(after.0, original.0);
    assert_ne!(after.0, loaded.0);
    assert_eq!(after.1, detached.1);
    stale(&mut runtime, &original.0, enabled(3, false));
    runtime.install_context("B".into(), store()).unwrap();
    runtime.remove_context("B");
    assert_eq!(synchronized(&runtime), after);
    runtime
        .dispatch_checked(&after.0, enabled(3, false))
        .unwrap();
}

// Position belongs to the open workspace, not to either project file.
#[test]
fn moving_projects_changes_the_workspace_without_saving_an_unchanged_file() {
    let mut r = fixture();
    let before = r.state().read_snapshot();
    let dirty = r.state().dirty_projects();
    let guard = r.edit_guard(P).unwrap();
    let action = AppMessage::Application(ApplicationAction::ReorderProject {
        project: P,
        position: 1,
    });
    for (op, order) in [
        (action.clone(), [ProjectId(8), P]),
        (
            AppMessage::History {
                project: None,
                action: HistoryAction::Undo,
            },
            [P, ProjectId(8)],
        ),
        (
            AppMessage::History {
                project: None,
                action: HistoryAction::Redo,
            },
            [ProjectId(8), P],
        ),
    ] {
        let receipt = r.dispatch(op).unwrap();
        assert!(
            receipt.changed && receipt.commands.is_empty(),
            "{:?}",
            receipt.commands
        );
        assert_eq!(r.state().dirty_projects(), dirty);
        assert_eq!(
            r.state().project_rows().map(|p| p.id()).collect::<Vec<_>>(),
            order
        );
        for id in order {
            assert_eq!(
                before.export_project(id).unwrap(),
                r.state().export_project(id).unwrap()
            );
        }
        assert!(r.check_edit(&guard, &action).is_err());
    }
}
