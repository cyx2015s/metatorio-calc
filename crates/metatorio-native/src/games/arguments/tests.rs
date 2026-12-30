use super::*;
use serde_json::json;

fn field<'a>(form: &'a mut Arguments, key: &str) -> &'a mut Field {
    form.fields.iter_mut().find(|f| f.key == key).unwrap()
}

#[test]
fn unchanged_defaults_empty_strings_false_and_null_are_distinct() {
    let mut form = Arguments::new(&json!({"type":"object","properties":{
        "note":{"type":"string"},
        "state":{"type":"string", "oneOf":[
            {"const":"","title":"自动"},{"const":"m","title":"手选"}], "default":"m"},
        "enable":{"type":"boolean"},
        "nullable":{"type":["string","null"]},
        "validated":{"type":"boolean","default":false}
    }}));
    assert!(form.is_form());
    assert!(!form.dirty());
    assert_eq!(form.text().unwrap(), "{}");
    field(&mut form, "note").value = Entry::Text(String::new());
    field(&mut form, "enable").value = Entry::Text("false".into());
    field(&mut form, "state").value = Entry::Text(String::new());
    field(&mut form, "nullable").value = Entry::Null;
    assert!(form.dirty());
    assert_eq!(
        serde_json::from_str::<Value>(&form.text().unwrap()).unwrap(),
        json!({"note":"","enable":false,"state":"","nullable":null})
    );
    field(&mut form, "state").value = Entry::Text("m".into());
    assert!(!field(&mut form, "state").changed());
    field(&mut form, "note").reset();
    assert!(!form.text().unwrap().contains("note"));
    form.reset();
    assert_eq!(form.text().unwrap(), "{}");
    assert!(!form.dirty());
}

#[test]
fn retired_choices_survive_reset_and_are_repaired_only_by_explicit_edits() {
    let mut form = Arguments::new(&json!({"type":"object","properties":{
        "grid":{"type":"string","default":"","oneOf":[{"const":"red","title":"红网"}]},
        "mode":{"type":"string","default":"removed","enum":["","dry"]}
    }}));
    assert_eq!(form.text().unwrap(), "{}");
    for (key, old) in [("grid", "\"\""), ("mode", "\"removed\"")] {
        let (selected, title) = field(&mut form, key).selected_choice();
        assert!(selected.is_none());
        assert!(title.contains("已不可用") && title.contains(old));
    }
    field(&mut form, "grid").value = Entry::Text("red".into());
    assert_eq!(field(&mut form, "grid").selected_choice().1, "红网");
    field(&mut form, "mode").value = Entry::Text(String::new());
    assert!(field(&mut form, "mode").selected_choice().0.is_some());
    assert_eq!(
        serde_json::from_str::<Value>(&form.text().unwrap()).unwrap(),
        json!({"mode":"","grid":"red"})
    );
    field(&mut form, "grid").reset();
    assert!(field(&mut form, "grid").selected_choice().0.is_none());
    assert_eq!(form.text().unwrap(), r#"{"mode":""}"#);
}

#[test]
fn keep_exact_tokens_including_nested_duplicate_keys_for_the_sdk_to_reject() {
    let mut form = Arguments::new(&json!({"type":"object","required":["serial"],"properties":{
        "serial":{"type":"integer"},
        "ratio":{"type":"number"},
        "scope":{"anyOf":[{"$ref":"#/$defs/Scopes"},{"type":"null"}]},
        "a\"b":{"type":"string"}
    }}));
    assert!(form.text().is_err());
    field(&mut form, "serial").value = Entry::Text(u64::MAX.to_string());
    field(&mut form, "ratio").value = Entry::Text("1.1234567890123456789e-9".into());
    field(&mut form, "scope").value = Entry::Text(r#"{"site":1,"site":2}"#.into());
    field(&mut form, "a\"b").value = Entry::Text("A\nB".into());
    let encoded = form.text().unwrap();
    assert!(encoded.contains(r#""serial":18446744073709551615"#));
    assert!(encoded.contains("1.1234567890123456789e-9"));
    assert!(encoded.contains(r#""scope":{"site":1,"site":2}"#));
    assert_eq!(
        serde_json::from_str::<Value>(&encoded).unwrap()["a\"b"],
        "A\nB"
    );
    field(&mut form, "scope").value = Entry::Text(r#"1,"other":9"#.into());
    assert!(form.text().unwrap_err().contains("scope"));
    assert!(form.dirty());
}

#[test]
fn opaque_or_composite_schemas_leave_the_entire_request_as_text() {
    for schema in [
        json!({"type":"array","items":{"type":"integer"}}),
        json!({"type":"object","properties":{"x":{"type":"string"}},"oneOf":[{},{}]}),
        json!({"type":"object","properties":{"x":{"type":"string"}},"required":["unsupported"]}),
        json!({"$ref":"#/$defs/Pair"}),
    ] {
        let mut form = Arguments::new(&schema);
        assert!(!form.is_form());
        form.raw = " [18446744073709551615, null] \n".into();
        assert_eq!(form.text().unwrap(), form.raw);
    }
}
