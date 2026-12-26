use super::*;
use ecs_app::App;
use metatorio_activity_io::{
    Outcome,
    editor::{Change, FieldKind},
    loaders::{self, Adapter, Loader, Loaders},
};
use serde_json::json;

const RATE: &str = "/line/0/m~1B~0s";
const NETWORK: &str = "/network";
const SOURCE: &str = r#"{
    "line":[{"m/B~s":1,"m/B~s2":1.0}],
    "network":"a",
    "metadata":[9223372036854775807,9007199254740993,null,true,[]]
}"#;

fn number_field(path: &str) -> Value {
    json!({"kind":"number","path":path,"label":"速率","unit":"mB/s"})
}

fn choice_field() -> Value {
    json!({"kind":"choice","path":NETWORK,"label":"网络","options":[
        {"value":"a","label":"A"},{"value":"b=2","label":"B"},{"value":"","label":"自动"}
    ]})
}

fn set(id: &str, value: &str) -> Change {
    Change {
        id: id.into(),
        value: value.into(),
    }
}

fn parameters() -> Parameters {
    let parameters = serde_json::from_value(json!([number_field(RATE), choice_field()])).unwrap();
    Parameters::new(parameters).unwrap()
}

fn app() -> Loaders {
    with_parameters(parameters())
}

fn with_parameters(parameters: Parameters) -> Loaders {
    let mut app = App::new().add(loaders::install);
    // Exercise the public registry and its real post-edit catalog preview.
    let loader = Loader::new("Test", "Flow", |text| {
        let input = document::parse(text)?;
        let catalog = json!({
            "version":1,
            "model":{"id":"line","cost_unit":"points","fidelity":"exact","assumptions":[]},
            "rows":[{"id":"fluid","unit":"mB/s","bound":{"equal":input.pointer(RATE).unwrap()}}],
            "activities":[{"id":"feed","unit":"mB/s","cost":1,"terms":[{"row":"fluid","rate":1}]}]
        });
        Ok(serde_json::from_str(&catalog.to_string()).unwrap())
    });
    app.provide::<Adapter>(Adapter::new("test", loader).with_editor(parameters.editor().unwrap()));
    app.try_finish(Loaders::assemble).unwrap()
}

#[test]
fn declarations_are_strict_objects_including_nested_choices() {
    for bad in [
        r#"["number","/x","X","V"]"#,
        r#"{"kind":0,"path":"/x","label":"X","unit":"V"}"#,
        r#"{"kind":"number","path":"/x","path":"/y","label":"X","unit":"V"}"#,
        r#"{"kind":"number","path":"/x","label":"X","unit":"V","options":null}"#,
        r#"{"kind":"number","path":"/x","label":"X","unit":"V","other":0}"#,
        r#"{"kind":"choice","path":"/x","label":"X","options":[["v","V"]]}"#,
        r#"{"kind":"choice","path":"/x","label":"X","options":[{"value":"v","label":"V","alias":"x"}]}"#,
        r#"{"kind":"text","path":"/x","label":"X","unit":"V"}"#,
    ] {
        assert!(serde_json::from_str::<Parameter>(bad).is_err(), "{bad}");
    }
    for value in [number_field(RATE), choice_field()] {
        let parameter: Parameter = serde_json::from_value(value.clone()).unwrap();
        assert_eq!(serde_json::to_value(parameter).unwrap(), value);
    }
}

#[test]
fn invalid_or_overlapping_controls_are_rejected_before_installation() {
    let invalid = |declarations: Value| {
        assert!(
            Parameters::new(serde_json::from_value(declarations.clone()).unwrap()).is_err(),
            "{declarations}"
        );
    };
    for path in ["", "plain", "#/fragment", "/a~", "/a~2", "/a=b", "/a\n"] {
        invalid(json!([number_field(path)]));
    }
    invalid(json!([number_field(&"/a".repeat(document::MAX_DEPTH + 1))]));
    invalid(json!([choice_field(), number_field(NETWORK)]));
    invalid(json!([number_field("/a/b"), number_field("/a")]));
    let mut choice = choice_field();
    choice["options"][1]["value"] = json!("a");
    invalid(json!([choice]));
    invalid(json!([{"kind":"choice","path":"/x","label":"X","options":[]}]));
    invalid(json!([{"kind":"number","path":"/x","label":" ","unit":"V"}]));
}

#[test]
fn pointer_edits_preserve_native_types_and_unrelated_large_integers() {
    let app = app();
    let request = vec![set(NETWORK, "b=2"), set(RATE, "1.25")];
    let result = app.configure("test", SOURCE.into(), request).unwrap();
    assert_eq!(result.fields[0].id, RATE);
    assert_eq!(result.fields[1].value, "b=2");
    let Outcome::Preview { rows, .. } = result.preview.as_ref().unwrap().outcome() else {
        panic!("missing preview")
    };
    assert_eq!(rows[0].bound.rhs(), 1.25);
    let saved = document::parse(&result.document.unwrap()).unwrap();
    let mut expected = document::parse(SOURCE).unwrap();
    expected["line"][0]["m/B~s"] = json!(1.25);
    expected["network"] = json!("b=2");
    assert_eq!(saved, expected);
    assert!(saved["line"][0]["m/B~s2"].is_f64());
    assert_eq!(saved["metadata"][0].as_i64(), Some(i64::MAX));

    for changes in [vec![set(NETWORK, "")], vec![set(RATE, "1.0")]] {
        let result = app.configure("test", SOURCE.into(), changes).unwrap();
        let saved = document::parse(&result.document.unwrap()).unwrap();
        assert_eq!(saved.pointer(RATE).unwrap().as_i64(), Some(1));
    }
}

