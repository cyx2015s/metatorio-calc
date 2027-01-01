//! These invariants must hold immediately in the published runtime, before
//! a host can persist, solve, broadcast, or receive another edit.
#[path = "support/edit_project.rs"]
mod edit_project;
use edit_project::{F, P};
use metatorio_core::mechanic::MechanicKind;
use metatorio_core::{
    DualVar, IdWithQuality, LocalActivity, ModuleConfig, RecipeMechanic,
    mechanic::MechanicComponents,
};
use metatorio_data::store::PrototypeStore;
use metatorio_factorio_catalog::preset::MechanicAction;
use metatorio_factorio_catalog::preset::SelectionEdit;
use metatorio_factorio_model::{ExternalPrice, FactoryId, MechanicId};
use metatorio_factorio_project::{
    AppDocument, AppMessage, ExternalInputAction, HistoryAction, PlanningAction, RuntimeCommand,
    RuntimeState, ScopeAction, SettingAction,
};
use metatorio_factorio_project::{
    settings::fields::QualityLimit,
    state::read::{ReadScope, ReadSnapshot},
};
use metatorio_runtime::*;
use serde_json::json;

const U: FactoryId = FactoryId(3);
const ROWS: [MechanicId; 2] = [MechanicId(4), MechanicId(5)];

fn runtime() -> Runtime {
    with_preference("normal")
}

fn with_preference(quality: &str) -> Runtime {
    let row = LocalActivity::recipe(RecipeMechanic {
        recipe: "gear".into(),
        machine: "basic".into(),
        module_config: ModuleConfig {
            modules: vec!["speed".into(); 2],
            ..Default::default()
        },
        ..Default::default()
    });
    let mut project = edit_project::project("game", U, [(ROWS, row)]);
    project.planning.machine_preferences = vec![IdWithQuality::new("preferred", quality)];
    project.settings.all_accessible = false;
    project.settings.quality_limit = Some("normal".into());
    let mut r = Runtime::from_document(AppDocument::from_projects(vec![project])).unwrap();
    let machine = |category, speed, slots| {
        json!({"crafting_categories":[category],"crafting_speed":speed,"module_slots":slots,"allowed_effects":["speed"],
        "energy_usage":"100W","energy_source":{"type":"electric"},"collision_box":[[0,0],[1,1]]})
    };
    r.install_context(
        "game".into(),
        PrototypeStore::load(&json!({
            "item":{"gear":{"stack_size":50}},
            "quality":{"normal":{"level":0,"next":"rare"},"rare":{"level":2}},
            "module":{"speed":{"category":"speed","tier":1,"effect":{"speed":0.2}}},
            "recipe":{"gear":{"category":"crafting"},"chip":{"category":"advanced"}},
            "assembling-machine":{"basic":machine("crafting",1,2),"small":machine("crafting",1,0),
                 "preferred":machine("advanced",1,1),"fast":machine("advanced",5,2)}
        }))
        .unwrap(),
    )
    .unwrap();
    r
}

fn edit(universe: bool, action: MechanicAction) -> AppMessage {
    AppMessage::edit(
        P,
        scope(universe),
        ScopeAction::Mechanic {
            mechanic: if universe { ROWS[1] } else { ROWS[0] },
            action,
        },
    )
}

fn scope(universe: bool) -> FactoryId {
    if universe { U } else { F }
}

