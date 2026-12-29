//! Commands are edits, not partial save documents. A reset is always explicit.
use metatorio_runtime::{
    AppMessage, ApplicationAction, FactoryContextAction, ModuleAction, ProjectAction, ScopeAction,
    SettingAction, TableAction, settings::fields,
};
use serde::de::DeserializeOwned;
use serde_json::{Value, json};

type LocatedTable = TableAction<metatorio_core::LocatedDualVar>;
fn common(target: Value, action: Value) -> serde_json::Result<AppMessage> {
    serde_json::from_value(
        json!({"scope":"edit","action":{"project":1,"target":target,"action":action}}),
    )
}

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
    nullable::<SettingAction>(
        json!({"set-value":{"field":"quality_limit","value":"rare"}}),
        "value",
    );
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
fn settings_require_an_explicit_destination_and_inheritance_requires_a_scope() {
    let update = json!({"set-value":{"field":"quality_limit","value":null}});
    let mut wire = json!({"scope":"settings","action":{"project":1,"action":update}});
    assert!(serde_json::from_value::<AppMessage>(wire.clone()).is_err());
    for target in [Value::Null, json!({"factory":2}), json!({"universe":3})] {
        wire["action"]["target"] = target;
        let parsed: AppMessage = serde_json::from_value(wire.clone()).unwrap();
        assert_eq!(json!(parsed), wire);
    }
    wire["action"]["factory"] = json!(2);
    assert!(serde_json::from_value::<AppMessage>(wire).is_err());

    for action in [
        json!({"localize-settings":{"fields":["quality_limit"]}}),
        json!({"inherit-settings":{"fields":["quality_limit"]}}),
    ] {
        assert!(common(json!({"factory":2}), action.clone()).is_ok());
        assert!(common(json!({"universe":3}), action.clone()).is_ok());
        assert!(common(Value::Null, action.clone()).is_err());
        assert!(
            serde_json::from_value::<AppMessage>(json!({
                "scope":"edit","action":{"project":1,"action":action}
            }))
            .is_err()
        );
        assert!(serde_json::from_value::<SettingAction>(action.clone()).is_err());
        assert!(serde_json::from_value::<ProjectAction>(action).is_err());
    }
}

#[test]
fn obsolete_setting_routes_and_scalar_aliases_are_rejected() {
    let set = json!({"set-value":{"field":"quality_limit","value":null}});
    for action in [
        json!({"set-time-scale":{"time_scale":"hours"}}),
        json!({"set-all-accessible":{"enabled":true}}),
        json!({"set-quality-limit":{"quality":null}}),
        json!({"set-major-quality":{"quality":"rare"}}),
        json!({"set-solver":{"solver":"highs"}}),
        json!({"set-mining-productivity":{"productivity":0.1}}),
        json!({"set-ignore-productivity":{"ignore":true}}),
        json!({"set-reactor-neighbours":{"estimates":{"r":2}}}),
        json!({"set-orbital-transport-costs":{"costs":{"rocket_export_per_kg":3}}}),
        json!({"planning":{"set-ignore-surface-conditions":{"ignore":true}}}),
        json!({"planning":{"set-preserve-existing-mechanics":{"preserve":true}}}),
        json!({"planning":{"set-alternative-count":{"count":8}}}),
        json!({"localize":{"fields":["quality_limit"]}}),
        json!({"inherit":{"fields":["quality_limit"]}}),
        json!({"set":set}),
    ] {
        assert!(
            serde_json::from_value::<SettingAction>(action.clone()).is_err(),
            "{action}"
        );
        assert!(
            serde_json::from_value::<ProjectAction>(action.clone()).is_err(),
            "{action}"
        );
    }
    for action in [
        set,
        json!({"planning":{"use-best-modules":{"quality":"normal"}}}),
        json!({"remove-milestone":{"node":{"Item":"ore"}}}),
    ] {
        assert!(
            serde_json::from_value::<SettingAction>(action.clone()).is_ok(),
            "{action}"
        );
        assert!(
            serde_json::from_value::<AppMessage>(json!({
                "scope":"project","action":{"project":1,"action":action}
            }))
            .is_err(),
            "{action}"
        );
    }
}

#[test]
fn optional_budget_guard_stays_optional_but_unknown_plan_input_is_rejected() {
    let mut wire = json!({"set-budgets":{"budgets":[]}});
    assert!(common(json!({"factory":2}), wire.clone()).is_ok());
    assert!(common(json!({"universe":3}), wire.clone()).is_ok());
    wire["set-budgets"]["plan"] = json!([]);
    assert!(common(json!({"factory":2}), wire.clone()).is_err());
    assert!(common(json!({"universe":3}), wire).is_err());
}

