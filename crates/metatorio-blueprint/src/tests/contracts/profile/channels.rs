use super::*;
use crate::{
    Blueprint, schema::BlueprintEntity, verify_blueprint_with_prototypes, verify_generated,
};
use metatorio_core::mechanic::BeaconConfig;

fn projection() -> Value {
    let mut base = base_dump();
    for name in ["exempt", "isolated"] {
        let mut machine = base["assembling-machine"]["press"].clone();
        machine["name"] = name.into();
        machine["effect_receiver"]["uses_beacon_effects"] = (name != "isolated").into();
        base["assembling-machine"][name] = machine;
    }
    base["mining-drill"]["drill"] = json!({
        "name":"drill", "collision_box":[[-1.2,-1.2],[1.2,1.2]]
    });
    base["quality"]["rare"] = json!({
        "name":"rare", "level":2, "beacon_supply_area_distance_bonus":0.25
    });
    for name in ["wide", "close", "other", "long"] {
        let h = if name == "wide" { 2.05 } else { 1.05 };
        base["beacon"][name] = json!({
            "name":name, "collision_box":[[-h,-h],[h,h]],
            "supply_area_distance": if name == "long" {64} else {1},
            "quality_affects_supply_area_distance": name != "wide",
            "module_slots":2, "distribution_effectivity":1, "energy_source":{"type":"void"}
        });
    }
    let raw = serde_json::to_vec(&base).unwrap();
    let rules = json!({
        "version":2, "base_context":context_id(&raw),"save":"fixture","force":"player","revision":"1",
        "selections":[{"source":"demo","choice":"waves","beacon_channels":{
            "channels":{"wide":["A","B"], "close":["A","C"], "other":["D","E"], "long":["B","E"]},
            "exempt":["exempt"]
        }}]
    });
    serde_json::from_slice(&materialize(&raw, &rules.to_string()).unwrap()).unwrap()
}

#[test]
fn a_field_is_limited_per_receiver_before_sparse_extraction_and_when_borrowed() {
    let effective = projection();
    let store = PrototypeStore::load(&effective).unwrap();
    let ports = FluidPortRegistry::from_raw_dump(&effective);
    assert_eq!(ports.receiver_limit_for("press", "wide"), Some(1));
    assert_eq!(ports.receiver_limit_for("exempt", "wide"), None);
    assert_eq!(ports.receiver_limit_for("press", "unrelated"), None);
    let (mut doc, status) = solved(&[("basic", "press", 1.), ("basic", "press", 0.)]);
    let Mechanic::Recipe(row) = &mut doc.mechanics[1].mechanic else {
        unreachable!()
    };
    row.module_config.beacons.push(BeaconConfig {
        beacon: "wide".into(),
        count: 2,
        share: 2.,
        ..Default::default()
    });
    let options = LayoutOptions::default();
    let game = GameState::default();
    let check =
        |doc: &FactoryDocument| production_plan(doc, &status, &store, &ports, &game, &options);
    let err = check(&doc).unwrap_err().to_string();
    assert!(err.contains("#2") && err.contains("wide"), "{err}");
    doc.mechanics[1].enabled = false;
    check(&doc).unwrap();
}

#[test]
fn imported_empty_towers_conflict_only_on_receivers_sharing_a_channel() {
    let ports = FluidPortRegistry::from_raw_dump(&projection());
    let options = LayoutOptions::default();
    // The two receivers share a 5x5 tower. Only the second is also
    // reached by the unplanned 3x3 tower on the right.
    for (receiver, tower, conflict) in [
        ("press", "close", true),
        ("press", "other", false),
        ("drill", "close", true),
        ("exempt", "close", false),
        ("isolated", "close", false),
    ] {
        let mut bp = Blueprint::new("empty towers", None, vec![]);
        bp.entities = vec![
            BlueprintEntity::new(1, "press", 1.5, 1.5),
            BlueprintEntity::new(2, receiver, 9.5, 1.5),
            BlueprintEntity::new(3, "wide", 5.5, 1.5),
            BlueprintEntity::new(4, tower, 12.5, 1.5),
        ];
        let result = verify_blueprint_with_prototypes(&bp, &options, &ports);
        assert!(result.tile_collisions.is_empty(), "{result:?}");
        assert_eq!(
            result.beacon_count_mismatches.len(),
            usize::from(conflict),
            "{result:?}"
        );
        if conflict {
            let message = &result.beacon_count_mismatches[0];
            assert!(
                message.contains("#2") && message.contains("wide") && message.contains(tower),
                "{message}"
            );
        }
    }
}

