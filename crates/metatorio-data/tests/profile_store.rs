//! A force's chosen recipes affect production, not the game's rocket cargo
//! weights. Keep a control with the old recipe physically deleted as well.
use metatorio_data::{
    RecipeComponent,
    profile::{context_id, materialize},
    store::{PrototypeGroup, PrototypeStore},
};
use serde_json::{Value, json};

fn base() -> Value {
    json!({
        "item": {
            "widget": {"type":"item", "name":"widget", "stack_size":100, "ingredient_to_weight_coefficient":0.5},
            "pack": {"type":"item", "name":"pack", "stack_size":100, "ingredient_to_weight_coefficient":0.5}
        },
        "fluid": {
            "steam": {"type":"fluid", "name":"steam", "default_temperature":15, "max_temperature":500}
        },
        "recipe": {
            "widget": {
                "type":"recipe", "name":"widget", "allow_productivity":true,
                "ingredients":[{"type":"fluid", "name":"steam", "amount":10, "temperature":165}],
                "results":[
                    {"type":"item", "name":"widget", "amount":1, "probability":0.5},
                    {"type":"fluid", "name":"steam", "amount":1, "temperature":210}
                ]
            },
            "advanced": {
                "type":"recipe", "name":"advanced", "enabled":false, "allow_productivity":true,
                "ingredients":[{"type":"fluid", "name":"steam", "amount":2, "temperature":400}],
                "results":[{"type":"item", "name":"widget", "amount":1}]
            },
            "pack": {
                "type":"recipe", "name":"pack", "allow_productivity":true,
                "ingredients":[{"type":"item", "name":"widget", "amount":2}],
                "results":[{"type":"item", "name":"pack", "amount":1}]
            }
        }
    })
}

fn project(dump: &Value) -> Result<Value, String> {
    let raw = serde_json::to_vec(dump).unwrap();
    let rules = json!({
        "version":1, "base_context":context_id(&raw), "save":"fixture", "force":"player", "revision":"1",
        "selections":[{
            "source":"demo", "choice":"advanced",
            "recipe_replacements":[{"from":"widget", "to":"advanced"}]
        }]
    });
    let bytes = materialize(&raw, &rules.to_string())?;
    Ok(serde_json::from_slice(&bytes).unwrap())
}

#[test]
fn replacement_is_exclusive_but_preserves_direct_and_transitive_rocket_weights() {
    let mut raw = base();
    let original = PrototypeStore::load(&raw).unwrap();
    assert_eq!(original.recipe_replacement("widget"), None);
    let effective = PrototypeStore::load(&project(&raw).unwrap()).unwrap();
    assert_eq!(effective.recipe_replacement("widget"), Some("advanced"));
    assert_eq!(effective.recipe_replacement("advanced"), None);
    assert_eq!(effective.recipe_replacement("unknown"), None);

    raw["recipe"].as_object_mut().unwrap().remove("widget");
    raw["recipe"]["advanced"]["enabled"] = json!(true);
    let deleted = PrototypeStore::load(&raw).unwrap();
    for name in ["widget", "pack"] {
        // The original 2.0 probability is 1/2. The same-name recipe wins
        // before and after projection: 10 * 100 g / 0.5 * 0.5 = 1000 g.
        assert_eq!(original.item_weight(name).unwrap().weight, 1000.);
        assert_eq!(effective.item_weight(name).unwrap().weight, 1000.);
        assert_eq!(deleted.item_weight(name).unwrap().weight, 100.);
    }
    assert_eq!(
        effective.item_weight("widget").unwrap().recipe.as_deref(),
        Some("widget")
    );
    let recipes = PrototypeGroup::Recipe;
    assert!(effective.get(recipes, "widget").is_none());
    assert!(effective.item("widget").is_some());
    assert_eq!(effective.group(recipes).count(), 2);
    assert!(
        effective
            .get(recipes, "advanced")
            .unwrap()
            .component_required::<RecipeComponent>()
            .enabled
    );
    // Derived ports belong to this effective world, not the archived recipe
    // that is still consulted for rocket weights.
    assert_eq!(
        original
            .get(recipes, "widget")
            .unwrap()
            .recipe_inlets()
            .unwrap(),
        &[[165.into(); 2]]
    );
    let advanced = effective
        .get(recipes, "advanced")
        .unwrap()
        .recipe_inlets()
        .unwrap();
    assert_eq!(advanced, &[[400.into(); 2]]);
    assert!(
        effective
            .get(recipes, "pack")
            .unwrap()
            .recipe_inlets()
            .unwrap()
            .is_empty()
    );
    let shared = effective.clone();
    assert!(std::ptr::eq(
        advanced,
        shared
            .get(recipes, "advanced")
            .unwrap()
            .recipe_inlets()
            .unwrap()
    ));
    assert_eq!(effective.order_info(), deleted.order_info());
    assert_eq!(effective.reverse_order_info(), deleted.reverse_order_info());
    assert!(original.fluid_temperatures()["steam"].contains(&165.into()));
    assert!(original.fluid_temperatures()["steam"].contains(&210.into()));
    assert_eq!(
        effective.fluid_temperatures()["steam"],
        [15, 400, 500].map(metatorio_data::Temperature::from)
    );
}

#[test]
fn malformed_replaced_recipe_cannot_bypass_component_validation() {
    let mut raw = base();
    raw["recipe"]["widget"]["ingredients"] = json!("bad ingredients");
    let bad = PrototypeStore::load(&raw).unwrap_err();
    assert!(bad.to_string().contains("widget"));
    let error = project(&raw)
        .and_then(|dump| PrototypeStore::load(&dump).map_err(|e| e.to_string()))
        .unwrap_err();
    assert!(error.contains("widget"), "{error}");
}
