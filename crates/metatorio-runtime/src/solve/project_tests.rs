use metatorio_data::store::PrototypeStore;
use metatorio_factorio_project::{AppMessage, ApplicationAction, ProjectAction};
#[test]
fn new_factories_use_their_project_catalog_for_the_starting_planet() {
    let mut runtime = crate::Runtime::new();
    for name in ["vulcanus", "nauvis"] {
        let store = PrototypeStore::load(&serde_json::json!({"planet":{(name):{}}})).unwrap();
        runtime.install_context(name.into(), store).unwrap();
    }
    runtime.set_active_context(Some("vulcanus".into()));
    let create = || AppMessage::Application(ApplicationAction::NewProject { name: "p".into() });
    let remote = runtime.dispatch(create()).unwrap().created.projects[0];
    runtime.set_active_context(Some("nauvis".into()));
    let home = runtime.dispatch(create()).unwrap().created.projects[0];
    let draft = runtime
        .new_project_task("vulcanus")
        .unwrap()
        .build("draft".into(), "first".into(), |_, _| vec![])
        .unwrap()
        .publish(&mut runtime)
        .unwrap()
        .created
        .projects[0];
    for (project, expected) in [(remote, None), (home, Some("nauvis")), (draft, None)] {
        runtime
            .dispatch(AppMessage::Project {
                project,
                action: ProjectAction::AddFactory {
                    name: "second".into(),
                },
            })
            .unwrap();
        let owner = runtime
            .state()
            .project_rows()
            .find(|p| p.id() == project)
            .unwrap();
        assert_eq!(
            owner
                .factories()
                .map(|(_, f)| f.factory_environment().planet.as_deref())
                .collect::<Vec<_>>(),
            [expected, expected]
        );
    }
}

#[test]
fn new_project_pins_active_context() {
    let mut runtime = crate::Runtime::new();
    runtime.set_active_context(Some("ctx-x".to_string()));
    runtime
        .dispatch(AppMessage::Application(ApplicationAction::NewProject {
            name: "p".to_string(),
        }))
        .unwrap();
    runtime.set_active_context(None);
    let project = runtime.state().project_rows().next().unwrap();
    assert_eq!(
        project.context_id(),
        Some("ctx-x"),
        "新建项目应固定到当前上下文"
    );
}

#[cfg(feature = "highs")]
use metatorio_core::BeaconConfig;
#[cfg(feature = "highs")]
use metatorio_factorio_project::{
    AutoBeaconPlan,
    beacon_strategy::{BeaconLayoutStrategy, BeaconRow},
};
#[cfg(feature = "highs")]
#[test]
fn physical_dimensions_drive_cost_and_layout_without_guessing_from_names() {
    use metatorio_core::{LocalActivity, RecipeMechanic, expand::instance_cost};
    let store = PrototypeStore::load(&serde_json::json!({
        "assembling-machine": {
            "press": {"tile_width": 2, "tile_height": 6,
                "collision_box": [[-1.2,-1.2],[1.2,1.2]]},
            "oil-refinery": {"crafting_speed": 1, "allowed_effects":["speed"]}
        },
        "beacon": {"tower": {"tile_width": 3, "tile_height": 3, "supply_area_distance": 3}}
    }))
    .unwrap();
    let cost = |name: &str| {
        instance_cost(
            &store,
            &LocalActivity::recipe(RecipeMechanic {
                machine: name.into(),
                ..Default::default()
            }),
        )
    };
    let mut manual = AutoBeaconPlan::default();
    manual.module_config.beacons.push(BeaconConfig {
        beacon: "tower".into(),
        ..Default::default()
    });
    let auto = AutoBeaconPlan {
        strategy: BeaconLayoutStrategy::SparseBeaconsDenseMachines,
        ..manual.clone()
    };
    // The collision box alone would imply 3×3, not the explicit 2×6.
    assert_eq!(cost("press"), 12.);
    let row = BeaconRow::for_recipe(&store, "press", &"tower".into(), None).unwrap();
    let layout = row.automatic(auto.strategy).unwrap();
    assert_eq!(
        (layout.machine_pitch, layout.count, layout.share),
        (6, 1, 3.)
    );

    // A stock name with no dimensions is still an unknown footprint.
    assert_eq!(cost("oil-refinery"), 16.);
    let (variants, missing_layout) = metatorio_factorio_candidates::beacon_variants(
        &store,
        &[&auto, &manual],
        "oil-refinery",
        None,
        true,
    );
    assert!(missing_layout);
    assert_eq!(variants, [vec![], manual.module_config.beacons]);
}

#[test]
fn prepared_project_checks_setting_type_identity() {
    use metatorio_factorio_project::settings::{Definition, SettingField, fields};
    // A foreign registry may reuse a built-in key and even its payload.
    struct Other;
    impl SettingField for Other {
        type Value = bool;
        const DEFINITION: Definition<bool> = fields::AllAccessible::DEFINITION;
    }
    let mut host = crate::Runtime::new();
    host.install_context(
        "game".into(),
        metatorio_data::store::PrototypeStore::load(&serde_json::json!({})).unwrap(),
    )
    .unwrap();
    let invalid = host.new_project_task("game").unwrap().build(
        "name".into(),
        "factory".into(),
        |project, f| {
            vec![AppMessage::Settings {
                project,
                target: Some(f),
                action: metatorio_factorio_project::SettingAction::replace::<Other>(true),
            }]
        },
    );
    assert!(invalid.is_err());
}
