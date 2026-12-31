use super::*;
use metatorio_runtime::analysis::AnalysisScope::{self, Factory, Universe};

fn fixture(target: AnalysisScope) -> Runtime {
    let mut rt = runtime(recipe("preset", "plain"), true);
    let mut raw = serde_json::to_value(rt.state().read_snapshot().export_document()).unwrap();
    let p = &mut raw["projects"][0];
    p["settings"]["quality_limit"] = json!("normal");
    let rows = match target {
        Factory(_) => &mut p["scopes"][0]["factory"]["mechanics"],
        Universe(_) => &mut p["scopes"][1]["universe"]["mechanics"],
    };
    let wrap = |row: Value| match target {
        Factory(_) => row,
        Universe(_) => json!({"type":"local","location":{"kind":"space"},"mechanic":row}),
    };
    *rows = json!([
        {"id":21,"enabled":true,"mechanic":wrap(recipe("preset","plain"))},
        {"id":22,"enabled":true,"mechanic":wrap(recipe("assembler","plain"))},
        {"id":23,"enabled":true,"mechanic":wrap(recipe("oven","wet"))},
        {"id":24,"enabled":false,"mechanic":wrap(recipe("assembler","alien"))},
        {"id":25,"enabled":true,"mechanic":wrap(recipe("",""))}
    ]);
    if target == Universe(U) {
        rows.as_array_mut().unwrap().push(json!({"id":26,"enabled":true,"mechanic":{"type":"orbital-drop","location":{"kind":"planet","name":"nauvis"}}}));
    }
    rt.replace_workspace(RuntimeState::new(serde_json::from_value(raw).unwrap()).unwrap())
        .unwrap();
    rt
}

fn command(target: AnalysisScope, ids: &[u64]) -> AppMessage {
    AppMessage::DisableIncompatible {
        project: P,
        target,
        mechanics: ids.iter().copied().map(MechanicId).collect(),
    }
}

#[test]
fn exact_machine_check_is_read_only_and_disabling_is_one_guarded_transaction() {
    for target in [Factory(F), Universe(U)] {
        let mut rt = fixture(target);
        let before_view = rt.state().read_snapshot();
        let before = rt.state().checkpoint();
        let report = rt
            .machine_review_snapshot(P, target)
            .unwrap()
            .inspect()
            .unwrap();
        assert_eq!(rt.state().checkpoint(), before);
        assert_eq!(
            report
                .issues
                .iter()
                .map(|e| e.mechanic.0)
                .collect::<Vec<_>>(),
            [21, 23]
        );
        assert!(
            report.issues[0]
                .diagnostic
                .message
                .contains("固定使用配方 fixed")
        );
        assert!(report.issues[1].diagnostic.message.contains("流体输入口"));
        for issue in &report.issues {
            assert_eq!(
                issue.location,
                (target == Universe(U)).then_some(metatorio_core::Location::space())
            );
        }
        let request = command(target, &[21, 23]);
        assert!(rt.dispatch(request.clone()).is_err());
        assert!(rt.dispatch(request.clone()).is_err());
        for selection in [
            &[][..],
            &[21, 21],
            &[21, 22],
            &[21, 24],
            &[21, 25],
            &[23, 26],
            &[21, 998],
        ] {
            assert!(
                rt.dispatch_checked(&report.guard, command(target, selection))
                    .is_err()
            );
            assert_eq!(rt.state().checkpoint(), before);
        }
        let saved = serde_json::to_string(&request).unwrap();
        let receipt = rt
            .dispatch_checked(&report.guard, serde_json::from_str(&saved).unwrap())
            .unwrap();
        assert!(receipt.changed);
        assert_eq!(rt.state().revision(), before_view.revision() + 1);
        assert_eq!(receipt.commands.len(), 2);
        assert!(
            receipt
                .commands
                .iter()
                .any(|c| matches!(c, RuntimeCommand::Persist { project: P, .. }))
        );
        let mut expected = before_view.export_document();
        let p = &mut expected.projects[0];
        match target {
            Factory(_) => {
                for i in [0, 2] {
                    p.factories_mut().next().unwrap().mechanics[i].enabled = false;
                }
                assert!(receipt.commands.iter().any(|c| matches!(
                    c,
                    RuntimeCommand::Recompute {
                        project: P,
                        target: metatorio_runtime::analysis::AnalysisScope::Factory(F)
                    }
                )));
            }
            Universe(_) => {
                for i in [0, 2] {
                    p.universes_mut().next().unwrap().mechanics[i].enabled = false;
                }
                assert!(receipt.commands.iter().any(|c| matches!(
                    c,
                    RuntimeCommand::Recompute {
                        project: P,
                        target: metatorio_runtime::analysis::AnalysisScope::Universe(U)
                    }
                )));
            }
        }
        assert_eq!(rt.state().read_snapshot().export_document(), expected);
        assert!(
            rt.machine_review_snapshot(P, target)
                .unwrap()
                .inspect()
                .unwrap()
                .issues
                .is_empty()
        );
        rt.dispatch(AppMessage::History {
            project: None,
            action: HistoryAction::Undo,
        })
        .unwrap();
        assert_eq!(
            rt.state().read_snapshot().export_document(),
            before_view.export_document()
        );
        let undone = rt.state().checkpoint();
        assert_eq!(
            rt.dispatch_checked(&report.guard, request)
                .unwrap_err()
                .code,
            "stale-edit"
        );
        assert_eq!(rt.state().checkpoint(), undone);
        rt.dispatch(AppMessage::History {
            project: None,
            action: HistoryAction::Redo,
        })
        .unwrap();
        assert_eq!(rt.state().read_snapshot().export_document(), expected);
    }
}

#[test]
fn review_subsets_and_game_reload_use_the_guard_of_the_inspected_snapshot() {
    let target = Factory(F);
    let mut rt = fixture(target);
    let first = rt.machine_review_snapshot(P, target).unwrap();
    let guard = rt.edit_guard(P).unwrap();
    rt.dispatch_checked(&guard, command(target, &[23])).unwrap();
    let old = first.inspect().unwrap();
    assert_eq!(old.issues.len(), 2);
    assert_eq!(
        rt.dispatch_checked(&old.guard, command(target, &[21]))
            .unwrap_err()
            .code,
        "stale-edit"
    );
    let snapshot = rt.machine_review_snapshot(P, target).unwrap();
    rt.remove_context("game");
    assert!(rt.machine_review_snapshot(P, target).is_err());
    let r = snapshot.inspect().unwrap();
    assert_eq!(r.issues.len(), 1);
    let before = rt.state().checkpoint();
    assert_eq!(
        rt.dispatch_checked(&r.guard, command(target, &[21]))
            .unwrap_err()
            .code,
        "stale-edit"
    );
    assert_eq!(before, rt.state().checkpoint());
}
