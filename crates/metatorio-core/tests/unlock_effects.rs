use metatorio_core::{AccessibilityOptions, Accessible, compute_accessibility, milestone_order};
use metatorio_data::store::PrototypeStore;
use serde_json::json;

fn fixture() -> PrototypeStore {
    PrototypeStore::load(&json!({
        "planet": {"nauvis": {}, "same": {}, "orphan": {}, "either": {}},
        "space-location": {"deep": {}},
        "quality": {"normal": {"level":0}, "same": {"level":1}},
        "recipe": {"same": {"enabled":false}, "deep": {"enabled":false}},
        "technology": {
            "arbitrary-expedition": {"effects":[{"type":"unlock-space-location","space_location":"same"}]},
            "planet-discovery-orphan": {},
            "recipe-unlock": {"effects":[{"type":"unlock-recipe","recipe":"same"}]},
            "quality-unlock": {"effects":[{"type":"unlock-quality","quality":"same"}]},
            "expedition-a": {"effects":[{"type":"unlock-space-location","space_location":"either"}]},
            "expedition-b": {"effects":[{"type":"unlock-space-location","space_location":"either"}]},
            "deep-expedition": {"effects":[{"type":"unlock-space-location","space_location":"deep"}]}
        }
    })).unwrap()
}

#[test]
fn authored_grades_without_unlock_metadata_still_respect_explicit_locks() {
    let store = PrototypeStore::load(&json!({
        "quality": {
            "normal": {"level":0, "next":"ungated"},
            "ungated": {"level":1, "next":"gated"},
            "gated": {"level":2}
        },
        "technology": {"permit":{"effects":[{"type":"unlock-quality","quality":"gated"}]}}
    }))
    .unwrap();
    let mut options = AccessibilityOptions::default();
    let grades = compute_accessibility(&store, &options);
    assert!(grades.allows_preferred_quality("normal"));
    assert!(grades.allows_preferred_quality("gated"));
    assert!(grades.allows_preferred_quality("ungated"));
    assert!(!grades.allows_preferred_quality("unknown"));
    assert!(!grades.is_accessible(&Accessible::quality("ungated".into())));

    options
        .forced_inaccessible
        .insert(Accessible::technology("permit".into()));
    let locked = compute_accessibility(&store, &options);
    assert!(!locked.allows_preferred_quality("gated"));
    assert!(locked.allows_preferred_quality("ungated"));
    options
        .forced_inaccessible
        .insert(Accessible::quality("ungated".into()));
    assert!(!compute_accessibility(&store, &options).allows_preferred_quality("ungated"));
}

#[test]
fn location_unlocks_follow_effects_and_milestones_not_technology_names() {
    let store = fixture();
    let result = compute_accessibility(&store, &AccessibilityOptions::default());
    assert!(result.is_accessible(&Accessible::planet("same".into())));
    assert!(result.is_accessible(&Accessible::space("deep".into())));
    assert!(!result.is_accessible(&Accessible::planet("orphan".into())));
    let options = AccessibilityOptions {
        forced_inaccessible: [Accessible::technology("arbitrary-expedition".into())]
            .into_iter()
            .collect(),
        ..Default::default()
    };
    let result = compute_accessibility(&store, &options);
    assert!(!result.is_accessible(&Accessible::planet("same".into())));
    assert!(result.is_accessible(&Accessible::recipe("same".into())));
    assert!(result.is_accessible(&Accessible::quality("same".into())));
    // A space-location unlock cannot unlock an unrelated recipe with that name.
    assert!(!result.is_accessible(&Accessible::recipe("deep".into())));
    let nodes = vec![
        Accessible::planet("same".into()),
        Accessible::technology("arbitrary-expedition".into()),
    ];
    assert_eq!(
        milestone_order(&store, &nodes),
        vec![nodes[1].clone(), nodes[0].clone()]
    );
}

#[test]
fn alternative_unlocks_are_or_dependencies_and_kinds_are_isolated() {
    let store = fixture();
    let mut options = AccessibilityOptions {
        forced_inaccessible: ["expedition-a", "recipe-unlock", "quality-unlock"]
            .map(|name| Accessible::technology(name.into()))
            .into_iter()
            .collect(),
        ..Default::default()
    };
    let result = compute_accessibility(&store, &options);
    assert!(result.is_accessible(&Accessible::planet("either".into())));
    assert!(result.is_accessible(&Accessible::planet("same".into())));
    assert!(!result.is_accessible(&Accessible::recipe("same".into())));
    assert!(!result.is_accessible(&Accessible::quality("same".into())));
    options
        .forced_inaccessible
        .insert(Accessible::technology("expedition-b".into()));
    assert!(
        !compute_accessibility(&store, &options)
            .is_accessible(&Accessible::planet("either".into()))
    );
}

#[test]
fn explicit_nauvis_unlock_takes_precedence_over_default_start() {
    let store = PrototypeStore::load(&json!({
        "planet":{"nauvis":{}},
        "technology":{"modded-start":{"effects":[{"type":"unlock-space-location","space_location":"nauvis"}]}}
    })).unwrap();
    let options = AccessibilityOptions {
        forced_inaccessible: [Accessible::technology("modded-start".into())]
            .into_iter()
            .collect(),
        ..Default::default()
    };
    assert!(
        !compute_accessibility(&store, &options)
            .is_accessible(&Accessible::planet("nauvis".into()))
    );
}

#[test]
fn vanilla_planet_tech_can_be_renamed_without_changing_accessibility() {
    let mut dump: serde_json::Value = serde_json::from_slice(
        &std::fs::read(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../assets/data-raw-dump.json"
        ))
        .unwrap(),
    )
    .unwrap();
    let before = PrototypeStore::load(&dump).unwrap();
    let original = compute_accessibility(&before, &AccessibilityOptions::default());
    let renamed = "arbitrary-mod-expedition";
    let tech = dump["technology"]
        .as_object_mut()
        .unwrap()
        .remove("planet-discovery-vulcanus")
        .unwrap();
    dump["technology"][renamed] = tech;
    dump["technology"][renamed]["name"] = json!(renamed);
    for tech in dump["technology"].as_object_mut().unwrap().values_mut() {
        if let Some(prerequisites) = tech
            .get_mut("prerequisites")
            .and_then(serde_json::Value::as_array_mut)
        {
            for prerequisite in prerequisites {
                if prerequisite == "planet-discovery-vulcanus" {
                    *prerequisite = json!(renamed);
                }
            }
        }
    }
    let store = PrototypeStore::load(&dump).unwrap();
    let result = compute_accessibility(&store, &AccessibilityOptions::default());
    let planet = Accessible::planet("vulcanus".into());
    assert!(original.is_accessible(&planet));
    assert!(result.is_accessible(&planet));
    let locked = AccessibilityOptions {
        forced_inaccessible: [Accessible::technology(renamed.into())]
            .into_iter()
            .collect(),
        ..Default::default()
    };
    assert!(!compute_accessibility(&store, &locked).is_accessible(&planet));
}
