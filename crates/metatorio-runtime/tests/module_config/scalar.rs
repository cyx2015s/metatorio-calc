//! Single edits must respect the same installed device as a whole paste,
//! without requiring a legacy configuration to be repaired in one step.
use super::*;
use ModuleAction::*;

fn slot(index: usize, name: Option<&str>) -> ModuleAction {
    SetModuleSlot {
        slot: index,
        module: name.map(normal),
    }
}

fn set_recipe(action: RecipeMechanicAction) -> AppMessage {
    AppMessage::Factory {
        project: ProjectId(1),
        factory: FactoryId(2),
        action: FactoryAction::Mechanic {
            mechanic: MechanicId(3),
            action: MechanicAction::Recipe(action),
        },
    }
}

#[test]
fn machine_capacity_uses_the_actual_quality_before_filling_a_gap() {
    for row in [3, 5] {
        // Both rare devices gain one slot. A gap is filled with the selected
        // module. The command never creates an empty pseudo-module.
        let mut r = runtime();
        let fill = edit(row, slot(1, Some("speed")));
        let before = r.state.read_snapshot();
        assert!(r.dispatch(fill.clone()).unwrap().changed);
        assert!(!r.dispatch(fill).unwrap().changed);
        let mut expected = runtime();
        expected
            .dispatch(replace(
                row,
                ModuleConfig {
                    modules: vec![normal("speed"); 2],
                    ..Default::default()
                },
            ))
            .unwrap();
        assert_saved_state(&r, &expected.state.read_snapshot());
        for index in [2, usize::MAX] {
            reject(&mut r, edit(row, slot(index, Some("speed"))));
        }
        r.state.undo().unwrap();
        assert_saved_state(&r, &before);
        reject(&mut r, edit(row, slot(2, Some("speed"))));
        r.state.redo().unwrap();
        assert_saved_state(&r, &expected.state.read_snapshot());
    }
    let mut r = runtime();
    r.dispatch(set_recipe(RecipeMechanicAction::SetMachine {
        machine: normal("assembler"),
    }))
    .unwrap();
    r.dispatch(edit(3, slot(0, Some("speed")))).unwrap();
    reject(&mut r, edit(3, slot(1, Some("speed"))));
}

#[test]
fn reject_non_modules_incompatible_categories_effects_and_recipients() {
    for row in [3, 5] {
        let mut r = runtime();
        for name in ["coal", "red", "yield"] {
            reject(&mut r, edit(row, slot(0, Some(name))));
        }
        reject(
            &mut r,
            edit(
                row,
                SetModuleSlot {
                    slot: 0,
                    module: Some(IdWithQuality::new("speed", "lost")),
                },
            ),
        );
    }
    let mut r = runtime();
    r.dispatch(set_recipe(RecipeMechanicAction::SetRecipe {
        recipe: normal("locked"),
    }))
    .unwrap();
    reject(&mut r, edit(3, slot(0, Some("speed"))));
    r.dispatch(set_recipe(RecipeMechanicAction::SetMachine {
        machine: normal("sealed"),
    }))
    .unwrap();
    reject(&mut r, edit(3, slot(0, Some("speed"))));
    reject(
        &mut r,
        edit(
            3,
            AddBeacon {
                beacon: normal("tower"),
            },
        ),
    );
}

#[test]
fn an_offline_overload_remains_removable_and_repairable_one_field_at_a_time() {
    let mut r = runtime();
    let mut offline = Runtime::from_document(r.state.read_snapshot().export_document()).unwrap();
    offline.dispatch(edit(3, slot(3, Some("red")))).unwrap();
    r.state = offline.state;
    assert_eq!(installed(&r).modules.len(), 4);
    let original = r.state.read_snapshot();
    // Editing an addressable slot is valid despite another obsolete entry.
    r.dispatch(edit(3, slot(0, Some("speed")))).unwrap();
    assert_eq!(installed(&r).modules[1], normal("red"));
    reject(&mut r, edit(3, slot(3, Some("speed"))));
    assert!(!r.dispatch(edit(3, slot(99, None))).unwrap().changed);
    r.dispatch(edit(3, slot(1, None))).unwrap();
    r.dispatch(edit(3, slot(2, None))).unwrap();
    r.dispatch(edit(3, slot(1, Some("speed")))).unwrap();
    assert_eq!(installed(&r).modules, vec![normal("speed"); 2]);
    for _ in 0..4 {
        r.state.undo().unwrap();
    }
    assert_saved_state(&r, &original);
    r.dispatch(edit(3, ClearModules)).unwrap();
    assert!(installed(&r).modules.is_empty());
}

