//! The force is a complete snapshot. A picked option is not a license
//! to fabricate another recipe, machine item, or normal module.
use metatorio_data::{
    ItemComponent,
    profile::*,
    store::{PrototypeGroup, PrototypeStore},
};
use serde_json::{Value, json};

fn base() -> Value {
    json!({
        "recipe":{"basic":{"enabled":false},"alt":{},"other":{},"extra":{"enabled":false}},
        "assembling-machine":{
            "maker":{"crafting_speed":1},"changed":{"crafting_speed":3,"placeable_by":{"item":"maker","count":1}}
        },
        "item":{"maker":{"place_result":"maker"}},
        "beacon":{"tower":{"hidden":true,"module_slots":1,"distribution_effectivity":1,
            "energy_source":{"type":"void"},"allowed_effects":["speed"],"allowed_module_categories":["boost"]}},
        "module":{"virtual":{"hidden":true,"category":"boost","effect":{"speed":3.6000000000000005}}}
    })
}

#[test]
fn effective_non_receivers_follow_the_force_through_reload() {
    let mut data = base();
    data["mining-drill"]["sealed"] = json!({"mining_speed":1,
        "effect_receiver":{"base_effect":{"speed":0.5}}});
    let raw = serde_json::to_vec(&data).unwrap();
    let mut doc = rules(&raw);
    doc["selections"][0]["disable_beacons"] = json!(["sealed", "maker"]);
    let mut effective: Value =
        serde_json::from_slice(&materialize(&raw, &doc.to_string()).unwrap()).unwrap();
    let receiver = &effective["mining-drill"]["sealed"]["effect_receiver"];
    assert_eq!(receiver["base_effect"]["speed"], 0.5);
    assert_eq!(receiver["uses_beacon_effects"], false);
    assert_eq!(
        effective[KEY]["archive"]["assembling-machine"]["maker"]["effect_receiver"]["uses_beacon_effects"],
        false
    );
    effective["mining-drill"]["sealed"]["effect_receiver"]["uses_beacon_effects"] = true.into();
    assert!(PrototypeStore::load(&effective).is_err());
    for invalid in [
        json!(["sealed", "sealed"]),
        json!(["unknown"]),
        json!(["changed"]),
    ] {
        doc["selections"][0]["disable_beacons"] = invalid;
        assert!(materialize(&raw, &doc.to_string()).is_err());
    }
}

#[test]
fn reserved_items_cannot_leak_into_active_flows_and_private_transmitters_must_fit() {
    let test = |data: Value| {
        let raw = serde_json::to_vec(&data).unwrap();
        materialize(&raw, &rules(&raw).to_string())
    };
    for side in ["ingredients", "results"] {
        let mut data = base();
        data["recipe"]["basic"][side] = json!([{"type":"item","name":"virtual","amount":1}]);
        assert!(test(data.clone()).unwrap_err().contains("virtual"));
        data["recipe"]["basic"][side][0]["type"] = json!("fluid");
        test(data).unwrap();
    }
    let mut data = base();
    data["assembling-machine"]["changed"]["collision_box"] = json!([[-1, -1], [1, 1]]);
    data["beacon"]["tower"]["collision_box"] = json!([[0, 0], [0, 0]]);
    data["beacon"]["tower"]["supply_area_distance"] = json!(1);
    test(data.clone()).unwrap();
    data["beacon"]["tower"]["supply_area_distance"] = json!(2);
    assert!(test(data).unwrap_err().contains("单机"));
}

#[test]
fn channels_are_scoped_to_one_policy_and_use_actual_coverage_not_amortized_share() {
    let mut data = base();
    for name in ["a", "b", "c"] {
        data["beacon"][name] = json!({"module_slots":1});
    }
    let raw = serde_json::to_vec(&data).unwrap();
    let mut doc = rules(&raw);
    doc["selections"][0]["beacon_channels"] =
        json!({"channels":{"a":["y","x"],"b":["y"]},"exempt":["maker","changed"]});
    doc["selections"][1]["beacon_channels"] = json!({"channels":{"c":["x"]}});
    let p = prepare(&raw, &doc.to_string()).unwrap();
    let policy = p.store.restrictions().unwrap();
    assert!(policy.has_beacon_channels() && policy.has_channel_beacon("a"));
    let check = |who, items| policy.check_beacon_channels(who, items);
    check("regular", [("a", 1), ("c", 1)]).unwrap();
    check("regular", [("a", 1), ("b", 0)]).unwrap();
    check("changed", [("a", 2), ("b", 1)]).unwrap();
    assert!(p.store.entity("maker").is_none());
    check("maker", [("a", 2), ("b", 1)]).unwrap();
    assert!(
        check("regular", [("a", 1), ("b", 1)])
            .unwrap_err()
            .contains("y")
    );
    assert!(check("regular", [("a", 2), ("b", 0)]).is_err());
    assert!(check("changed", [("a", 2), ("c", 2)]).is_err());
    for invalid in [
        json!({"channels":{}}),
        json!({"channels":{"tower":["x"]}}),
        json!({"channels":{"a":[]}}),
        json!({"channels":{"a":["x","x"]}}),
        json!({"channels":{"a":["x"]},"exempt":["typo"]}),
        json!({"channels":{"missing":["x"]}}),
    ] {
        doc["selections"][0]["beacon_channels"] = invalid;
        assert!(materialize(&raw, &doc.to_string()).is_err());
    }
}

