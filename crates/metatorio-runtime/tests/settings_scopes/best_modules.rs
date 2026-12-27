//! Simulate the gap between a host's lock sections without sleeps.
use super::*;

fn best(target: Option<Scope>) -> AppMessage {
    let action = ProjectAction::Planning(PlanningAction::UseBestModules {
        quality: "rare".into(),
    });
    match target {
        Some(scope) => edit(scope, action),
        None => project(action),
    }
}

fn task(r: &Runtime, target: Option<Scope>) -> solve::BestModulesTask {
    r.best_modules_task(&best(target)).unwrap().unwrap()
}

fn reject(r: &mut Runtime, prepared: solve::PreparedBestModules) {
    let before = r.state().clone();
    assert_eq!(prepared.publish(r).unwrap_err().code, "stale-edit");
    assert_eq!(*r.state(), before);
}

#[test]
fn async_selection_matches_the_synchronous_transaction_across_sibling_edits() {
    for target in [None, Some(A), Some(U)] {
        let mut r = setup();
        let accessible = ProjectAction::SetAllAccessible { enabled: true };
        r.dispatch(match target {
            None => project(accessible),
            Some(scope) => edit(scope, accessible),
        })
        .unwrap();
        let notification = best(target);
        let work = task(&r, target);
        r.dispatch(AppMessage::Factory {
            project: P,
            factory: FactoryId(3),
            action: FactoryAction::SetName {
                name: "sibling".into(),
            },
        })
        .unwrap();
        let prepared = work.resolve().unwrap();
        let original = r.state().read_snapshot();
        let applied = prepared.publish(&mut r).unwrap();
        let edited = r.state().read_snapshot();
        assert!(applied.changed);
        assert_eq!(
            r.settings_snapshot(P, target)
                .unwrap()
                .selected
                .planning
                .enumerate_modules,
            [IdWithQuality::new("boost", "rare")],
        );
        assert_eq!(
            effective(&r, B)
                .selected
                .planning
                .enumerate_modules
                .is_empty(),
            target.is_some()
        );
        let unchanged = task(&r, target).resolve().unwrap().publish(&mut r).unwrap();
        assert!(!unchanged.changed);
        assert_eq!(r.state().revision, applied.revision);
        r.dispatch(AppMessage::History(HistoryAction::Undo))
            .unwrap();
        assert_eq!(
            r.state().read_snapshot().export_document(),
            original.export_document()
        );
        let sync = r.dispatch(notification).unwrap();
        assert_eq!(
            r.state().read_snapshot().export_document(),
            edited.export_document()
        );
        assert_eq!(sync.commands, applied.commands);
        assert_eq!(sync.history.focus, applied.history.focus);
        assert_eq!(sync.history.undo_label, applied.history.undo_label);
    }
}

#[test]
fn rejects_accessibility_and_destination_aba_including_equal_ownership_changes() {
    for target in [None, Some(A), Some(U)] {
        let mut r = setup();
        let work = task(&r, target);
        r.dispatch(project(ProjectAction::SetAllAccessible { enabled: true }))
            .unwrap();
        r.dispatch(AppMessage::History(HistoryAction::Undo))
            .unwrap();
        reject(&mut r, work.resolve().unwrap());

        let prepared = task(&r, target).resolve().unwrap();
        if let Some(scope) = target {
            let fields = [fields::EnumerateModules::KEY];
            r.dispatch(localize(scope, &fields)).unwrap();
            r.dispatch(inherit(scope, &fields)).unwrap();
        } else {
            let add = PlanningAction::AddEnumeratedModule {
                module: IdWithQuality::from("boost"),
            };
            r.dispatch(project(ProjectAction::Planning(add))).unwrap();
            r.dispatch(AppMessage::History(HistoryAction::Undo))
                .unwrap();
        }
        reject(&mut r, prepared);
    }
}

#[test]
fn masked_defaults_do_not_invalidate_the_scoped_selection() {
    for scope in [A, U] {
        let mut r = setup();
        r.dispatch(edit(
            scope,
            ProjectAction::SetAllAccessible { enabled: true },
        ))
        .unwrap();
        let work = task(&r, Some(scope));
        r.dispatch(project(ProjectAction::SetAllAccessible { enabled: true }))
            .unwrap();
        let result = work.resolve().unwrap().publish(&mut r).unwrap();
        assert!(result.changed);
        assert_eq!(
            effective(&r, scope).selected.planning.enumerate_modules,
            [IdWithQuality::new("boost", "rare")]
        );
    }
}

#[test]
fn rejects_replaced_world_and_catalog_and_rebinding_to_the_same_game() {
    for target in [None, Some(A), Some(U)] {
        let mut r = setup();
        let work = task(&r, target);
        r.replace_workspace(r.state().clone()).unwrap();
        reject(&mut r, work.resolve().unwrap());

        let work = task(&r, target);
        r.set_active_context(Some("game".into()));
        r.install_context("game".into(), PrototypeStore::load(&json!({})).unwrap());
        reject(&mut r, work.resolve().unwrap());

        // Same installation and same generation, different binding.
        let generation = r.context_generation(P);
        let work = task(&r, target);
        r.dispatch(project(ProjectAction::SetContext { context: None }))
            .unwrap();
        assert_eq!(r.context_generation(P), generation);
        reject(&mut r, work.resolve().unwrap());
    }
}
