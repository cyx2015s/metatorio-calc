use super::*;
use metatorio_runtime::FactoryId;

fn fixture(target: FactoryId) -> Runtime {
    let mut rt = runtime(recipe("preset", "plain"), true);
    let mut raw = rt.state().read_snapshot().export_document();
    let p = &mut raw.projects[0];
    p.settings.quality_limit = Some("normal".into());
    let table = p.factories_mut().find(|f| f.id == target).unwrap();
    let site = (target == U).then(metatorio_core::Location::space);
    table.mechanics = [
        (21, "preset", "plain"),
        (22, "assembler", "plain"),
        (23, "oven", "wet"),
        (24, "assembler", "alien"),
        (25, "", ""),
    ]
    .into_iter()
    .map(|(id, m, r)| ProductionEntry {
        id: MechanicId(id),
        enabled: id != 24,
        mechanic: analysis::PlanColumn::placed(
            serde_json::from_value(recipe(m, r)).unwrap(),
            site.clone(),
        ),
    })
    .collect();
    if target == U {
        table.mechanics.push(ProductionEntry {
            id: MechanicId(26),
            enabled: true,
            mechanic: route::shipment(
                metatorio_core::process::orbital_drop(),
                metatorio_core::Location::planet("nauvis"),
                "part".into(),
            ),
        });
    }
    rt.replace_workspace(RuntimeState::new(raw).unwrap())
        .unwrap();
    rt
}

fn command(target: FactoryId, ids: &[u64]) -> AppMessage {
    AppMessage::DisableIncompatible {
        project: P,
        target,
        mechanics: ids.iter().copied().map(MechanicId).collect(),
    }
}

#[test]
fn exact_machine_check_is_read_only_and_disabling_is_one_guarded_transaction() {
    for target in [F, U] {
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
                (target == U).then_some(metatorio_core::Location::space())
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
        let rows = &mut p
            .factories_mut()
            .find(|f| f.id == target)
            .unwrap()
            .mechanics;
        for i in [0, 2] {
            rows[i].enabled = false;
        }
        assert!(
            receipt
                .commands
                .contains(&RuntimeCommand::Recompute { project: P, target })
        );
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
    let target = F;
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
