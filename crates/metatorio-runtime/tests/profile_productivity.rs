//! A technology may contain duplicate bonuses under the two possible names
//! of a recipe. Only one name is live for this force.
use metatorio_data::profile::{context_id, prepare};
use metatorio_runtime::{
    AppMessage, FactoryId, ProjectId, Runtime, SettingAction, UniverseId,
    analysis::AnalysisScope::{Factory, Universe},
    productivity_view,
};
use serde_json::json;

#[test]
fn inferred_productivity_tracks_live_variants_but_saved_overrides_remain_removable() {
    // Py's microfilters grants both the original and its hidden TURD variant.
    // Filtering hidden modifiers would break the second choice; mapping both
    // to the selected recipe would grant the bonus twice.
    let raw = serde_json::to_vec(&json!({
        "recipe": {"spore":{}, "spore-turd":{}, "locked":{}},
        "technology":{"microfilters":{"effects":[
            {"type":"change-recipe-productivity","recipe":"spore","change":0.4},
            {"type":"change-recipe-productivity","recipe":"spore-turd","change":0.4,"hidden":true},
            {"type":"change-recipe-productivity","recipe":"locked","change":0.7}
        ]}}
    }))
    .unwrap();
    let project = ProjectId(1);
    for (active, old) in [("spore", "spore-turd"), ("spore-turd", "spore")] {
        let rules = json!({
            "version":2, "base_context":context_id(&raw), "save":"fixture", "force":"player", "revision":"1",
            "selections":[{"source":"demo","choice":active, "enabled_recipes":[active],
                "recipe_substitutions":[{"from":old, "to":active}], "disabled_recipes":["locked"]}]
        });
        let mut rt = Runtime::from_document(serde_json::from_value(json!({
            "projects":[{"id":project,"context_id":"effective",
                "settings":{"all_accessible":true,"recipe_productivity":[{"recipe":old,"productivity":2.0}]},
                "factories":[{"id":2}], "universes":[{"id":3}]
            }]
        })).unwrap()).unwrap();
        rt.install_context(
            "effective".into(),
            prepare(&raw, &rules.to_string()).unwrap().store,
        )
        .unwrap();
        let before = rt.project_productivity(project).unwrap();
        let historical = before.recipes.iter().find(|r| r.recipe == old).unwrap();
        assert_eq!(
            (historical.source.as_str(), historical.value),
            ("user", 2.0)
        );
        rt.dispatch(AppMessage::Settings {
            project,
            target: None,
            action: SettingAction::RemoveRecipeProductivity {
                recipe: old.to_owned(),
            },
        })
        .unwrap();

        for scope in [
            None,
            Some(Factory(FactoryId(2))),
            Some(Universe(UniverseId(3))),
        ] {
            let input = rt.settings_snapshot(project, scope).unwrap();
            let game = input.base_game_state();
            assert_eq!(
                game.recipe_productivity.len(),
                1,
                "{:?}",
                game.recipe_productivity
            );
            assert_eq!(game.recipe_productivity[active], 0.4);
            let view = productivity_view(&input);
            assert_eq!(view.recipes.len(), 1);
            let entry = &view.recipes[0];
            assert_eq!(
                (entry.recipe.as_str(), entry.source.as_str(), entry.value),
                (active, "auto", 0.4)
            );
        }

        // The force's active recipe is the same, but one local research
        // scenario disables its productivity tech. No access set travels
        // beside a stamped snapshot, even on a warm lookup.
        let local = Factory(FactoryId(2));
        for action in [
            SettingAction::AddMilestone {
                node: metatorio_core::Accessible::technology("microfilters".into()),
                unlocked: false,
            },
            SettingAction::replace::<metatorio_runtime::settings::fields::AllAccessible>(false),
        ] {
            rt.dispatch(AppMessage::Settings {
                project,
                target: Some(local),
                action,
            })
            .unwrap();
        }
        let home = rt.project_settings_snapshot(project).unwrap();
        let limited = rt.settings_snapshot(project, Some(local)).unwrap();
        assert_eq!(limited.revision, home.revision);
        assert_eq!(limited.context_generation, home.context_generation);
        assert_eq!(home.base_game_state().recipe_productivity[active], 0.4);
        assert!(limited.base_game_state().recipe_productivity.is_empty());
        assert!(productivity_view(&limited).recipes.is_empty());
        assert!(rt.cache_accessibility_if_current(&limited));
        assert!(rt.cache_accessibility_if_current(&home));
        let held = rt.settings_snapshot(project, Some(local)).unwrap();
        assert!(held.has_cached_accessibility());
        assert!(productivity_view(&held).recipes.is_empty());
        assert_eq!(
            rt.project_productivity(project).unwrap().recipes[0].value,
            0.4
        );
    }
}
