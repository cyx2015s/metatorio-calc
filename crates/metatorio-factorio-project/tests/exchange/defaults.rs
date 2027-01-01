use metatorio_factorio_project::settings::fields;
use serde_json::json;

#[test]
fn repairable_old_defaults_can_be_preserved_and_cleaned_one_at_a_time() {
    use metatorio_factorio_model::ProjectId;
    use metatorio_factorio_project::{
        AppDocument, AppMessage, ProjectImport, RuntimeState, SettingAction, write_document_file,
    };
    let doc=ProjectImport::parse(r#"{"schema_version":2,"projects":[{"id":1,
        "planning":{"alternative_count":0},
        "settings":{"recipe_productivity":[{"recipe":"","productivity":1},{"recipe":"bad","productivity":-1}]}
    }]}"#).unwrap().into_document().unwrap();
    let mut state = RuntimeState::new(doc.clone()).unwrap();
    let path = tempfile::tempdir().unwrap();
    let file = path.path().join("old.metatorio");
    write_document_file(&state.read_snapshot().export_document(), &file).unwrap();
    assert_eq!(
        ProjectImport::read(&file).unwrap().into_document().unwrap(),
        AppDocument {
            origin: Default::default(),
            ..doc.clone()
        }
    );
    let project = ProjectId(1);
    for recipe in ["", "bad"] {
        state
            .dispatch(AppMessage::Settings {
                project,
                target: None,
                action: SettingAction::RemoveRecipeProductivity {
                    recipe: recipe.into(),
                },
            })
            .unwrap();
    }
    assert!(
        state
            .setting::<fields::RecipeProductivity>(project, None)
            .unwrap()
            .is_empty()
    );
    state.undo().unwrap();
    state.undo().unwrap();
    assert_eq!(state.export_project(project).unwrap(), doc.projects[0]);

    // The same file on an installed game must be no harder to repair than
    // the offline copy, even while another malformed default remains.
    let (mut runtime, store) = mounted(doc.clone());
    for recipe in ["", "bad"] {
        let action = SettingAction::RemoveRecipeProductivity {
            recipe: recipe.into(),
        };
        assert!(
            runtime
                .dispatch_in(
                    AppMessage::Settings {
                        project,
                        target: None,
                        action
                    },
                    Some(&store),
                    None
                )
                .unwrap()
                .changed
        );
    }
    assert!(
        runtime
            .setting::<fields::RecipeProductivity>(project, None)
            .unwrap()
            .is_empty()
    );
    runtime.undo().unwrap();
    runtime.undo().unwrap();
    assert_eq!(runtime.export_project(project).unwrap(), doc.projects[0]);
}

fn mounted(
    document: metatorio_factorio_project::AppDocument,
) -> (
    metatorio_factorio_project::RuntimeState,
    metatorio_data::store::PrototypeStore,
) {
    use metatorio_data::store::PrototypeStore;
    let store = PrototypeStore::load(&json!({
        "quality":{"normal":{"level":0}},
        "assembling-machine":{"press":{"crafting_categories":["crafting"],"crafting_speed":1.0}},
        "module":{"speed":{"category":"speed","tier":1,"effect":{"speed":0.5}}},
        "technology":{"current":{"enabled":true}}
    }))
    .unwrap();
    (
        metatorio_factorio_project::RuntimeState::new(document).unwrap(),
        store,
    )
}