#[test]
fn only_exact_integer_fields_can_be_displayed_and_resubmitted() {
    let app = app();
    for integer in [i64::MIN, 9_007_199_254_740_994] {
        let source = SOURCE.replace("s\":1,", &format!("s\":{integer},"));
        let form = app.configure("test", source.clone(), vec![]).unwrap();
        assert_eq!(form.fields[0].value, integer.to_string());
        let edited = app
            .configure("test", source, vec![set(RATE, &form.fields[0].value)])
            .unwrap();
        let saved = document::parse(&edited.document.unwrap()).unwrap();
        assert_eq!(saved.pointer(RATE).unwrap().as_i64(), Some(integer));
    }
    for token in [
        "9223372036854775807",
        "9007199254740993",
        "-9007199254740993",
        "9223372036854775808",
        "1e-400",
    ] {
        let source = SOURCE.replace("s\":1,", &format!("s\":{token},"));
        assert!(app.configure("test", source, vec![]).is_err(), "{token}");
        let changes = vec![set(NETWORK, ""), set(RATE, token)];
        let error = app.configure("test", SOURCE.into(), changes).unwrap_err();
        assert_eq!(error.code, "invalid-change", "{token}");
    }
}

#[test]
fn missing_refs_bad_types_and_unknown_options_do_not_create_values() {
    let app = app();
    for document in [
        json!({"line":[],"network":"a"}),
        json!({"line":[{"m/B~s":"1"}],"network":"a"}),
        json!({"line":[{"m/B~s":1}],"network":null}),
        json!({"line":[{"m/B~s":1}]}),
    ] {
        let error = app
            .configure("test", document.to_string(), vec![])
            .unwrap_err();
        assert_eq!(error.code, "invalid-model");
    }
    let changes = vec![set(RATE, "4"), set(NETWORK, "invalid")];
    assert_eq!(
        app.configure("test", SOURCE.into(), changes)
            .unwrap_err()
            .code,
        "invalid-change"
    );
}

#[test]
fn unavailable_strings_are_repairable_but_never_valid_or_implicitly_replaced() {
    let app = app();
    for old in ["other", "typo"] {
        let mut source = document::parse(SOURCE).unwrap();
        source["network"] = json!(old);
        assert_eq!(
            parameters().validate(&source).unwrap_err().code,
            "invalid-model"
        );
        let input = source.to_string();
        let form = app.configure("test", input.clone(), vec![]).unwrap();
        assert!(form.document.is_none() && form.preview.is_none());
        assert_eq!(form.fields[1].value, old);
        let FieldKind::Choice { options } = &form.fields[1].kind else {
            panic!("expected choice")
        };
        assert_eq!(
            options.iter().map(|o| o.value.as_str()).collect::<Vec<_>>(),
            ["a", "b=2", ""]
        );
        for (edits, code) in [
            (vec![set(RATE, "2")], "invalid-model"),
            (vec![set(NETWORK, old)], "invalid-change"),
            (vec![set(NETWORK, "missing")], "invalid-change"),
        ] {
            let error = app.configure("test", input.clone(), edits).unwrap_err();
            assert_eq!(error.code, code);
        }
        // The empty string is a real option. Preserve the opaque i64 metadata.
        let result = app
            .configure("test", input, vec![set(NETWORK, "")])
            .unwrap();
        assert!(result.preview.is_some());
        assert_eq!(result.fields[1].value, "");
        source["network"] = json!("");
        assert_eq!(document::parse(&result.document.unwrap()).unwrap(), source);
    }
}

#[test]
fn missing_or_unrepresentable_values_fail_identically_with_and_without_a_form() {
    let empty = Parameters::new(vec![]).unwrap();
    assert!(empty.editor().is_none());
    empty.validate(&json!({})).unwrap();
    let params = parameters();
    let source = document::parse(SOURCE).unwrap();
    params.validate(&source).unwrap();
    let loaders = app();
    for (path, bad) in [
        (NETWORK, json!(false)),
        (RATE, json!(i64::MAX)),
        (RATE, json!("2")),
        ("/line", json!([])),
    ] {
        let mut input = source.clone();
        *input.pointer_mut(path).unwrap() = bad;
        let direct = params.validate(&input).unwrap_err();
        let form = loaders
            .configure("test", input.to_string(), vec![])
            .unwrap_err();
        assert_eq!(direct.code, form.code);
        assert_eq!(direct.message, form.message);
    }
}

