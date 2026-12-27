//! Commands are edits, not partial save documents. A reset is always explicit.
use metatorio_runtime::{
    AppMessage, ApplicationAction, FactoryAction, FactoryContextAction, ModuleAction,
    ProjectAction, UniverseAction,
};
use serde::de::DeserializeOwned;
use serde_json::{Value, json};

fn nullable<T: DeserializeOwned>(mut wire: Value, field: &str) {
    let payload = wire.as_object().unwrap().keys().next().unwrap().clone();
    assert!(serde_json::from_value::<T>(wire.clone()).is_ok(), "{wire}");
    wire[&payload][field] = Value::Null;
    assert!(serde_json::from_value::<T>(wire.clone()).is_ok(), "{wire}");
    let reset = wire[&payload].as_object_mut().unwrap();
    reset.remove(field).unwrap();
    assert!(serde_json::from_value::<T>(wire.clone()).is_err(), "{wire}");
    wire[&payload]["typo"] = Value::Null;
    wire[&payload][field] = Value::Null;
    assert!(serde_json::from_value::<T>(wire.clone()).is_err(), "{wire}");
}

#[test]
fn reset_requires_a_present_nullable_field() {
    nullable::<ApplicationAction>(json!({"set-active-context":{"context":"A"}}), "context");
    nullable::<ProjectAction>(json!({"set-context":{"context":"A"}}), "context");
    nullable::<ProjectAction>(json!({"set-quality-limit":{"quality":"rare"}}), "quality");
    nullable::<FactoryContextAction>(json!({"set-planet":{"planet":"nauvis"}}), "planet");
    nullable::<FactoryContextAction>(json!({"set-surface":{"surface":"orbit"}}), "surface");
    nullable::<ModuleAction>(
        json!({"set-module-slot":{"slot":0,"module":{"id":"speed-module","quality":"normal"}}}),
        "module",
    );
}

#[test]
fn misspelled_input_cannot_unpin_a_project_or_remove_a_module() {
    let bad = json!({"scope":"project","action":{
        "project":1,"action":{"set-context":{"context_id":"py-clone"}}
    }});
    assert!(serde_json::from_value::<AppMessage>(bad).is_err());
    let slot =
        json!({"set-module-slot":{"slot":0,"value":{"id":"speed-module","quality":"normal"}}});
    assert!(serde_json::from_value::<ModuleAction>(slot).is_err());
}

#[test]
fn inspection_scope_cannot_be_implicitly_widened_to_project_defaults() {
    let mut message = json!({"scope":"inspection","action":{
        "project":1,"field":"example@1","action":{"set":{"json":"true"}}
    }});
    assert!(serde_json::from_value::<AppMessage>(message.clone()).is_err());
    for target in [Value::Null, json!({"factory":2}), json!({"universe":3})] {
        message["action"]["target"] = target;
        let parsed: AppMessage = serde_json::from_value(message.clone()).unwrap();
        assert_eq!(serde_json::to_value(parsed).unwrap(), message);
    }
    message["action"]["factory"] = json!(2);
    assert!(serde_json::from_value::<AppMessage>(message).is_err());
}

#[test]
fn optional_budget_guard_stays_optional_but_unknown_plan_input_is_rejected() {
    let mut wire = json!({"set-budgets":{"budgets":[]}});
    assert!(serde_json::from_value::<FactoryAction>(wire.clone()).is_ok());
    assert!(serde_json::from_value::<UniverseAction>(wire.clone()).is_ok());
    wire["set-budgets"]["plan"] = json!([]);
    assert!(serde_json::from_value::<FactoryAction>(wire.clone()).is_err());
    assert!(serde_json::from_value::<UniverseAction>(wire).is_err());
}

#[test]
fn budget_edits_and_guards_require_the_same_named_bounds_as_analysis() {
    let limit = json!({"metric":"cost","max":13});
    let mut edit = json!({"set-budgets":{"budgets":[limit],"expected":[limit]}});
    assert!(serde_json::from_value::<FactoryAction>(edit.clone()).is_ok());
    assert!(serde_json::from_value::<UniverseAction>(edit.clone()).is_ok());
    for field in ["budgets", "expected"] {
        edit["set-budgets"][field][0] = json!(["cost", 13, null, null]);
        assert!(serde_json::from_value::<FactoryAction>(edit.clone()).is_err());
        assert!(serde_json::from_value::<UniverseAction>(edit.clone()).is_err());
        edit["set-budgets"][field][0] = limit.clone();
    }
    edit["set-budgets"]["expected"] = Value::Null;
    assert!(serde_json::from_value::<FactoryAction>(edit.clone()).is_ok());
    assert!(serde_json::from_value::<UniverseAction>(edit).is_ok());
}

#[test]
fn misspelled_record_fields_cannot_reset_known_values() {
    use metatorio_runtime::{
        ExternalInputAction, PlanningAction, TargetAction, TargetExpressionAction,
    };

    rejects_field::<PlanningAction>(
        json!({"set-enumerated-beacon":{"beacon":0,"plan":{"module_configs":{"beacons":[]}}}}),
        "module_configs",
    );
    rejects_field::<PlanningAction>(
        json!({"set-enumerated-beacon":{"beacon":0,"plan":{"module_config":{"beacons":[{"shares":2}]}}}}),
        "shares",
    );
    rejects_field::<ProjectAction>(
        json!({"set-orbital-transport-costs":{"costs":{"rocket_export_per_ton":3}}}),
        "rocket_export_per_ton",
    );
    rejects_field::<ProjectAction>(
        json!({"set-infinite-tech-level":{"level":{"tech":"efficiency","levels":10}}}),
        "levels",
    );
    rejects_field::<ProjectAction>(
        json!({"set-recipe-productivity":{"productivity":{"recipe":"plate","bonus":0.1}}}),
        "bonus",
    );
    rejects_field::<ExternalInputAction>(
        json!({"add":{"input":{"flow":"Electricity","price":2}}}),
        "price",
    );
    rejects_field::<TargetAction>(
        json!({"add":{"target":{"flow":"Electricity","rate":2}}}),
        "rate",
    );
    rejects_field::<TargetExpressionAction>(
        json!({"add":{"expression":{"terms":[{"flow":"Electricity","weight":2}]}}}),
        "weight",
    );
    rejects_field::<TargetExpressionAction>(
        json!({"add-term":{"expression":1,"term":{"flow":"Electricity","weight":2}}}),
        "weight",
    );
}

