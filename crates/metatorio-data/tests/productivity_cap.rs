use metatorio_data::{
    RecipeComponent,
    store::{PrototypeGroup, PrototypeStore},
};
use serde_json::json;

#[test]
fn recipe_productivity_preserves_zero_default_and_exported_infinity() {
    let store = PrototypeStore::load(&json!({"recipe":{
        "missing": {},
        "zero": {"maximum_productivity":0},
        "fraction": {"maximum_productivity":0.25},
        "py": {"maximum_productivity":1000000},
        "unlimited": {"maximum_productivity":"inf"}
    }}))
    .unwrap();
    for (name, cap) in [
        ("missing", 3.),
        ("zero", 0.),
        ("fraction", 0.25),
        ("py", 1_000_000.),
        ("unlimited", f64::INFINITY),
    ] {
        let recipe = store
            .get(PrototypeGroup::Recipe, name)
            .unwrap()
            .component_required::<RecipeComponent>();
        assert_eq!(recipe.maximum_productivity, cap, "{name}");
    }
}

#[test]
fn invalid_productivity_cap_fails_the_store_instead_of_restoring_the_default() {
    for cap in [
        json!(-0.01),
        json!(-1),
        json!("-inf"),
        json!("0"),
        json!(null),
    ] {
        let error = PrototypeStore::load(&json!({"recipe":{
            "ok": {},
            "bad": {"enabled":false,"maximum_productivity":cap}
        }}))
        .unwrap_err();
        assert_eq!(error.succeeded, 1);
        assert_eq!(error.failures.len(), 1);
        let (kind, name, reason) = &error.failures[0];
        assert_eq!(kind, "recipe");
        assert_eq!(name, "bad");
        assert!(reason.contains("maximum_productivity"), "{reason}");
    }
}
