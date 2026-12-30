use super::*;
use crate::{Failure, installation::bind};
use metatorio_games::{finish, select_providers};
use std::sync::atomic::{AtomicUsize, Ordering::SeqCst};

#[test]
fn reader_preference_never_executes_a_script_or_grants_consent() {
    // The native file is just a price. A reader can compile this into a
    // different LP without changing its installed code or model name.
    let calls = Arc::new(AtomicUsize::new(0));
    let count = calls.clone();
    let loader = Loader::new("Mill", "Read price", move |text| {
        count.fetch_add(1, SeqCst);
        let mut model = crate::parse_catalog(
            r#"{
            "version":1,
            "model":{"id":"mill","cost_unit":"c","fidelity":"approximate","assumptions":["steady"]},
            "rows":[{"id":"need","unit":"item/s","bound":{"equal":1}}],
            "activities":[{"id":"run","unit":"machine","cost":1,"terms":[{"row":"need","rate":1}]}]
        }"#,
        )?;
        model.activities[0].cost = crate::parse_number(text).map_err(Failure::invalid)?;
        Ok(model)
    })
    .with_revision(&["mill/v1"])
    .with_example("Quote", "2");
    let editor = TextEditor::new(|input, fields| {
        let mut price = crate::parse_number(input).map_err(Failure::invalid)?;
        fields.number("price", "Price", "c", &mut price)?;
        Ok(price)
    });
    let mut app = App::new();
    install(&mut app, None);
    app.provide::<Provider>(reader(Adapter::new("mill", loader).with_editor(editor)).unwrap());
    app.provide::<Provider>(Provider::new::<Parameters>(
        "custom",
        "Custom",
        "A different editor",
        Arc::new(|_, _| Some(TextEditor::new(|_, _| Ok(0)))),
    ));
    let games = finish(app, Games::assemble).unwrap();
    let games = select_providers(games, "catalog/readers=mill").unwrap();
    let explicit = r#"{"loader":"mill"}"#;
    let text = games.example("catalog", explicit).unwrap();
    let source = Source {
        document: &text,
        data: None,
    };
    let choices = |g: &Games| {
        let info = g.descriptors().remove(0).document.unwrap();
        let count = info.selection_schema["properties"]["loader"]["oneOf"]
            .as_array()
            .unwrap()
            .len();
        (count, info.has_example)
    };
    let panel = |g: &Games| bind(crate::loaders::install, g).unwrap();
    assert_eq!(choices(&games), (2, true));
    assert!(games.example("catalog", "{}").is_err());
    assert!(panel(&games).descriptors()[1].editable);
    assert!(panel(&games).adapter_revision("mill").unwrap().is_some());
    let custom = select_providers(games.clone(), "catalog/parameters=custom").unwrap();
    assert!(panel(&custom).adapter_revision("mill").unwrap().is_none());
    let locked = select_providers(games.clone(), "catalog/parameters=-").unwrap();
    assert!(!panel(&locked).descriptors()[1].editable);
    assert!(
        locked
            .open("catalog", source, explicit)
            .unwrap()
            .run(Some("parameters"), None, "{}")
            .is_err()
    );
    assert!(games.open("catalog", source, "{}").unwrap().save().is_err());
    let off = select_providers(games.clone(), "catalog/readers=-").unwrap();
    assert_eq!(choices(&off), (1, false));
    assert!(off.example("catalog", explicit).is_err());
    assert_eq!(panel(&off).descriptors().len(), 1);
    assert!(off.open("catalog", source, explicit).is_err());
    let mut broken = games.clone();
    broken
        .reject_group::<Readers>("bad manifest".into())
        .unwrap();
    assert_eq!(choices(&broken), (1, false));
    assert!(broken.example("catalog", explicit).is_err());
    assert!(
        bind(crate::loaders::install, &broken)
            .err()
            .unwrap()
            .contains("bad manifest")
    );
    assert!(
        broken
            .open("catalog", source, explicit)
            .err()
            .unwrap()
            .contains("bad manifest")
    );
    let stale = r#"{"loader":"mill","adapter_revision":"old"}"#;
    assert!(games.example("catalog", stale).is_err());
    assert!(games.open("catalog", source, stale).is_err());
    let doc = games.open("catalog", source, explicit).unwrap();
    let schema = doc.run(Some("parameters"), None, "{}").unwrap().result;
    assert_eq!(schema["properties"]["price"]["default"], "2");
    assert_eq!(calls.load(SeqCst), 0);

    let response = doc.query(Some("preview"), None, "{}").unwrap();
    assert_eq!(
        response.view.unwrap().tables[0].rows[0].cells,
        ["need", "= 1", "item/s"]
    );
    let reply = serde_json::from_str::<Value>(&response.raw).unwrap();
    let preview = &reply["result"];
    // Loss of the script group cannot block the portable model reviewed
    // earlier. Only take the frozen fields, never the scripted source.
    let frozen = json!({
        "version":preview["version"], "model":preview["model"],
        "rows":preview["rows"], "activities":preview["activities"]
    })
    .to_string();
    let portable = Source {
        document: &frozen,
        data: None,
    };
    assert_eq!(
        broken
            .open("catalog", portable, "{}")
            .unwrap()
            .save()
            .unwrap()
            .document,
        frozen
    );
    let guard = json!({"revision":preview["revision"],"allow_approximate":true});
    assert_eq!(calls.load(SeqCst), 1);
    assert!(
        doc.run(None, None, "{}")
            .unwrap_err()
            .contains("approximation-not-authorized")
    );
    let edited = doc
        .edited("parameters", None, r#"{"price":"3"}"#)
        .unwrap()
        .unwrap();
    let saved = edited.save().unwrap();
    assert_eq!(games.example("catalog", &saved.selection).unwrap(), text);
    assert_eq!(calls.load(SeqCst), 3);
    assert_eq!(crate::parse_number(&saved.document).unwrap(), 3.);
    assert!(
        serde_json::from_str::<Selection>(&saved.selection)
            .unwrap()
            .adapter_revision
            .is_some()
    );
    let reopened = games
        .open(
            "catalog",
            Source {
                document: &saved.document,
                data: None,
            },
            &saved.selection,
        )
        .unwrap();
    assert!(
        reopened
            .run(None, None, &guard.to_string())
            .unwrap_err()
            .contains("stale-preview")
    );
    assert_eq!(calls.load(SeqCst), 4);
    assert_eq!(doc.save().unwrap().document, source.document);
    assert_eq!(calls.load(SeqCst), 5);
    #[cfg(feature = "highs")]
    {
        let mut authorized = guard;
        authorized["column_generation"] = json!(true);
        let solved = doc.query(None, None, &authorized.to_string()).unwrap();
        let view = solved.view.unwrap();
        assert_eq!(view.tables[0].rows[0].cells, ["need", "1", "= 1", "item/s"]);
        assert_eq!(calls.load(SeqCst), 6);
    }
}

