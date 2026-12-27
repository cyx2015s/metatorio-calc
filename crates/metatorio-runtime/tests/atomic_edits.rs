//! These invariants must hold immediately in the published runtime, before
//! a host can persist, solve, broadcast, or receive another edit.
use metatorio_core::{DualVar, IdWithQuality, LocatedMechanic, Mechanic, RecipeMechanic};
use metatorio_data::store::PrototypeStore;
use metatorio_runtime::*;
use serde_json::json;

const P: ProjectId = ProjectId(1);
const F: FactoryId = FactoryId(2);
const U: UniverseId = UniverseId(3);

fn runtime() -> Runtime {
    let row = json!({"type":"recipe","recipe":{"id":"gear","quality":"normal"},
        "machine":{"id":"basic","quality":"normal"},
        "module_config":{"modules":[{"id":"speed","quality":"normal"},{"id":"speed","quality":"normal"}]}});
    let doc=serde_json::from_value(json!({"projects":[{"id":1,"context_id":"game",
        "planning":{"machine_preferences":[{"id":"preferred","quality":"normal"}]},
        "settings":{"all_accessible":false,"quality_limit":"normal"},
        "factories":[{"id":2,"mechanics":[{"id":4,"mechanic":row}]}],
        "universes":[{"id":3,"mechanics":[{"id":5,"mechanic":{"type":"local","location":{"kind":"space"},"mechanic":row}}]}]
    }]})).unwrap();
    let mut r = Runtime::from_document(doc).unwrap();
    let machine = |category, speed, slots| {
        json!({"crafting_categories":[category],"crafting_speed":speed,"module_slots":slots,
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
    );
    r
}

fn edit(universe: bool, a: RecipeMechanicAction) -> AppMessage {
    let action = MechanicAction::Recipe(a);
    if universe {
        AppMessage::Universe {
            project: P,
            universe: U,
            action: UniverseAction::Mechanic {
                mechanic: MechanicId(5),
                action,
            },
        }
    } else {
        AppMessage::Factory {
            project: P,
            factory: F,
            action: FactoryAction::Mechanic {
                mechanic: MechanicId(4),
                action,
            },
        }
    }
}
fn row(r: &Runtime, universe: bool) -> &RecipeMechanic {
    let project = &r.state.document().projects[0];
    let mechanic = if universe {
        let LocatedMechanic::Local(m) = &project.universes[0].mechanics[0].mechanic else {
            panic!()
        };
        &m.mechanic
    } else {
        &project.factories[0].mechanics[0].mechanic
    };
    let Mechanic::Recipe(recipe) = mechanic else {
        panic!()
    };
    recipe
}

#[test]
fn preferred_machine_clamp_and_project_quality_are_one_undoable_request() {
    for u in [false, true] {
        let mut r = runtime();
        let before = r.state.document().clone();
        let guard = r.edit_guard(P).unwrap();
        let msg = edit(
            u,
            RecipeMechanicAction::SetRecipe {
                recipe: IdWithQuality::new("chip", "rare"),
            },
        );
        let receipt = r.dispatch_checked(&guard, msg.clone()).unwrap();
        let target = row(&r, u);
        assert_eq!(target.machine.id, "preferred");
        assert_eq!(target.module_config.modules.len(), 1);
        assert_eq!(row(&r, !u).machine.id, "basic");
        let after = r.state.document().clone();
        assert_eq!(
            after.projects[0].settings.quality_limit.as_deref(),
            Some("rare")
        );
        assert_eq!(receipt.revision, 1);
        // The quality ceiling also affects the other scope.
        assert!(receipt.commands.contains(&RuntimeCommand::Recompute {
            project: P,
            factory: F
        }));
        assert!(
            receipt
                .commands
                .contains(&RuntimeCommand::RecomputeUniverse {
                    project: P,
                    universe: U
                })
        );
        assert_eq!(
            receipt
                .commands
                .iter()
                .filter(|c| matches!(
                    c,
                    RuntimeCommand::Recompute { .. } | RuntimeCommand::RecomputeUniverse { .. }
                ))
                .count(),
            2
        );
        assert_eq!(r.state.document_snapshot().as_ref(), &after);
        r.dispatch(AppMessage::History(HistoryAction::Undo))
            .unwrap();
        assert_eq!(r.state.document(), &before);
        assert!(!r.state.history_status().can_undo);
        assert_eq!(
            r.dispatch_checked(&guard, msg).unwrap_err().code,
            "stale-edit"
        );
        r.dispatch(AppMessage::History(HistoryAction::Redo))
            .unwrap();
        assert_eq!(r.state.document(), &after);
    }
}

#[test]
fn shrinking_a_machine_drops_excess_modules_in_the_same_snapshot() {
    for u in [false, true] {
        let mut r = runtime();
        let before = r.state.document().clone();
        let receipt = r
            .dispatch(edit(
                u,
                RecipeMechanicAction::SetMachine {
                    machine: IdWithQuality::new("small", "normal"),
                },
            ))
            .unwrap();
        assert_eq!(receipt.revision, 1);
        assert_eq!(row(&r, u).machine.id, "small");
        assert_eq!(row(&r, u).module_config.modules.len(), 0);
        assert_eq!(row(&r, !u).module_config.modules.len(), 2);
        r.state.undo().unwrap();
        assert_eq!(r.state.document(), &before);
    }
}

#[test]
fn a_supply_edit_that_raises_quality_publishes_both_changes_at_once() {
    let mut r = runtime();
    let before = r.state.document().clone();
    let price = ExternalPrice {
        flow: DualVar::Item(IdWithQuality::new("gear", "rare")),
        penalty: 5.0,
    };
    let msg = AppMessage::Factory {
        project: P,
        factory: F,
        action: FactoryAction::ExternalInput(ExternalInputAction::SetPrices {
            prices: vec![price],
        }),
    };
    let result = r.dispatch(msg).unwrap();
    assert_eq!(result.revision, 1);
    assert_eq!(
        r.state
            .project(P)
            .unwrap()
            .settings
            .quality_limit
            .as_deref(),
        Some("rare")
    );
    assert!(
        result
            .commands
            .contains(&RuntimeCommand::RecomputeUniverse {
                project: P,
                universe: U
            })
    );
    r.state.undo().unwrap();
    assert_eq!(r.state.document(), &before);
}

#[test]
fn falling_back_to_the_original_machine_or_limit_does_not_erase_redo() {
    let mut r = runtime();
    let change = edit(
        false,
        RecipeMechanicAction::SetRecipe {
            recipe: IdWithQuality::new("chip", "rare"),
        },
    );
    r.dispatch(change.clone()).unwrap();
    r.state.undo().unwrap();
    let before = r.state.clone();
    let receipt = r
        .dispatch(edit(
            false,
            RecipeMechanicAction::SetMachine {
                machine: IdWithQuality::new("fast", "normal"),
            },
        ))
        .unwrap();
    assert!(!receipt.changed);
    assert_eq!(r.state, before);
    r.state.redo().unwrap();
    let before = r.state.clone();
    let receipt = r
        .dispatch(AppMessage::Project {
            project: P,
            action: ProjectAction::SetQualityLimit {
                quality: Some("normal".into()),
            },
        })
        .unwrap();
    assert!(!receipt.changed);
    assert_eq!(r.state, before);
}