#[test]
fn bare_checks_use_the_actual_tower_quality_and_capped_coverage() {
    let ports = FluidPortRegistry::from_raw_dump(&projection());
    let options = LayoutOptions::default();
    let check = |name: &str, x, quality: &str| {
        let mut bp = Blueprint::new("reach", None, vec![]);
        let mut right = BlueprintEntity::new(3, name, x, 1.5);
        right.quality = Some(quality.into());
        bp.entities = vec![
            BlueprintEntity::new(1, "press", 1.5, 1.5),
            BlueprintEntity::new(2, "wide", -2.5, 1.5),
            right,
        ];
        verify_blueprint_with_prototypes(&bp, &options, &ports).beacon_count_mismatches
    };
    // One full tile of clearance. Only a quality-enabled field can
    // extend beyond its base radius. The explicit bonus replaces level.
    assert!(check("close", 5.5, "normal").is_empty());
    assert_eq!(check("close", 5.5, "rare").len(), 1);
    assert!(check("close", 6.5, "rare").is_empty());
    assert!(check("wide", 6.5, "rare").is_empty());
    assert_eq!(check("long", 67.5, "rare").len(), 1);
    assert!(check("long", 68.5, "rare").is_empty());
    assert!(
        check("close", 5.5, "absent")
            .iter()
            .any(|m| m.contains("absent"))
    );
}

#[test]
fn the_plan_cannot_hide_an_added_tower_even_if_its_type_was_never_planned() {
    let effective = projection();
    let store = PrototypeStore::load(&effective).unwrap();
    let ports = FluidPortRegistry::from_raw_dump(&effective);
    let options = LayoutOptions::default();
    let (doc, status) = solved(&[("basic", "press", 1.)]);
    let mut generated = build_factory_blueprint(
        &doc,
        &status,
        &store,
        &ports,
        &GameState::default(),
        &options,
    )
    .unwrap();
    assert!(
        generated.verification.passed,
        "{:?}",
        generated.verification
    );
    let entities = &mut generated.blueprint.entities;
    let center = entities
        .iter()
        .find(|e| e.name == "press")
        .unwrap()
        .position;
    let next = entities.iter().map(|e| e.entity_number).max().unwrap() + 1;
    for (id, dx) in [(next, -48.), (next + 1, 48.)] {
        entities.push(BlueprintEntity::new(id, "long", center.x + dx, center.y));
    }
    let result = verify_generated(
        &generated.blueprint,
        &options,
        &generated.plan,
        &generated.layout_report,
        &store,
        &ports,
    );
    assert!(!result.passed);
    assert!(
        result
            .beacon_count_mismatches
            .iter()
            .any(|m| m.contains("press") && m.contains("long")),
        "{result:?}"
    );
}

#[test]
fn dormant_equipment_does_not_enter_blueprint_or_neighbour_exposure() {
    let mut base = base_dump();
    base["assembling-machine"]["press"]["effect_receiver"]["uses_module_effects"] = false.into();
    base["module"]["boost"] = json!({"category":"speed","tier":1,"effect":{"speed":0.5}});
    base["beacon"]["wide"] = json!({
        "name":"wide","collision_box":[[-2.2,-2.2],[2.2,2.2]],
        "supply_area_distance":3,"module_slots":2,"distribution_effectivity":1,
        "energy_source":{"type":"electric"},"energy_usage":"1MW"
    });
    let raw = serde_json::to_vec(&base).unwrap();
    let rules = json!({
        "version":2,"base_context":context_id(&raw),"save":"fixture","force":"player","revision":"1",
        "selections":[{"source":"demo","choice":"off","disable_beacons":["press"]}]
    });
    let effective =
        serde_json::from_slice(&materialize(&raw, &rules.to_string()).unwrap()).unwrap();
    let store = PrototypeStore::load(&effective).unwrap();
    let ports = FluidPortRegistry::from_raw_dump(&effective);
    let game = GameState::default();
    let mut options = LayoutOptions::default();
    let (mut doc, status) = solved(&[("basic", "press", 1.)]);
    let clean = production_plan(&doc, &status, &store, &ports, &game, &options).unwrap();
    let Mechanic::Recipe(row) = &mut doc.mechanics[0].mechanic else {
        unreachable!()
    };
    row.module_config.modules.push("boost".into());
    row.module_config.beacons = vec![
        BeaconConfig {
            beacon: "wide".into(),
            ..Default::default()
        };
        2
    ];
    let saved = doc.mechanics[0].mechanic.clone();
    for fixed in [false, true] {
        options.search.fixed_beacons = fixed;
        let extracted =
            crate::extract::unsplit_plan(&doc, &status, &store, &ports, &game, &options).unwrap();
        assert_eq!(extracted.plan.branches, clean.branches);
        assert!(extracted.exposures.iter().all(Option::is_none));
        assert!(extracted.curves.iter().all(Option::is_none));
    }
    let generated =
        build_factory_blueprint(&doc, &status, &store, &ports, &game, &options).unwrap();
    assert!(
        generated.verification.passed,
        "{:?}",
        generated.verification
    );
    assert!(
        generated
            .blueprint
            .entities
            .iter()
            .all(|e| e.name != "wide" && e.items.iter().all(|i| i.id.name != "boost"))
    );
    assert_eq!(doc.mechanics[0].mechanic, saved);
}