fn maps() -> Parameters {
    let mut rates = number_field("/line/0");
    rates["per_key"] = json!(true);
    let mut networks = choice_field();
    networks["per_key"] = json!(true);
    let params = json!([rates, networks]);
    let declarations = serde_json::from_value(params.clone()).unwrap();
    assert_eq!(serde_json::to_value(&declarations).unwrap(), params);
    Parameters::new(declarations).unwrap()
}

#[test]
fn keyed_fields_use_sorted_verbatim_names_and_atomic_scalar_edits() {
    let app = with_parameters(maps());
    let mut input = document::parse(SOURCE).unwrap();
    input["network"] = json!({"north":"retired", "":"a", "西~南/1":"a"});
    let text = input.to_string();
    assert_eq!(maps().validate(&input).unwrap_err().code, "invalid-model");
    let form = app.configure("test", text.clone(), vec![]).unwrap();
    let ids = form
        .fields
        .iter()
        .map(|f| f.id.as_str())
        .collect::<Vec<_>>();
    assert_eq!(
        ids,
        [
            RATE,
            "/line/0/m~1B~0s2",
            "/network/",
            "/network/north",
            "/network/西~0南~11"
        ]
    );
    assert_eq!(form.fields[3].value, "retired");
    for (edit, code) in [
        (vec![set(RATE, "1.25")], "invalid-model"),
        (
            vec![set("/network/north", "a"), set("/network/renamed", "a")],
            "invalid-change",
        ),
        (vec![set("/network/north", "retired")], "invalid-change"),
        (
            vec![set("/network/north", "a"), set(RATE, "9007199254740993")],
            "invalid-change",
        ),
    ] {
        assert_eq!(
            app.configure("test", text.clone(), edit).unwrap_err().code,
            code
        );
    }
    let edit = vec![
        set(RATE, "1.25"),
        set("/network/north", ""),
        set("/network/西~0南~11", "b=2"),
    ];
    let result = app.configure("test", text, edit).unwrap();
    let changed = document::parse(&result.document.unwrap()).unwrap();
    maps().validate(&changed).unwrap();
    input["line"][0]["m/B~s"] = json!(1.25);
    input["network"]["north"] = json!("");
    input["network"]["西~南/1"] = json!("b=2");
    assert_eq!(changed, input);
    let Outcome::Preview { rows, .. } = result.preview.as_ref().unwrap().outcome() else {
        panic!("missing preview");
    };
    assert_eq!(rows[0].bound.rhs(), 1.25);
}

#[test]
fn map_type_and_declaration_errors_cannot_be_hidden_by_an_empty_form() {
    let app = with_parameters(maps());
    let mut input = document::parse(SOURCE).unwrap();
    for wrong in [json!([]), json!(null), json!("a"), json!({"x":0})] {
        input["network"] = wrong;
        assert_eq!(maps().validate(&input).unwrap_err().code, "invalid-model");
        assert_eq!(
            app.configure("test", input.to_string(), vec![])
                .unwrap_err()
                .code,
            "invalid-model"
        );
    }
    input["network"] = json!({});
    maps().validate(&input).unwrap();
    assert_eq!(
        app.configure("test", input.to_string(), vec![])
            .unwrap()
            .fields
            .len(),
        2
    );
    let mut p = number_field("/line/0");
    for bad in [json!(null), json!(1), json!("false")] {
        p["per_key"] = bad;
        assert!(serde_json::from_value::<Parameter>(p.clone()).is_err());
    }
    p["per_key"] = json!(true);
    let overlapping = serde_json::from_value(json!([p, number_field(RATE)])).unwrap();
    assert!(Parameters::new(overlapping).is_err());
    p["path"] = json!("/x".repeat(document::MAX_DEPTH));
    assert!(Parameters::new(serde_json::from_value(json!([p])).unwrap()).is_err());
}

#[test]
fn excessive_forms_are_refused_before_cloning_choices_without_limiting_compilation() {
    let mut input = document::parse(SOURCE).unwrap();
    let app = with_parameters(maps());
    for (key, code) in [("A=B", "invalid-editor"), ("\n", "invalid-editor")] {
        input["network"] = json!({(key):"a"});
        maps().validate(&input).unwrap();
        assert_eq!(
            app.configure("test", input.to_string(), vec![])
                .unwrap_err()
                .code,
            code
        );
    }
    // These two maps together exceed the count budget by one field.
    input["network"] = Value::Object((0..4095).map(|i| (i.to_string(), json!("a"))).collect());
    maps().validate(&input).unwrap();
    assert_eq!(
        app.configure("test", input.to_string(), vec![])
            .unwrap_err()
            .code,
        "editor-limit"
    );
    let mut large = choice_field();
    large["per_key"] = json!(true);
    large["options"][0]["label"] = json!("x".repeat(1 << 16));
    let params = Parameters::new(serde_json::from_value(json!([large])).unwrap()).unwrap();
    params.validate(&input).unwrap();
    let app = with_parameters(params);
    assert_eq!(
        app.configure("test", input.to_string(), vec![])
            .unwrap_err()
            .code,
        "editor-limit"
    );
}
