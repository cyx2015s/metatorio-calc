//! Interactions across the document and session boundary. Slot edits use the
//! same guards that a real client holds while a worker has a frozen factory.
use metatorio_core::Location;
use metatorio_data::store::PrototypeStore;
use metatorio_factorio_catalog::preset::{MechanicAction, TemperatureEdit};
use metatorio_factorio_model::{FactoryId, MechanicId, ProjectId};
use metatorio_factorio_project::{
    AppDocument, AppMessage, MechanicListAction, ProjectAction, ScopeAction, SettingAction,
    settings::fields::PreserveExistingMechanics,
};
use metatorio_runtime::{EditGuard, Runtime};
use serde_json::json;

const P: ProjectId = ProjectId(1);
const F: FactoryId = FactoryId(2);
const OTHER: FactoryId = FactoryId(6);

fn session() -> Runtime {
    let a = json!({"id":3,"enabled":true,"mechanic":{"activity":{"type":"boiler"}}});
    let b = json!({"id":4,"enabled":true,"mechanic":{"location":Location::space(),"activity":{"type":"boiler"}}});
    Runtime::from_document(AppDocument::from_projects(serde_json::from_value(json!([
        {"id":P,"context_id":"A","scopes":[{"id":F,"mechanics":[a,b],
              "targets":[{"id":10,"flow":{"flow":"Heat"}},{"id":11,"flow":{"flow":"Electricity"}}],
              "external_inputs":[{"id":10,"flow":{"flow":"Heat"},"penalty":1}],
              "target_expressions":[{"id":10,"terms":[{"id":10,"flow":{"flow":"Heat"}}]}]
            }, {"id":OTHER,"mechanics":[a]}]},
        {"id":8,"scopes":[{"id":9}]}
    ])).unwrap())).unwrap()
}
fn store() -> PrototypeStore {
    PrototypeStore::load(&json!({})).unwrap()
}
fn edit(scope: FactoryId, id: u64, value: i32) -> AppMessage {
    AppMessage::edit(
        P,
        scope,
        ScopeAction::Mechanic {
            mechanic: MechanicId(id),
            action: MechanicAction::SetTemperature(TemperatureEdit::Output(Some(value.into()))),
        },
    )
}
fn reject(r: &mut Runtime, guard: &EditGuard, message: AppMessage) {
    let original = r.state().read_snapshot();
    let error = r.dispatch_checked(guard, message).unwrap_err();
    assert_eq!(error.code, "stale-edit");
    assert!(original.is_current(r.state()));
}

#[test]
fn parallel_edits_follow_their_rows_through_moves_and_history() {
    let mut r = session();
    let sent = json!(r.edit_guard(P).unwrap());
    let guard = serde_json::from_value(sent).unwrap();
    let entity = |r: &Runtime, index| {
        r.state()
            .read_scope(P, F)
            .unwrap()
            .row_entity(index)
            .unwrap()
    };
    let original = entity(&r, 0);
    let list = |action| AppMessage::edit(P, F, ScopeAction::MechanicList(action));
    r.dispatch(list(MechanicListAction::Reorder {
        mechanic: MechanicId(3),
        position: 1,
    }))
    .unwrap();
    assert_eq!(original, entity(&r, 1));
    let before = r.state().read_snapshot();
    r.dispatch_checked(&guard, edit(F, 3, 180)).unwrap();
    reject(&mut r, &guard, edit(F, 3, 190));
    r.undo().unwrap();
    assert_eq!(
        r.state().read_scope(P, F).unwrap().row(1).content,
        before.scope(P, F).unwrap().row(1).content
    );
    reject(&mut r, &guard, edit(F, 3, 190));
    r.dispatch_checked(&guard, edit(F, 4, 130)).unwrap();
    let opened = r.edit_guard(P).unwrap();
    r.dispatch(list(MechanicListAction::Remove {
        mechanic: MechanicId(3),
    }))
    .unwrap();
    assert!(!r.state().world().contains(original));
    r.undo().unwrap();
    assert_ne!(original, entity(&r, 1));
    reject(&mut r, &opened, edit(F, 3, 190));
    r.dispatch_checked(&guard, edit(OTHER, 3, 110)).unwrap();
}

#[test]
fn pinned_and_default_catalogs_invalidate_only_their_own_drafts() {
    let mut r = session();
    r.install_context("A".into(), store()).unwrap();
    r.install_context("B".into(), store()).unwrap();
    r.set_active_context(Some("B".into()));
    let floating = ProjectId(8);
    let rename = |project| AppMessage::Project {
        project,
        action: ProjectAction::SetName { name: "new".into() },
    };
    let pinned = r.edit_guard(P).unwrap();
    let follows = r.edit_guard(floating).unwrap();
    r.set_active_context(Some("A".into()));
    r.set_active_context(Some("B".into()));
    reject(&mut r, &follows, rename(floating));
    r.check_edit(&pinned, &rename(P)).unwrap();
    r.install_context("A".into(), store()).unwrap();
    reject(&mut r, &pinned, rename(P));
    let open = r.edit_guard(P).unwrap();
    r.close_project(P).unwrap();
    r.undo().unwrap();
    reject(&mut r, &open, rename(P));
}