fn rules(raw: &[u8]) -> Value {
    json!({"version":2,"base_context":context_id(raw),"force":"east","save":"a","revision":"tick 2",
    "selections":[{"source":"switch","choice":"none",
        "recipe_substitutions":[{"from":"alt","to":"basic"}],
        "disabled_recipes":["other"],"enabled_recipes":["extra"]},
        {"source":"equipment","choice":"fast",
        "machine_replacements":[{"from":"maker","to":"changed"}],
        "reserved_beacons":["tower"],"reserved_modules":["virtual"],
        "scripted_beacons":[{"machine":"changed","beacon":"tower","module":"virtual","observed":{"speed":3.6}}]
    }]})
}

#[test]
fn unlock_is_independent_of_substitution_and_placement_survives_reopen() {
    let raw = serde_json::to_vec(&base()).unwrap();
    let mut doc = rules(&raw);
    let p = prepare(&raw, &doc.to_string()).unwrap();
    doc["selections"].as_array_mut().unwrap().reverse();
    assert_eq!(p.raw, materialize(&raw, &doc.to_string()).unwrap());
    let dump: Value = serde_json::from_slice(&p.raw).unwrap();
    assert_eq!(
        dump["recipe"],
        json!({"basic":{"enabled":false},"extra":{"enabled":true}})
    );
    let fresh = PrototypeStore::load(&dump).unwrap();
    for s in [&p.store, &fresh] {
        assert!(
            s.recipe_retired("other") && s.recipe_retired("alt") && !s.recipe_retired("unknown")
        );
        assert!(
            s.entity("maker").is_none()
                && s.entity("tower").is_none()
                && s.item("virtual").is_none()
        );
        assert_eq!(
            s.item("maker")
                .unwrap()
                .component::<ItemComponent>()
                .unwrap()
                .place_result,
            "changed"
        );
        assert_eq!(
            s.replacement(PrototypeGroup::Entity, "maker").unwrap(),
            "changed"
        );
        assert_eq!(s.scripted_beacon_effect("changed").unwrap().speed, 3.6);
        assert!(s.get(PrototypeGroup::Recipe, "other").is_none());
        assert_eq!(s.profile_id(), p.store.profile_id());
    }
}

#[test]
fn validate_before_publish_and_again_on_load() {
    let raw = serde_json::to_vec(&base()).unwrap();
    let doc = rules(&raw);
    for (path, bad) in [
        ("/version", json!(1)),
        ("/selections/0/disabled_recipes", json!(["alt"])),
        ("/selections/0/disabled_recipes", json!(["basic"])),
        ("/selections/0/disabled_recipes", json!(["extra"])),
        ("/selections/0/enabled_recipes", json!(["alt"])),
        ("/selections/0/recipe_substitutions/0/to", json!("missing")),
        (
            "/selections/1/machine_replacements",
            json!([{"from":"maker","to":"changed"},{"from":"changed","to":"maker"}]),
        ),
        (
            "/selections/1/scripted_beacons/0/observed/speed",
            json!(3.59),
        ),
        ("/selections/1/scripted_beacons/0/machine", json!("maker")),
        ("/selections/1/reserved_modules", json!([])),
        ("/selections/1/reserved_beacons", json!(["tower", "tower"])),
    ] {
        let mut altered = doc.clone();
        *altered.pointer_mut(path).unwrap() = bad;
        assert!(prepare(&raw, &altered.to_string()).is_err(), "{path}");
    }
    let dump: Value =
        serde_json::from_slice(&materialize(&raw, &doc.to_string()).unwrap()).unwrap();
    for (path, bad) in [
        ("/item/maker/place_result", json!("maker")),
        ("/recipe/extra/enabled", json!(false)),
        (
            "/__metatorio_profile/archive/beacon/tower/distribution_effectivity",
            json!(0.5),
        ),
        (
            "/__metatorio_profile/archive/beacon/tower/energy_source/type",
            json!("electric"),
        ),
        (
            "/__metatorio_profile/archive/module/virtual/hidden",
            json!(false),
        ),
        (
            "/__metatorio_profile/archive/module/virtual/category",
            json!("other"),
        ),
        (
            "/__metatorio_profile/archive/module/virtual/effect/speed",
            json!(3.5),
        ),
        ("/__metatorio_profile/retired", json!({})),
    ] {
        let mut v = dump.clone();
        *v.pointer_mut(path).unwrap() = bad;
        assert!(PrototypeStore::load(&v).is_err(), "{path}");
    }
    for (kind, id) in [
        ("item", "virtual"),
        ("recipe", "other"),
        ("furnace", "maker"),
        ("assembling-machine", "tower"),
    ] {
        let mut v = dump.clone();
        v[kind][id] = json!({});
        assert!(PrototypeStore::load(&v).is_err(), "{kind}/{id}");
    }
}