fn row(s: ReadScope<'_>) -> MechanicComponents<'_> {
    let components = s.row(0).content;
    assert_eq!(components.kind, MechanicKind::Recipe);
    components
}

fn assert_published(state: &RuntimeState, snapshot: &ReadSnapshot) {
    let current = state.read_project(P).unwrap();
    let expected = snapshot.project(P).unwrap();
    assert_eq!(
        current.setting::<QualityLimit>().unwrap(),
        expected.setting::<QualityLimit>().unwrap()
    );
    for target in [scope(false), scope(true)] {
        let actual = current.scope(target).unwrap();
        let saved = expected.scope(target).unwrap();
        assert_eq!(
            actual.setting::<QualityLimit>().unwrap(),
            current.setting::<QualityLimit>().unwrap()
        );
        assert_eq!(actual.row_entity(0), saved.row_entity(0));
        assert_eq!(row(actual), row(saved));
        assert_eq!(actual.external_input_count(), saved.external_input_count());
        for i in 0..saved.external_input_count() {
            assert_eq!(actual.external_input_id(i), saved.external_input_id(i));
            assert_eq!(actual.external_input(i), saved.external_input(i));
        }
    }
}

#[test]
fn preferred_machine_clamp_and_project_quality_are_one_undoable_request() {
    for u in [false, true] {
        let mut r = runtime();
        let before = r.state().read_snapshot();
        let guard = r.edit_guard(P).unwrap();
        let msg = edit(
            u,
            MechanicAction::Select(SelectionEdit::Recipe(IdWithQuality::new("chip", "rare"))),
        );
        let receipt = r.dispatch_checked(&guard, msg.clone()).unwrap();
        let after = r.state().read_snapshot();
        let updated = after.scope(P, scope(u)).unwrap();
        let target = row(updated);
        assert_eq!(target.recipe.unwrap(), &IdWithQuality::new("chip", "rare"));
        assert_eq!(target.machine.unwrap().id, "preferred");
        assert_eq!(target.modules.unwrap().modules.len(), 1);
        let peer = after.scope(P, scope(!u)).unwrap();
        assert_eq!(row(peer).machine.unwrap().id, "basic");
        assert_eq!(row(peer), row(before.scope(P, scope(!u)).unwrap()));
        assert_eq!(
            after
                .project(P)
                .unwrap()
                .setting::<QualityLimit>()
                .unwrap()
                .as_deref(),
            Some("rare")
        );
        assert_eq!(updated.solve_version(), receipt.revision);
        assert_eq!(peer.solve_version(), receipt.revision);
        assert_eq!(receipt.revision, 1);
        // The quality ceiling also affects the other scope.
        assert!(receipt.commands.contains(&RuntimeCommand::Recompute {
            project: P,
            target: F
        }));
        assert!(receipt.commands.contains(&RuntimeCommand::Recompute {
            project: P,
            target: U
        }));
        assert_eq!(
            receipt
                .commands
                .iter()
                .filter(|c| matches!(c, RuntimeCommand::Recompute { .. }))
                .count(),
            2
        );
        assert!(after.is_current(r.state()));
        assert_published(r.state(), &after);
        r.dispatch(AppMessage::History {
            project: None,
            action: HistoryAction::Undo,
        })
        .unwrap();
        assert_published(r.state(), &before);
        assert!(!after.is_current(r.state()));
        assert!(r.state().history_status().workspace.undo.is_none());
        assert_eq!(
            r.dispatch_checked(&guard, msg).unwrap_err().code,
            "stale-edit"
        );
        r.dispatch(AppMessage::History {
            project: None,
            action: HistoryAction::Redo,
        })
        .unwrap();
        assert_published(r.state(), &after);
    }
}

#[test]
fn replacing_a_selected_incompatible_machine_preserves_its_grade() {
    for u in [false, true] {
        let mut rt = with_preference("rare");
        rt.dispatch(edit(
            u,
            MechanicAction::Select(SelectionEdit::Recipe("chip".into())),
        ))
        .unwrap();
        let selected = row(rt.state().read_scope(P, scope(u)).unwrap());
        assert_eq!(
            selected.machine,
            Some(&IdWithQuality::new("preferred", "normal"))
        );
    }
}

#[test]
fn shrinking_a_machine_drops_excess_modules_in_the_same_snapshot() {
    for u in [false, true] {
        let mut r = runtime();
        let before = r.state().read_snapshot();
        let receipt = r
            .dispatch(edit(
                u,
                MechanicAction::Select(SelectionEdit::Machine(IdWithQuality::new(
                    "small", "normal",
                ))),
            ))
            .unwrap();
        assert_eq!(receipt.revision, 1);
        let target = row(r.state().read_scope(P, scope(u)).unwrap());
        assert_eq!(target.machine.unwrap().id, "small");
        assert!(target.modules.unwrap().modules.is_empty());
        assert_eq!(
            row(r.state().read_scope(P, scope(!u)).unwrap())
                .modules
                .unwrap()
                .modules
                .len(),
            2
        );
        r.undo().unwrap();
        assert_published(r.state(), &before);
    }
}

#[test]
fn a_supply_edit_that_raises_quality_publishes_both_changes_at_once() {
    let mut r = runtime();
    let before = r.state().read_snapshot();
    let price = ExternalPrice {
        resource: DualVar::item(IdWithQuality::new("gear", "rare")).into(),
        penalty: 5.0,
    };
    let msg = AppMessage::edit(
        P,
        F,
        ScopeAction::ExternalInput(ExternalInputAction::SetPrices {
            prices: vec![price.clone()],
        }),
    );
    let result = r.dispatch(msg).unwrap();
    assert_eq!(result.revision, 1);
    let published = r.state().read_snapshot();
    let factory = published.scope(P, scope(false)).unwrap();
    assert_eq!(
        factory.external_input_id(0),
        Some(result.created.external_inputs[0])
    );
    assert_eq!(factory.external_input(0), (&price.resource, price.penalty));
    assert_eq!(
        published
            .project(P)
            .unwrap()
            .setting::<QualityLimit>()
            .unwrap()
            .as_deref(),
        Some("rare")
    );
    assert_published(r.state(), &published);
    assert!(result.commands.contains(&RuntimeCommand::Recompute {
        project: P,
        target: U
    }));
    r.undo().unwrap();
    assert_published(r.state(), &before);
}

#[test]
fn invalid_machine_cannot_change_quality_or_trim_to_a_preference() {
    for universe in [false, true] {
        for prefer_small in [false, true] {
            let mut rt = runtime();
            if prefer_small {
                rt.dispatch(AppMessage::Settings {
                    project: P,
                    target: None,
                    action: SettingAction::Planning(PlanningAction::AddMachinePreference {
                        machine: "small".into(),
                    }),
                })
                .unwrap();
            }
            let snapshot = rt.state().read_snapshot();
            // Previously this silently published basic@rare or small@rare.
            // The latter also removed the two installed speed modules.
            let error = rt
                .dispatch(edit(
                    universe,
                    MechanicAction::Select(SelectionEdit::Machine(IdWithQuality::new(
                        "fast", "rare",
                    ))),
                ))
                .unwrap_err()
                .to_string();
            assert!(error.contains("fast") && error.contains("gear"), "{error}");
            assert!(snapshot.is_current(rt.state()));
            assert_published(rt.state(), &snapshot);
        }
    }
}

#[test]
fn unchanged_or_rejected_machine_and_unchanged_limit_do_not_erase_redo() {
    let mut r = runtime();
    let change = edit(
        false,
        MechanicAction::Select(SelectionEdit::Recipe(IdWithQuality::new("chip", "rare"))),
    );
    r.dispatch(change.clone()).unwrap();
    r.undo().unwrap();
    let before = r.state().checkpoint();
    let receipt = r
        .dispatch(edit(
            false,
            MechanicAction::Select(SelectionEdit::Machine(IdWithQuality::new(
                "basic", "normal",
            ))),
        ))
        .unwrap();
    assert!(!receipt.changed);
    assert_eq!(r.state().checkpoint(), before);

    // The invalid explicit choice used to fall back to basic, also a no-op.
    let error = r
        .dispatch(edit(
            false,
            MechanicAction::Select(SelectionEdit::Machine(IdWithQuality::new("fast", "normal"))),
        ))
        .unwrap_err()
        .to_string();
    assert!(error.contains("类别"), "{error}");
    assert_eq!(r.state().checkpoint(), before);
    r.redo().unwrap();
    let before = r.state().checkpoint();
    let receipt = r
        .dispatch(AppMessage::Settings {
            project: P,
            target: None,
            action: SettingAction::replace::<QualityLimit>(Some("normal".into())),
        })
        .unwrap();
    assert!(!receipt.changed);
    assert_eq!(r.state().checkpoint(), before);
}
