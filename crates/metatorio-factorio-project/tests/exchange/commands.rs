//! Commands are edits, not partial save documents. A reset is always explicit.
use metatorio_factorio_catalog::preset::ModuleAction;
use metatorio_factorio_project::{AppMessage, ProjectAction, ScopeAction, SettingAction};
use serde::de::DeserializeOwned;
use serde_json::{Value, json};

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
    nullable::<ProjectAction>(json!({"set-context":{"context":"A"}}), "context");
    nullable::<SettingAction>(
        json!({"set-value":{"field":"quality_limit","value":"rare"}}),
        "value",
    );
    nullable::<ScopeAction>(
        json!({"set-mechanic-location":{"mechanic":2,"location":{"kind":"space"}}}),
        "location",
    );
    nullable::<ScopeAction>(
        json!({"context":{"location":{"kind":"planet","name":"nauvis"},"surface":null}}),
        "location",
    );
    nullable::<ScopeAction>(
        json!({"context":{"location":null,"surface":"orbit"}}),
        "surface",
    );
    nullable::<ModuleAction>(
        json!({"set-module-slot":{"slot":0,"module":{"id":"speed-module","quality":"normal"}}}),
        "module",
    );
}

#[test]
fn inspection_scope_cannot_be_implicitly_widened_to_project_defaults() {
    let mut message = json!({"scope":"inspection","action":{
        "project":1,"field":"example@1","action":{"set":{"json":"true"}}
    }});
    assert!(serde_json::from_value::<AppMessage>(message.clone()).is_err());
    for target in [Value::Null, json!(2)] {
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
    for target in [Value::Null, json!(2)] {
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
        assert!(common(json!(2), action.clone()).is_ok());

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

fn rejects_field<T: DeserializeOwned>(value: Value, field: &str) {
    assert!(
        serde_json::from_value::<T>(value.clone()).is_err(),
        "ignored {field} in {value}"
    );
}

#[test]
fn legacy_universe_file_defaults_to_space() {
    // Compatibility belongs to the project reader alone.
    let legacy = json!({
        "targets":[{"flow":{"flow":"Electricity"},"amount":1}],
        "target_expressions":[{"terms":[{"flow":{"flow":"Heat"}}]}],
        "external_inputs":[{"id":1,"flow":{"flow":"Electricity"},"penalty":1}]
    });
    let doc: metatorio_factorio_project::AppDocument =
        serde_json::from_value(json!({"projects":[{"universes":[legacy.clone()]}]})).unwrap();
    let doc = &doc.projects[0].scopes[0];
    let new: metatorio_factorio_project::FactoryDocument = serde_json::from_value(legacy).unwrap();
    assert!(doc.discover_sites && !new.discover_sites);
    assert!(new.targets[0].flow.location.is_none());
    for coord in [
        &doc.targets[0].flow,
        &doc.target_expressions[0].terms[0].flow,
        &doc.external_inputs[0].flow,
    ] {
        assert!(coord.location.as_ref().unwrap().is_space());
    }
    assert_eq!(
        doc.target_expressions[0].terms[0].flow.flow,
        metatorio_core::DualVar::heat()
    );
    assert_eq!(
        doc.external_inputs[0].flow.flow,
        metatorio_core::DualVar::electricity()
    );
}

#[test]
fn misspelled_flow_qualifiers_cannot_change_a_table_edit() {
    let flow = json!({"Item":{"id":"cable","quality":"normal","rank":"rare"}});
    for bad in [
        json!({"target":{"add":{"resource":{"location":null,"flow":flow},"amount":1}}}),
        json!({"external-input":{"set-flow":{"input":7,"resource":{"location":null,"flow":flow}}}}),
        json!({"target-expression":{"add-term":{"expression":7,"resource":{"location":null,"flow":flow},"coefficient":1}}}),
    ] {
        rejects_field::<ScopeAction>(bad, "rank");
    }
    let located = json!({"location":{"kind":"space"},"flow":"Electricity","surface":"mars"});
    rejects_field::<ScopeAction>(
        json!({"target":{"set-flow":{"target":8,"resource":located}}}),
        "surface",
    );
}

#[test]
fn debug_flag_survives_legacy_files_without_a_live_edit_command() {
    let saved = json!({"settings":{"debug":true}});
    let factory: metatorio_factorio_project::FactoryDocument =
        serde_json::from_value(saved).unwrap();
    assert_eq!(
        serde_json::to_value(factory).unwrap()["settings"]["debug"],
        true
    );
    assert!(
        serde_json::from_value::<ScopeAction>(json!({"context":{"set-debug":{"enabled":false}}}))
            .is_err()
    );
}

#[test]
fn a_saved_row_cannot_be_submitted_as_a_command() {
    let row = json!({"id":42,"flow":"Electricity","amount":1});
    assert!(serde_json::from_value::<ScopeAction>(json!({"target":{"add":row}})).is_err());
}