#[test]
fn legacy_field_defaults_stay_available_on_named_edits() {
    let input = json!({"set-orbital-transport-costs":{"costs":{"rocket_export_per_kg":3}}});
    let ProjectAction::SetOrbitalTransportCosts { costs } = serde_json::from_value(input).unwrap()
    else {
        unreachable!();
    };
    assert_eq!(costs.rocket_export_per_kg, 3.);
    assert_eq!(costs.orbital_drop_per_stack, 64.);
    let add = json!({"add":{"target":{"flow":"Electricity","amount":6}}});
    assert!(serde_json::from_value::<metatorio_runtime::TargetAction>(add).is_ok());
    let positional = json!({"set-orbital-transport-costs":{"costs":[3,4,5,6]}});
    assert!(serde_json::from_value::<ProjectAction>(positional).is_err());
    let duplicate = r#"{"set-orbital-transport-costs":{"costs":{"rocket_export_per_kg":3,"rocket_export_per_kg":4}}}"#;
    assert!(serde_json::from_str::<ProjectAction>(duplicate).is_err());
}

fn rejects_field<T: DeserializeOwned>(value: Value, field: &str) {
    let Err(error) = serde_json::from_value::<T>(value.clone()) else {
        panic!("ignored {field} in {value}");
    };
    assert!(error.to_string().contains(field), "{error}");
}

#[test]
fn mcp_schema_requires_the_key_and_still_advertises_null() {
    let schema = schemars::schema_for!(FactoryContextAction).to_value();
    let action = schema["oneOf"]
        .as_array()
        .unwrap()
        .iter()
        .find_map(|variant| variant["properties"].get("set-planet"))
        .unwrap();
    assert_eq!(action["required"], json!(["planet"]));
    assert_eq!(
        action["properties"]["planet"]["type"],
        json!(["string", "null"])
    );
    assert_eq!(action["additionalProperties"], false);
}

#[test]
fn replacement_and_scalar_edits_share_the_same_strict_wire_roles() {
    let machine = json!({"set-machine":{"id":"turbine","quality":"normal"}});
    let wire = json!({"replace-mechanic":{"mechanic":3,"kind":"generator","fields":[machine,{"set-temperature":{"input":165}}]}});
    let ground: FactoryAction = serde_json::from_value(wire.clone()).unwrap();
    let orbit: UniverseAction = serde_json::from_value(wire.clone()).unwrap();
    assert_eq!(serde_json::to_value(ground).unwrap(), wire);
    assert_eq!(serde_json::to_value(orbit).unwrap(), wire);
    for bad in [
        json!({"set-local-mechanic":{"mechanic":3,"mechanic_json":"{}"}}),
        json!({"replace-mechanic":{"mechanic":3,"kind":"solar"}}),
        json!({"replace-mechanic":[3,"solar",[]]}),
        json!({"replace-mechanic":{"mechanic":3,"kind":"solar","fields":[],"modules":[]}}),
        json!({"mechanic":{"mechanic":3,"action":{"reactor":{"set-reactor":{"reactor":{"id":"reactor","quality":"normal"}}}}}}),
        json!({"set-transport-item":{"mechanic":3,"item":{"id":"iron-ore","quality":"normal"}}}),
    ] {
        assert!(
            serde_json::from_value::<FactoryAction>(bad.clone()).is_err(),
            "{bad}"
        );
        assert!(
            serde_json::from_value::<UniverseAction>(bad.clone()).is_err(),
            "{bad}"
        );
    }
    for bad in [
        json!({"set-machine":{"id":"turbine","quality":"normal","rank":3}}),
        json!({"set-machine":{"machine":{"id":"turbine","quality":"normal"}}}),
        json!({"module":{"clamp-modules":{"max":0}}}),
        json!({"set-neighbors":null}),
        json!({"set-fuel":{"kind":"fluid","fluid":"steam","temperatur":500}}),
        json!({"set-fuel":{"kind":"item","item":{"id":"coal","quality":"normal","rank":1}}}),
        json!({"set-fuel":{"kind":"item","item":{"id":"coal","quality":"normal"},"temperature":165}}),
        json!({"set-fuel":{"kind":"item","item":["coal","normal"]}}),
        json!({"set-machine":["turbine","normal"]}),
    ] {
        for wire in [
            json!({"mechanic":{"mechanic":3,"action":bad}}),
            json!({"replace-mechanic":{"mechanic":3,"kind":"generator","fields":[bad]}}),
        ] {
            assert!(
                serde_json::from_value::<FactoryAction>(wire.clone()).is_err(),
                "{wire}"
            );
            assert!(
                serde_json::from_value::<UniverseAction>(wire.clone()).is_err(),
                "{wire}"
            );
        }
    }
}