#[test]
fn mounted_cleanup_matches_the_visible_key_even_after_a_mod_or_quality_disappears() {
    use metatorio_core::IdWithQuality;
    use metatorio_factorio_model::{FactoryId, ProjectId};
    use metatorio_factorio_project::{
        AppMessage, InfiniteTechLevel, PlanningAction::*, RecipeProductivity, SettingAction::*,
    };
    let project = ProjectId(1);
    let machine = IdWithQuality::new("press", "lost");
    let module = IdWithQuality::new("speed", "lost");
    let factory = FactoryId(2);
    let universe = FactoryId(3);
    for target in [None, Some(factory), Some(universe)] {
        let (mut r, store) = mounted(serde_json::from_value(json!({"projects":[{
            "id":1, "context_id":"replacement", "factories":[{"id":2}], "universes":[{"id":3}],
            "settings":{
                "infinite_levels":[{"tech":"old-tech","level":3}],
                "recipe_productivity":[{"recipe":"old-recipe","productivity":0.5}]
            },
            "planning":{
                "machine_preferences":[machine,{"id":"press","quality":"normal"}],
                "enumerate_modules":[module,{"id":"speed","quality":"normal"},{"id":"old","quality":"normal"}]
            }
        }]})).unwrap());
        let edit = |action| AppMessage::Settings {
            project,
            target,
            action,
        };
        let remove_module = |id, quality| {
            Planning(RemoveEnumeratedModule {
                module: IdWithQuality::new(id, quality),
            })
        };
        let before = r.read_snapshot();
        for action in [
            RemoveRecipeProductivity {
                recipe: "old-recpe".into(),
            },
            RemoveInfiniteTechLevel {
                tech: "old-tec".into(),
            },
            Planning(RemoveMachinePreference {
                machine: IdWithQuality::new("press", "lost-typo"),
            }),
            remove_module("speed", "lost-typo"),
            remove_module("old", "lost"),
            SetRecipeProductivity {
                productivity: RecipeProductivity {
                    recipe: "old-recipe".into(),
                    productivity: 0.9,
                },
            },
            SetInfiniteTechLevel {
                level: InfiniteTechLevel {
                    tech: "old-tech".into(),
                    level: 9,
                },
            },
            Planning(AddMachinePreference {
                machine: machine.clone(),
            }),
            Planning(ReorderMachinePreference {
                machine: machine.clone(),
                position: 1,
            }),
            Planning(AddEnumeratedModule {
                module: module.clone(),
            }),
        ] {
            assert!(r.dispatch_in(edit(action), Some(&store), None).is_err());
            assert!(before.is_current(&r));
        }
        // The current catalog knows this name, so removal is idempotent.
        assert!(
            !r.dispatch_in(
                edit(RemoveInfiniteTechLevel {
                    tech: "current".into()
                }),
                Some(&store),
                None
            )
            .unwrap()
            .changed
        );
        assert!(before.is_current(&r));

        let removals = [
            RemoveRecipeProductivity {
                recipe: "old-recipe".into(),
            },
            RemoveInfiniteTechLevel {
                tech: "old-tech".into(),
            },
            Planning(RemoveMachinePreference {
                machine: machine.clone(),
            }),
            remove_module("speed", "lost"),
            // This second removal must see the detached list.
            remove_module("old", "normal"),
        ];
        for action in &removals {
            assert!(
                r.dispatch_in(edit(action.clone()), Some(&store), None)
                    .unwrap()
                    .changed
            );
            let after = r.read_snapshot();
            // The old key is now absent, even if the parent still contains it.
            assert!(
                r.dispatch_in(edit(action.clone()), Some(&store), None)
                    .is_err()
            );
            assert!(after.is_current(&r));
        }
        for view in [None, Some(factory), Some(universe)] {
            let repaired = target.is_none() || target == view;
            let state = &r;
            assert_eq!(
                state
                    .setting::<fields::RecipeProductivity>(project, view)
                    .unwrap()
                    .is_empty(),
                repaired
            );
            assert_eq!(
                state
                    .setting::<fields::InfiniteLevels>(project, view)
                    .unwrap()
                    .is_empty(),
                repaired
            );
            let machines = state
                .setting::<fields::MachinePreferences>(project, view)
                .unwrap();
            let modules = state
                .setting::<fields::EnumerateModules>(project, view)
                .unwrap();
            if repaired {
                assert_eq!(machines, &[IdWithQuality::new("press", "normal")]);
                assert_eq!(modules, &[IdWithQuality::new("speed", "normal")]);
            } else {
                assert_eq!(machines[0], machine);
                assert_eq!(modules[0], module);
                assert_eq!(modules.len(), 3);
            }
        }
        for _ in &removals {
            r.undo().unwrap();
        }
        for child in [factory, universe] {
            assert_eq!(
                r.read_scope(project, child).unwrap().local_fields().count(),
                0
            );
        }
        assert_eq!(
            r.setting::<fields::EnumerateModules>(project, target)
                .unwrap()
                .len(),
            3
        );
        assert!(
            r.dispatch_in(
                edit(remove_module("speed", "lost-typo")),
                Some(&store),
                None
            )
            .is_err()
        );
        for _ in &removals {
            r.redo().unwrap();
        }
        assert_eq!(
            r.setting::<fields::EnumerateModules>(project, target)
                .unwrap(),
            &[IdWithQuality::new("speed", "normal")]
        );
    }
}