#[test]
fn budget_edits_and_guards_require_the_same_named_bounds_as_analysis() {
    let limit = json!({"metric":"cost","max":13});
    let mut edit = json!({"set-budgets":{"budgets":[limit],"expected":[limit]}});
    assert!(common(json!({"factory":2}), edit.clone()).is_ok());
    assert!(common(json!({"universe":3}), edit.clone()).is_ok());
    for field in ["budgets", "expected"] {
        edit["set-budgets"][field][0] = json!(["cost", 13, null, null]);
        assert!(common(json!({"factory":2}), edit.clone()).is_err());
        assert!(common(json!({"universe":3}), edit.clone()).is_err());
        edit["set-budgets"][field][0] = limit.clone();
    }
    edit["set-budgets"]["expected"] = Value::Null;
    assert!(common(json!({"factory":2}), edit.clone()).is_ok());
    assert!(common(json!({"universe":3}), edit).is_ok());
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
    rejects_field::<SettingAction>(
        json!({"set-value":{"field":"orbital_transport_costs","value":{"rocket_export_per_ton":3}}}),
        "rocket_export_per_ton",
    );
    rejects_field::<SettingAction>(
        json!({"set-infinite-tech-level":{"level":{"tech":"efficiency","levels":10}}}),
        "levels",
    );
    rejects_field::<SettingAction>(
        json!({"set-recipe-productivity":{"productivity":{"recipe":"plate","bonus":0.1}}}),
        "bonus",
    );
    rejects_field::<ExternalInputAction>(json!({"add":{"flow":"Electricity","price":2}}), "price");
    rejects_field::<TargetAction>(json!({"add":{"flow":"Electricity","rate":2}}), "rate");
    rejects_field::<TargetExpressionAction>(
        json!({"add":{"constant":1,"terms":[{"flow":"Electricity","weight":2}]}}),
        "weight",
    );
    rejects_field::<TargetExpressionAction>(
        json!({"add-term":{"expression":1,"flow":"Electricity","weight":2}}),
        "weight",
    );
}

#[test]
fn legacy_field_defaults_stay_available_on_named_edits() {
    let input =
        json!({"set-value":{"field":"orbital_transport_costs","value":{"rocket_export_per_kg":3}}});
    let SettingAction::SetValue(setting) = serde_json::from_value(input).unwrap() else {
        unreachable!();
    };
    let costs = setting.get::<fields::OrbitalTransportCosts>().unwrap();
    assert_eq!(costs.rocket_export_per_kg, 3.);
    assert_eq!(costs.orbital_drop_per_stack, 64.);
    let add = json!({"add":{"flow":"Electricity","amount":6}});
    assert!(serde_json::from_value::<metatorio_runtime::TargetAction>(add).is_ok());
    let positional = json!({"set-value":{"field":"orbital_transport_costs","value":[3,4,5,6]}});
    assert!(serde_json::from_value::<SettingAction>(positional).is_err());
    let duplicate = r#"{"set-value":{"field":"orbital_transport_costs","value":{"rocket_export_per_kg":3,"rocket_export_per_kg":4}}}"#;
    assert!(serde_json::from_str::<SettingAction>(duplicate).is_err());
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
    let machine = json!({"select":{"role":"machine","value":{"id":"turbine","quality":"normal"}}});
    let wire = json!({"replace-mechanic":{"mechanic":3,"with":{"kind":"generator","fields":[machine,{"set-temperature":{"input":165}}]}}});
    for target in [json!({"factory":2}), json!({"universe":3})] {
        let decoded = common(target, wire.clone()).unwrap();
        assert_eq!(
            serde_json::to_value(decoded).unwrap()["action"]["action"],
            wire
        );
    }
    for bad in [
        json!({"set-local-mechanic":{"mechanic":3,"mechanic_json":"{}"}}),
        json!({"replace-mechanic":{"mechanic":3,"kind":"solar"}}),
        json!({"replace-mechanic":[3,"solar",[]]}),
        json!({"replace-mechanic":[3,{"kind":"solar"}]}),
        json!({"replace-mechanic":{"mechanic":3,"with":["solar",[]]}}),
        json!({"replace-mechanic":{"mechanic":3,"with":{"kind":"solar","modules":[]}}}),
        json!({"replace-mechanic":{"mechanic":3,"with":{"kind":"solar"},"location":{"kind":"space"}}}),
        json!({"replace-mechanic":{"mechanic":3,"kind":"solar","fields":[],"modules":[]}}),
        json!({"mechanic":{"mechanic":3,"action":{"reactor":{"set-reactor":{"reactor":{"id":"reactor","quality":"normal"}}}}}}),
        json!({"set-transport-item":{"mechanic":3,"item":{"id":"iron-ore","quality":"normal"}}}),
    ] {
        assert!(common(json!({"factory":2}), bad.clone()).is_err(), "{bad}");
        assert!(common(json!({"universe":3}), bad.clone()).is_err(), "{bad}");
    }
    for bad in [
        json!({"select":{"role":"machine","value":{"id":"turbine","quality":"normal","rank":3}}}),
        json!({"select":{"role":"machine","value":{"machine":{"id":"turbine","quality":"normal"}}}}),
        json!({"module":{"clamp-modules":{"max":0}}}),
        json!({"set-neighbors":null}),
        json!({"set-fuel":{"kind":"fluid","fluid":"steam","temperatur":500}}),
        json!({"set-fuel":{"kind":"item","item":{"id":"coal","quality":"normal","rank":1}}}),
        json!({"set-fuel":{"kind":"item","item":{"id":"coal","quality":"normal"},"temperature":165}}),
        json!({"set-fuel":{"kind":"item","item":["coal","normal"]}}),
        json!({"select":{"role":"machine","value":["turbine","normal"]}}),
        json!({"select":{"role":"fluid","value":{"id":"steam","quality":"normal"}}}),
        json!({"select":{"role":"item","value":"coal"}}),
        json!({"select":{"role":"machine","value":"turbine","graded":false}}),
        json!({"select":{"role":"fluid","value":"steam","graded":true}}),
        json!({"select":{"role":"process","value":{"provider":"x","id":"y","revision":1,"power":0}}}),
        json!({"select":{"role":"output","value":"steam"}}),
        json!({"select":["fluid","steam"]}),
        json!({"set-machine":{"id":"turbine","quality":"normal"}}),
    ] {
        for wire in [
            json!({"mechanic":{"mechanic":3,"action":bad}}),
            json!({"replace-mechanic":{"mechanic":3,"with":{"kind":"generator","fields":[bad]}}}),
        ] {
            assert!(
                common(json!({"factory":2}), wire.clone()).is_err(),
                "{wire}"
            );
            assert!(
                common(json!({"universe":3}), wire.clone()).is_err(),
                "{wire}"
            );
        }
    }
}