#[test]
fn tower_edits_validate_the_host_not_the_machine() {
    for row in [3, 5] {
        let mut r = runtime();
        reject(
            &mut r,
            edit(
                row,
                AddBeacon {
                    beacon: normal("assembler"),
                },
            ),
        );
        r.dispatch(edit(
            row,
            AddBeacon {
                beacon: normal("tower"),
            },
        ))
        .unwrap();
        for name in ["coal", "yield", "red"] {
            reject(
                &mut r,
                edit(
                    row,
                    AddBeaconModule {
                        beacon: 0,
                        module: normal(name),
                    },
                ),
            );
        }
        r.dispatch(edit(
            row,
            AddBeaconModule {
                beacon: 0,
                module: normal("speed"),
            },
        ))
        .unwrap();
        r.dispatch(edit(
            row,
            SetBeaconModuleCount {
                beacon: 0,
                module: 0,
                count: 2,
            },
        ))
        .unwrap();
        reject(
            &mut r,
            edit(
                row,
                SetBeaconModule {
                    beacon: 0,
                    module: 0,
                    value: normal("red"),
                },
            ),
        );
        reject(
            &mut r,
            edit(
                row,
                SetBeacon {
                    beacon: 0,
                    value: normal("other-tower"),
                },
            ),
        );
        // New tower accepts the other category; machine restrictions on
        // inserted modules do not apply to modules installed in towers.
        r.dispatch(edit(
            row,
            RemoveBeaconModule {
                beacon: 0,
                module: 0,
            },
        ))
        .unwrap();
        r.dispatch(edit(
            row,
            SetBeacon {
                beacon: 0,
                value: normal("other-tower"),
            },
        ))
        .unwrap();
        r.dispatch(edit(
            row,
            AddBeaconModule {
                beacon: 0,
                module: normal("red"),
            },
        ))
        .unwrap();
        r.dispatch(edit(
            row,
            SetBeaconModuleCount {
                beacon: 0,
                module: 0,
                count: 1,
            },
        ))
        .unwrap();
    }
}

#[test]
fn stale_zero_count_cannot_bypass_the_tower_when_reactivated() {
    let mut r = runtime();
    let mut offline = Runtime::from_document(r.state.read_snapshot().export_document()).unwrap();
    offline
        .dispatch(edit(
            3,
            AddBeacon {
                beacon: normal("tower"),
            },
        ))
        .unwrap();
    offline
        .dispatch(edit(
            3,
            AddBeaconModule {
                beacon: 0,
                module: normal("red"),
            },
        ))
        .unwrap();
    r.state = offline.state;
    let activate = edit(
        3,
        SetBeaconModuleCount {
            beacon: 0,
            module: 0,
            count: 1,
        },
    );
    reject(&mut r, activate.clone());
    r.dispatch(edit(
        3,
        SetBeaconModule {
            beacon: 0,
            module: 0,
            value: normal("speed"),
        },
    ))
    .unwrap();
    r.dispatch(activate).unwrap();
}

#[test]
fn planning_names_and_scalar_templates_use_typed_prototypes() {
    let mut r = runtime();
    for target in [None, Some(analysis::AnalysisScope::Universe(UniverseId(4)))] {
        let plan = |p| {
            let action = ProjectAction::Planning(p);
            match target {
                Some(target) => AppMessage::Settings {
                    project: ProjectId(1),
                    target,
                    action: SettingAction::Set(Box::new(action)),
                },
                None => AppMessage::Project {
                    project: ProjectId(1),
                    action,
                },
            }
        };
        reject(
            &mut r,
            plan(PlanningAction::AddEnumeratedModule {
                module: normal("coal"),
            }),
        );
        reject(
            &mut r,
            plan(PlanningAction::AddEnumeratedBeaconWithPrototype {
                beacon: normal("assembler"),
            }),
        );
        let tower = |action| plan(PlanningAction::EnumeratedBeaconModule { beacon: 1, action });
        if target.is_none() {
            r.dispatch(tower(AddBeacon {
                beacon: normal("tower"),
            }))
            .unwrap();
        }
        reject(
            &mut r,
            tower(AddBeaconModule {
                beacon: 0,
                module: normal("red"),
            }),
        );
        r.dispatch(tower(AddBeaconModule {
            beacon: 0,
            module: normal("speed"),
        }))
        .unwrap();
        reject(
            &mut r,
            tower(SetBeaconModuleCount {
                beacon: 0,
                module: 0,
                count: 3,
            }),
        );
    }
}