#[test]
fn a_background_save_and_a_late_plan_cannot_follow_a_session_replacement() {
    let mut r = session();
    r.install_context("A".into(), store()).unwrap();
    let view = r.state().read_snapshot();
    let saved = r.document_for_save(P).unwrap();
    let old = r.edit_guard(P).unwrap();
    let plan = r.factory_snapshot(P, F).unwrap();
    let full = r.sync_task(None);
    let before = json!(r.sync_document(None));
    let row = ScopeAction::MechanicList(MechanicListAction::SetEnabled {
        mechanic: MechanicId(3),
        enabled: false,
    });
    let toggle = AppMessage::edit(P, F, row);
    r.dispatch(toggle.clone()).unwrap();
    let patch = r.sync_task(Some(view.revision()));
    let changed = json!(r.sync_document(Some(view.revision())));
    r.undo().unwrap();
    let other = r.edit_guard(P).unwrap();
    let other_plan = r.factory_snapshot(P, OTHER).unwrap();
    assert!(other_plan.current(&r));
    r.replace_workspace(r.state().clone()).unwrap();
    assert!(!other_plan.current(&r));
    assert!(!plan.current(&r));
    reject(&mut r, &old, toggle.clone());
    reject(&mut r, &other, toggle);
    drop(r);
    std::thread::spawn(move || {
        assert_eq!(json!(full()), before);
        assert_eq!(json!(patch()), changed);
        assert_eq!(view.document_for_save(P).unwrap(), saved);
    })
    .join()
    .unwrap();
}

#[test]
fn undoing_a_planning_preference_cannot_publish_an_old_plan_or_invalidate_a_solve() {
    let mut r = session();
    r.install_context("A".into(), store()).unwrap();
    let task = r.factory_snapshot(P, F).unwrap();
    let other = r.factory_snapshot(P, OTHER).unwrap();
    let scope = r.state().read_scope(P, F).unwrap();
    let solve = scope.solve_version();
    let selected = *scope.setting::<PreserveExistingMechanics>().unwrap();
    r.dispatch(AppMessage::Settings {
        project: P,
        target: Some(F),
        action: SettingAction::replace::<PreserveExistingMechanics>(!selected),
    })
    .unwrap();
    r.undo().unwrap();
    assert_eq!(r.state().read_scope(P, F).unwrap().solve_version(), solve);
    assert!(other.current(&r));
    let before = r.state().read_snapshot();
    assert!(
        task.publish(&mut r, &[] as &[metatorio_core::PlanColumn])
            .is_err()
    );
    assert!(before.is_current(r.state()));
}

#[test]
fn a_scalar_draft_follows_a_move_but_not_a_unit_change_or_reuse_of_an_id() {
    use metatorio_factorio_model::{ExternalInputId, TargetExpressionId, TargetId, TargetTermId};
    use metatorio_factorio_project::{
        ExternalInputAction, TargetAction, TargetExpressionAction, TimeScale, settings,
    };
    let mut r = session();
    let at = |action| AppMessage::edit(P, F, action);
    let target = TargetId(10);
    let changes = [
        at(ScopeAction::Target(TargetAction::SetAmount {
            target,
            amount: 2.,
        })),
        at(ScopeAction::ExternalInput(
            ExternalInputAction::SetPenalty {
                input: ExternalInputId(10),
                penalty: 2.,
            },
        )),
        at(ScopeAction::TargetExpression(
            TargetExpressionAction::SetTermCoefficient {
                expression: TargetExpressionId(10),
                term: TargetTermId(10),
                coefficient: 2.,
            },
        )),
    ];
    let guard = r.edit_guard(P).unwrap();
    r.dispatch(at(ScopeAction::Target(TargetAction::Reorder {
        target,
        position: 1,
    })))
    .unwrap();
    for action in &changes {
        assert!(r.dispatch_checked(&guard, action.clone()).unwrap().changed);
        reject(&mut r, &guard, action.clone());
    }
    let guard = r.edit_guard(P).unwrap();
    r.dispatch(AppMessage::Settings {
        project: P,
        target: None,
        action: SettingAction::replace::<settings::fields::TimeScale>(TimeScale::Minutes),
    })
    .unwrap();
    r.undo().unwrap();
    for action in changes {
        reject(&mut r, &guard, action);
    }
}

#[test]
fn partial_repeated_and_foreign_row_orders_do_not_commit() {
    let mut r = session();
    let guard = r.edit_guard(P).unwrap();
    let order = |ids: &[u64]| {
        AppMessage::edit(
            P,
            F,
            ScopeAction::MechanicList(MechanicListAction::SetOrder {
                mechanics: ids.iter().copied().map(MechanicId).collect(),
            }),
        )
    };
    let before = r.state().read_snapshot();
    for ids in [&[3][..], &[4, 4], &[3, 5], &[4, 3, 5]] {
        assert!(r.dispatch_checked(&guard, order(ids)).is_err());
        assert!(before.is_current(r.state()));
    }
    r.dispatch_checked(&guard, order(&[4, 3])).unwrap();
    assert_eq!(
        r.state().read_scope(P, F).unwrap().row_id(0),
        Some(MechanicId(4))
    );
    r.undo().unwrap();
    assert_eq!(
        r.state().read_scope(P, F).unwrap().row_id(0),
        Some(MechanicId(3))
    );
}
mod ceiling;
mod components;
mod files;
mod flows;
mod inspection;
mod inspectors;
mod precision;
mod settings;