#[test]
fn flow_actions_keep_named_fields_and_distinguish_located_flows() {
    fn check<A: DeserializeOwned + serde::Serialize>(flow: Value) {
        for wire in [
            json!({"target":{"add":{"flow":flow,"amount":1.0}}}),
            json!({"external-input":{"add":{"id":5,"flow":flow,"penalty":2.0}}}),
            json!({"external-input":{"set-prices":{"prices":[{"flow":flow,"penalty":1.0}]}}}),
            json!({"target-expression":{"add":{"id":7,"constant":1.0,"terms":[
                {"id":8,"flow":flow,"coefficient":-2.0}
            ]}}}),
            json!({"target-expression":{"add-term":{"expression":7,"flow":flow,"coefficient":0.0}}}),
        ] {
            let action = serde_json::from_value::<A>(wire.clone()).unwrap();
            assert_eq!(serde_json::to_value(action).unwrap(), wire);
        }
        for bad in [
            json!({"target":{"add":{"flow":flow}}}),
            json!({"target":{"add":{"id":null,"flow":flow,"amount":1}}}),
            json!({"external-input":{"add":{"id":null,"flow":flow,"penalty":1}}}),
            json!({"target-expression":{"add-term":{"expression":7,"id":null,"flow":flow,"coefficient":1}}}),
            json!({"external-input":{"add":{"flow":flow}}}),
            json!({"external-input":{"set-prices":{"prices":[[flow,1]]}}}),
            json!({"target-expression":{"add":{"constant":1,"terms":[[8,flow,1]]}}}),
            json!({"target-expression":{"add":{"constant":1,"terms":[{"flow":flow}]}}}),
            json!({"target-expression":{"add-term":{"expression":7,"flow":flow}}}),
        ] {
            assert!(serde_json::from_value::<A>(bad.clone()).is_err(), "{bad}");
        }
    }
    let space = json!({"location":{"kind":"space"},"flow":"Electricity"});
    check::<TableAction>(json!("Electricity"));
    check::<LocatedTable>(space.clone());
    let wrong_site = |flow: Value| json!({"target-expression":{"add":{"constant":1,"terms":[{"flow":flow,"coefficient":1}]}}});
    assert!(serde_json::from_value::<TableAction>(wrong_site(space)).is_err());
    assert!(serde_json::from_value::<LocatedTable>(wrong_site(json!("Electricity"))).is_err());
}

