//! A projection is an absolute, order-independent snapshot. It cannot be
//! stacked, inferred from a different base or repaired by dropping a field.
use metatorio_data::{profile::*, store::PrototypeStore};
use serde_json::{Value, json};

const RAW: &[u8] = br#"{
  "recipe":{"a":{},"b":{"enabled":false},"c":{}},
  "assembling-machine":{"craft":{"effect_receiver":{
    "base_effect":{"speed":0.1,"productivity":0.125},"uses_module_effects":false}}},
  "resource":{"vein":{}}
}"#;

fn rules() -> Value {
    json!({
        "version":1, "base_context":context_id(RAW), "save":"save name",
        "force":"a", "revision":"42",
        "selections":[
            {"source":"one", "choice":"install", "recipe_replacements":[
                {"from":"c","to":"b"},{"from":"a","to":"b"}],
                "machine_base_effects":[{"machine":"craft","speed":0.25}]},
            {"source":"two", "choice":"enable",
                "machine_base_effects":[{"machine":"craft","consumption":-0.1}]}
        ]
    })
}

#[test]
fn independent_contributions_commute_and_preserve_unowned_data() {
    let mut p = rules();
    let first = prepare(RAW, &p.to_string()).unwrap();
    assert_eq!(first.store.recipe_replacement("a"), Some("b"));
    assert_eq!(first.store.recipe_replacement("c"), Some("b"));
    let id = first.store.profile_id().unwrap();
    p["selections"][0]["recipe_replacements"]
        .as_array_mut()
        .unwrap()
        .reverse();
    p["selections"].as_array_mut().unwrap().reverse();
    let second = materialize(
        RAW,
        &format!("\u{feff}{}", serde_json::to_string_pretty(&p).unwrap()),
    )
    .unwrap();
    assert_eq!(first.raw, second);
    let v: Value = serde_json::from_slice(&second).unwrap();
    assert_eq!(v["recipe"], json!({"b":{"enabled":true}}));
    assert_eq!(v[KEY]["retired"], json!({"a":{},"c":{}}));
    assert_eq!(
        v["assembling-machine"]["craft"]["effect_receiver"],
        json!({
            "base_effect":{"speed":0.25,"consumption":-0.1,"productivity":0.125},
            "uses_module_effects":false
        })
    );
    assert_eq!(provenance(&v).unwrap().unwrap(), first.profile);
    assert_eq!(read_projection(&v).unwrap().unwrap().id, id);
    assert_eq!(PrototypeStore::load(&v).unwrap().profile_id(), Some(id));
    p["force"] = json!("another");
    assert_ne!(
        prepare(RAW, &p.to_string()).unwrap().store.profile_id(),
        Some(id)
    );
    p["base_context"] = json!(context_id(&second));
    assert!(
        materialize(&second, &p.to_string())
            .unwrap_err()
            .contains("叠加")
    );
}

#[test]
fn fail_before_publishing_unknown_or_conflicting_contributions() {
    for (path, bad) in [
        ("/version", json!(2)),
        ("/force", json!("")),
        ("/base_context", json!("abc")),
        ("/base_context", json!("ffffffffffffffff")),
        ("/selections/1/source", json!("one")),
        ("/selections/0/recipe_replacements/0/from", json!("a")),
        ("/selections/0/recipe_replacements/0/to", json!("c")),
        ("/selections/0/recipe_replacements/0/to", json!("a")),
        ("/selections/0/recipe_replacements/0/to", json!("missing")),
        ("/selections/0/recipe_replacements/0/from", json!("missing")),
        (
            "/selections/0/machine_base_effects/0/machine",
            json!("vein"),
        ),
        ("/selections/0/machine_base_effects/0/speed", Value::Null),
        (
            "/selections/1/machine_base_effects/0",
            json!({"machine":"craft","speed":0.25}),
        ),
        (
            "/selections/1/machine_base_effects/0",
            json!({"machine":"craft","productivity":1}),
        ),
        (
            "/selections/1/machine_base_effects/0",
            json!({"machine":"craft"}),
        ),
        (
            "/selections/1",
            json!({"source":"test","choice":"enable","script":"unhandled"}),
        ),
    ] {
        let mut p = rules();
        *p.pointer_mut(path).unwrap() = bad.clone();
        assert!(materialize(RAW, &p.to_string()).is_err(), "{path} = {bad}");
    }
    let valid = rules().to_string();
    for invalid in [
        valid.replace("0.25", "1e-500"),
        valid.replace("0.25", "1e500"),
        valid.replace("0.25", "0.25, \"speed\": 1"),
    ] {
        assert_ne!(invalid, valid);
        assert!(materialize(RAW, &invalid).is_err());
    }
}

#[test]
fn aliases_are_legacy_only_and_reopening_checks_both_active_and_retired_tables() {
    assert!(check_binding(&context_id(RAW), RAW).is_ok());
    assert!(check_binding("old-demo", RAW).is_ok());
    assert!(check_binding(&context_id(RAW), b"{}").is_err());
    let bytes = materialize(RAW, &rules().to_string()).unwrap();
    let base: Value = serde_json::from_slice(&bytes).unwrap();
    for (path, bad) in [
        ("/recipe/b/enabled", json!(false)),
        ("/__metatorio_profile/retired", json!({})),
        (
            "/__metatorio_profile/rules/selections/0/source",
            json!("two"),
        ),
        (
            "/assembling-machine/craft/effect_receiver/base_effect/speed",
            json!(0.2),
        ),
    ] {
        let mut v = base.clone();
        *v.pointer_mut(path).unwrap() = bad;
        assert!(read_projection(&v).is_err(), "{path}");
        assert!(PrototypeStore::load(&v).is_err(), "{path}");
    }
    let mut v = base;
    v["recipe"]["a"] = json!({});
    assert!(PrototypeStore::load(&v).is_err());
}