#[test]
fn only_the_portable_selection_can_use_the_bundled_example() {
    let washing = include_str!("../../../../example/extensions/ore-washing/washing.json");
    let mut app = App::new();
    install_core(&mut app, Some(washing));
    let loader = Loader::new("Order", "Own format", |_| panic!("no decoder on discovery"));
    app.provide::<Provider>(reader(Adapter::new("empty", loader.clone())).unwrap());
    let order = "  order 7\r\n";
    app.provide::<Provider>(
        reader(Adapter::new(
            "order",
            loader.with_example("Small order", order),
        ))
        .unwrap(),
    );
    let games = finish(app, Games::assemble).unwrap();
    let descriptor = games.descriptors().remove(0).document.unwrap();
    assert!(descriptor.has_example);
    assert_eq!(
        games.example("catalog", r#"{"loader":"order"}"#).unwrap(),
        order
    );
    for invalid in [
        r#"{"loader":"empty"}"#,
        r#"{"loader":"absent"}"#,
        r#"{"adapter_revision":"old"}"#,
        r#"{"loader":"order","loader":"catalog"}"#,
    ] {
        assert!(games.example("catalog", invalid).is_err());
    }
    let text = games.example("catalog", "{}").unwrap();
    let source = Source {
        document: &text,
        data: None,
    };
    let saved = games.open("catalog", source, "{}").unwrap().save().unwrap();
    assert_eq!(saved.document, washing);
    assert_eq!(games.example("catalog", &saved.selection).unwrap(), washing);
}
