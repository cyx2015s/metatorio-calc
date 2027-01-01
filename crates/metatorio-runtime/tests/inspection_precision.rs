//! An inspector can accept open JSON, so typed deserialization alone cannot
//! reject a number which was rounded before the provider saw it.
use metatorio_factorio_model::{FactoryId, ProjectId};
use metatorio_factorio_project::{AppDocument, AppMessage, RuntimeState};
use metatorio_factorio_project::{
    message::InspectionAction,
    settings::{Definition, InspectionRegistry, SettingField, SettingImpact, SettingRegistry},
};
use metatorio_runtime::*;
use serde_json::{Value, json};

const FIELD: &str = "report.samples@1";
const PROJECT: ProjectId = ProjectId(1);
const OVERFLOW: &str = r#" { "sample": [18446744073709551617] } "#;

struct Samples;
impl SettingField for Samples {
    type Value = Value;
    const DEFINITION: Definition<Value> =
        Definition::new(FIELD, "样本", SettingImpact::Display, || Value::Null);
}

fn registry() -> InspectionRegistry {
    let mut fields = InspectionRegistry::default();
    fields.register::<Samples>().unwrap();
    fields
}

fn document() -> AppDocument {
    serde_json::from_value(json!({
        "schema_version": {"game":"factorio","requires":[]},
        "projects": [{"id": 1, "factories": [{"id": 2}], "universes": [{"id": 3}]}]
    }))
    .unwrap()
}

fn put(raw: &str) -> AppMessage {
    AppMessage::Inspection {
        project: PROJECT,
        target: None,
        field: FIELD.into(),
        action: InspectionAction::Set { json: raw.into() },
    }
}

#[test]
fn registered_inspector_cannot_round_an_integer_before_validation() {
    let mut runtime = Runtime::with_document_and_inspectors(document(), registry()).unwrap();
    runtime.dispatch(put("[1]")).unwrap();
    let before = runtime.state().checkpoint();
    for raw in [
        OVERFLOW,
        "-9223372036854775809",
        "[1e-400]",
        r#"{"x":1,"x":2}"#,
    ] {
        assert!(runtime.dispatch(put(raw)).is_err(), "{raw}");
    }
    assert_eq!(runtime.state().checkpoint(), before);
    runtime.undo().unwrap();
    assert_eq!(
        runtime.state().setting::<Samples>(PROJECT, None).unwrap(),
        &Value::Null
    );
}

#[test]
fn an_opaque_redo_cannot_be_rounded_by_installing_the_provider() {
    let mut extra = document();
    extra.projects[0]
        .factories_mut()
        .last()
        .unwrap()
        .inspection_settings = serde_json::from_value(json!({FIELD: OVERFLOW})).unwrap();
    let mut state = RuntimeState::new(document()).unwrap();
    state.import_projects(extra).unwrap();
    let exported = state.read_snapshot().export_document();
    let raw = serde_json::to_string(&exported).unwrap();
    let saved = metatorio_factorio_project::ProjectImport::parse(&raw)
        .unwrap()
        .into_document()
        .unwrap();
    assert_eq!(
        saved.projects[1]
            .factories()
            .last()
            .unwrap()
            .inspection_settings
            .raw(FIELD),
        Some(OVERFLOW)
    );

    state.undo().unwrap();
    let before = state.checkpoint();
    assert!(state.attach_inspectors(&registry()).is_err());
    assert_eq!(state.checkpoint(), before);
    assert!(state.inspection_registry().controls().is_empty());
    state.redo().unwrap();
    assert_eq!(state.read_snapshot().export_document(), exported);
    assert!(Runtime::with_document_and_inspectors(saved, registry()).is_err());
}

#[test]
fn native_integer_limits_and_signed_zero_survive_inheritance_and_reopen() {
    let mut runtime = Runtime::with_document_and_inspectors(document(), registry()).unwrap();
    let raw = r#"[18446744073709551615, -9223372036854775808, -0, -0.0, "18446744073709551617"]"#;
    runtime.dispatch(put(raw)).unwrap();
    let saved = runtime.state().read_snapshot().export_document();
    let text = serde_json::to_string(&saved).unwrap();
    let restored = metatorio_factorio_project::ProjectImport::parse(&text)
        .unwrap()
        .into_document()
        .unwrap();
    let reopened = Runtime::with_document_and_inspectors(restored, registry()).unwrap();
    for scope in [FactoryId(2), FactoryId(3)] {
        let value = reopened
            .state()
            .setting::<Samples>(PROJECT, Some(scope))
            .unwrap();
        assert_eq!(value[0].as_u64(), Some(u64::MAX));
        assert_eq!(value[1].as_i64(), Some(i64::MIN));
        assert!(value[2].as_f64().unwrap().is_sign_negative());
        assert!(value[3].as_f64().unwrap().is_sign_negative());
        assert_eq!(value[4], "18446744073709551617");
    }
}

#[test]
fn standalone_setting_layers_check_the_original_numeric_tokens_too() {
    let mut fields = SettingRegistry::default();
    fields.register::<Samples>().unwrap();
    let layer =
        |value: &str| fields.parse_layer(&format!(r#"[{{"field":"{FIELD}","value":{value}}}]"#));
    for raw in [
        OVERFLOW,
        "-9223372036854775809",
        "[1e-400]",
        r#"{"x":1,"x":2}"#,
    ] {
        assert!(layer(raw).is_err(), "{raw}");
    }
    let valid = layer("[18446744073709551615,-0,1.8446744073709552e19]").unwrap();
    let value = valid.value::<Samples>().unwrap();
    assert_eq!(value[0].as_u64(), Some(u64::MAX));
    assert!(value[1].as_f64().unwrap().is_sign_negative());
    assert!(value[2].is_f64());
}