#[test]
fn edit_rows_require_named_payloads() {
    for bad in [
        json!({"target":{"add":[1,"Electricity",2]}}),
        json!({"external-input":{"set-penalty":[2,1]}}),
        json!({"target-expression":{"add-term":[7,8,"Electricity",-1]}}),
        json!({"target":{"add":{"flow":"Electricity","amount":1},"remove":{"target":7}}}),
    ] {
        assert!(
            serde_json::from_value::<TableAction>(bad.clone()).is_err(),
            "{bad}"
        );
        assert!(
            serde_json::from_str::<TableAction>(&bad.to_string()).is_err(),
            "{bad}"
        );
    }
}

#[test]
fn universe_edits_never_assume_a_missing_site_means_space() {
    for flow in [
        json!({"flow":"Electricity"}),
        json!({"location":{"kind":"space"}}),
    ] {
        for bad in [
            json!({"target":{"add":{"flow":flow,"amount":1}}}),
            json!({"target-expression":{"add":{"constant":1,"terms":[{"flow":flow,"coefficient":1}]}}}),
            json!({"external-input":{"set-prices":{"prices":[{"flow":flow,"penalty":1}]}}}),
        ] {
            assert!(
                serde_json::from_value::<LocatedTable>(bad.clone()).is_err(),
                "{bad}"
            );
        }
    }
    // Compatibility belongs to the project reader alone.
    let legacy = json!({
        "targets":[{"flow":{"flow":"Electricity"},"amount":1}],
        "target_expressions":[{"terms":[{"flow":{"flow":"Heat"}}]}],
        "external_inputs":[{"id":1,"flow":{"flow":"Electricity"},"penalty":1}]
    });
    let doc: metatorio_runtime::UniverseDocument = serde_json::from_value(legacy).unwrap();
    for coord in [
        &doc.targets[0].flow,
        &doc.target_expressions[0].terms[0].flow,
        &doc.external_inputs[0].flow,
    ] {
        assert!(coord.location.is_space());
    }
    assert_eq!(
        doc.target_expressions[0].terms[0].flow.flow,
        metatorio_core::DualVar::Heat
    );
    assert_eq!(
        doc.external_inputs[0].flow.flow,
        metatorio_core::DualVar::Electricity
    );
}

#[test]
fn misspelled_flow_qualifiers_cannot_change_a_table_edit() {
    let flow = json!({"Item":{"id":"cable","quality":"normal","rank":"rare"}});
    for bad in [
        json!({"target":{"add":{"flow":flow,"amount":1}}}),
        json!({"external-input":{"set-flow":{"input":7,"flow":flow}}}),
        json!({"target-expression":{"add-term":{"expression":7,"flow":flow,"coefficient":1}}}),
    ] {
        rejects_field::<TableAction>(bad, "rank");
    }
    let located = json!({"location":{"kind":"space"},"flow":"Electricity","surface":"mars"});
    rejects_field::<LocatedTable>(
        json!({"target":{"set-flow":{"target":8,"flow":located}}}),
        "surface",
    );
}

#[test]
fn debug_flag_survives_legacy_files_without_a_live_edit_command() {
    let saved = json!({"settings":{"debug":true}});
    let factory: metatorio_runtime::FactoryDocument = serde_json::from_value(saved).unwrap();
    assert_eq!(
        serde_json::to_value(factory).unwrap()["settings"]["debug"],
        true
    );
    assert!(
        serde_json::from_value::<FactoryContextAction>(json!({"set-debug":{"enabled":false}}))
            .is_err()
    );
}

#[test]
fn retired_flow_shapes_and_cleanup_alias_are_rejected() {
    assert!(serde_json::from_value::<ScopeAction>(json!({"cleanup":"remove-unsolvable"})).is_err());
    for bad in [
        json!({"flow":{"add-to-target":{"flow":"Electricity","amount":1}}}),
        json!({"flow":{"add-to-external-input":{"flow":"Electricity","penalty":1}}}),
        json!({"target":{"add":{"target":{"flow":"Electricity","amount":1}}}}),
        json!({"external-input":{"add":{"input":{"flow":"Electricity","penalty":1}}}}),
        json!({"target-expression":{"add":{"expression":{"constant":1,"terms":[]}}}}),
        json!({"target-expression":{"add-term":{"expression":1,"term":{"flow":"Electricity","coefficient":1}}}}),
    ] {
        assert!(
            serde_json::from_value::<TableAction>(bad.clone()).is_err(),
            "{bad}"
        );
    }
    let space = json!({"location":{"kind":"space"},"flow":"Electricity"});
    for bad in [
        json!({"add-target":{"flow":space,"amount":1}}),
        json!({"add-external-input":{"flow":space,"penalty":1}}),
        json!({"set-external-prices":{"prices":[{"flow":space,"penalty":1}]}}),
        json!("add-target-expression"),
        json!({"add-target-expression-term":{"expression":1,"flow":space}}),
    ] {
        assert!(
            serde_json::from_value::<LocatedTable>(bad.clone()).is_err(),
            "{bad}"
        );
    }
}
