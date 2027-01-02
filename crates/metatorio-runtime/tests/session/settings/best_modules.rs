//! Simulate the gap between a host's lock sections without sleeps.
use super::*;

fn best(target: Option<FactoryId>) -> AppMessage {
    let action = SettingAction::Planning(PlanningAction::UseBestModules {
        quality: "rare".into(),
    });
    message(target, action)
}

fn task(r: &Runtime, target: Option<FactoryId>) -> solve::BestModulesTask {
    r.best_modules_task(&best(target)).unwrap().unwrap()
}

fn reject(r: &mut Runtime, prepared: solve::PreparedBestModules) {
    let before = r.state().checkpoint();
    assert_eq!(prepared.publish(r).unwrap_err().code, "stale-edit");
    assert_eq!(r.state().checkpoint(), before);
}

#[test]
fn async_selection_matches_the_synchronous_transaction_across_sibling_edits() {
    for target in [None, Some(A), Some(U)] {
        let mut r = setup();
        r.dispatch(message(
            target,
            SettingAction::replace::<fields::AllAccessible>(true),
        ))
        .unwrap();
        let notification = best(target);
        let work = task(&r, target);
        r.dispatch(AppMessage::edit(
            P,
            FactoryId(3),
            ScopeAction::SetName {
                name: "sibling".into(),
            },
        ))
        .unwrap();
        let prepared = work.resolve().unwrap();
        let original = r.state().read_snapshot();
        let applied = prepared.publish(&mut r).unwrap();
        let edited = r.state().read_snapshot();
        assert!(applied.changed);
        let history = r.state().history_status();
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
        assert_eq!(r.state().revision(), applied.revision);
        r.dispatch(AppMessage::History {
            project: None,
            action: HistoryAction::Undo,
        })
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
        assert_eq!(sync.focus, applied.focus);
        assert_eq!(r.state().history_status(), history);
    }
}

#[test]
fn rejects_accessibility_and_destination_aba_including_equal_ownership_changes() {
    for target in [None, Some(A), Some(U)] {
        let mut r = setup();
        let work = task(&r, target);
        r.dispatch(project(SettingAction::replace::<fields::AllAccessible>(
            true,
        )))
        .unwrap();
        r.dispatch(AppMessage::History {
            project: None,
            action: HistoryAction::Undo,
        })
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
            r.dispatch(project(SettingAction::Planning(add))).unwrap();
            r.dispatch(AppMessage::History {
                project: None,
                action: HistoryAction::Undo,
            })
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
            SettingAction::replace::<fields::AllAccessible>(true),
        ))
        .unwrap();
        let work = task(&r, Some(scope));
        r.dispatch(project(SettingAction::replace::<fields::AllAccessible>(
            true,
        )))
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
        r.install_context("game".into(), PrototypeStore::load(&json!({})).unwrap())
            .unwrap();
        reject(&mut r, work.resolve().unwrap());

        // Same installation and same generation, different binding.
        let generation = r.context_generation(P);
        let work = task(&r, target);
        r.dispatch(AppMessage::Project {
            project: P,
            action: ProjectAction::SetContext { context: None },
        })
        .unwrap();
        assert_eq!(r.context_generation(P), generation);
        reject(&mut r, work.resolve().unwrap());
    }
}
