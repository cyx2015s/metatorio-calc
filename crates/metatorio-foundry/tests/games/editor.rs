use super::*;
use metatorio_activity_io::editor::{Change, FieldKind};
use metatorio_foundry::{Orientation, game::Parameters};
use metatorio_games::{Session, Source};
use serde_json::json;

fn open(games: &Games, document: &str) -> Session {
    games
        .open(
            LOADER_ID,
            Source {
                document,
                data: None,
            },
            "{}",
        )
        .unwrap()
}

fn order(session: &Session) -> &Project {
    session.read::<game::Document>().unwrap().project()
}

#[test]
fn native_schema_and_activity_form_expose_the_same_controls() {
    let games = games();
    let adapters = loaders(&games);
    for source in [ORDER, include_str!("../../fixtures/brass.json")] {
        let session = open(&games, source);
        let schema = session
            .run(Some(Parameters::ID), None, "{}")
            .unwrap()
            .result;
        assert_eq!(schema["type"], "object");
        assert_eq!(schema["additionalProperties"], false);
        let properties = schema["properties"].as_object().unwrap();
        let fields = adapters
            .configure(LOADER_ID, source.into(), vec![])
            .unwrap()
            .fields;
        assert_eq!(properties.len(), fields.len());
        for field in fields {
            let entry = &properties[&field.id];
            assert_eq!(entry["type"], "string");
            assert_eq!(entry["default"], field.value);
            match field.kind {
                FieldKind::Number { unit } => {
                    let title = entry["title"].as_str().unwrap();
                    assert!(title.contains(&field.label) && title.contains(&unit));
                }
                FieldKind::Choice { options } => {
                    assert_eq!(entry["title"], field.label);
                    let options: Vec<_> = options
                        .iter()
                        .map(|o| json!({"const":o.value, "title":o.label}))
                        .collect();
                    assert_eq!(entry["oneOf"], Value::Array(options));
                }
            }
        }
        assert_eq!(properties["machine"]["oneOf"][0]["const"], "");
        assert_eq!(
            properties.contains_key("orientation/mixer@1"),
            source == ORDER
        );
    }
}

#[test]
fn defaults_and_edits_are_roundtrippable_numeric_strings() {
    let games = games();
    let changes = r#"{"target":"1.0000000000000002","capacity/aux":"9007199254740994"}"#;
    let edited = open(&games, ORDER)
        .edited(Parameters::ID, None, changes)
        .unwrap()
        .unwrap();
    let saved = edited.save().unwrap();
    let restored = open(&games, &saved.document);
    let schema = restored
        .run(Some(Parameters::ID), None, "{}")
        .unwrap()
        .result;
    let fields = &schema["properties"];
    assert_eq!(fields["target"]["default"], "1.0000000000000002");
    assert_eq!(fields["capacity/aux"]["default"], "9007199254740994");
    assert!(
        restored
            .edited(Parameters::ID, None, changes)
            .unwrap()
            .is_none()
    );
}

#[test]
fn orientation_changes_the_saved_document_even_when_the_linear_revision_is_identical() {
    let games = games();
    let original = open(&games, ORDER);
    let turned = original
        .edited(
            Parameters::ID,
            None,
            r#"{"orientation/mixer@1":"mirror-east"}"#,
        )
        .unwrap()
        .unwrap();
    let mut expected: Project = serde_json::from_str(ORDER).unwrap();
    assert_eq!(order(&original), &expected);
    expected.machines[0].footprint.orientation = Some(Orientation::MirrorEast);
    assert_eq!(order(&turned), &expected);
    let saved = turned.save().unwrap();
    let restored = games
        .open(
            LOADER_ID,
            Source {
                document: &saved.document,
                data: None,
            },
            &saved.selection,
        )
        .unwrap();
    assert_eq!(order(&restored), &expected);
    let adapters = loaders(&games);
    let preview = |doc: &str| {
        adapters
            .evaluate(LOADER_ID, doc.into(), Mode::Preview, false)
            .unwrap()
    };
    assert_eq!(
        preview(ORDER).revision(),
        preview(&saved.document).revision()
    );
    if LpSolver::default().is_available() {
        let reply = restored
            .run(None, None, r#"{"allow_approximate":true}"#)
            .unwrap();
        let answer = &reply.result["answer"];
        assert!((answer["cost"].as_f64().unwrap() - 625.).abs() < 1e-5);
        assert_eq!(
            answer["equipment"][0]["layout"]["orientation"],
            "mirror-east"
        );
    }
}

#[test]
fn atomic_batches_preserve_no_ops_and_the_empty_automatic_choice() {
    let mut games = games();
    games
        .set_preference(LOADER_ID, Export::ID, Preference::Disabled)
        .unwrap();
    let document = open(&games, ORDER);
    let edit = |input| document.edited(Parameters::ID, None, input);
    let original = document.save().unwrap().document;
    for no_op in [
        "{}",
        r#"{"target":"100.0","machine":"","orientation/mixer@1":"north"}"#,
    ] {
        assert!(edit(no_op).unwrap().is_none());
    }
    for bad in [
        r#"{"target":"80","capacity/mill":"-1"}"#,
        r#"{"target":"80","machine":"cold"}"#,
        r#"{"target":"80","unknown":"2"}"#,
        r#"{"target":"80","target":"90"}"#,
        r#"{"target":100}"#,
        r#"{"target":"1e-400"}"#,
        r#"{"target":"0"}"#,
    ] {
        assert!(edit(bad).is_err(), "{bad}");
        assert_eq!(document.save().unwrap().document, original);
    }

    // Deliberately infeasible. Neither an equipment exporter nor a successful
    // or authorized solve is required for changing and saving an order.
    let manual = edit(r#"{"machine":"mixer@2","capacity/mill":"0"}"#)
        .unwrap()
        .unwrap();
    assert_eq!(order(&manual).selected_machine.as_deref(), Some("mixer@2"));
    assert_eq!(order(&manual).networks[0].capacity, 0.);
    let automatic = manual
        .edited(Parameters::ID, None, r#"{"machine":""}"#)
        .unwrap()
        .unwrap();
    let reopened = open(&games, &automatic.save().unwrap().document);
    assert_eq!(order(&reopened).selected_machine, None);
    assert_eq!(order(&reopened).networks[0].capacity, 0.);
    assert_eq!(document.save().unwrap().document, original);
}

#[test]
fn both_clients_use_the_selected_provider_and_never_restore_a_disabled_one() {
    let mut app = App::new().add(game::install);
    app.provide::<Provider>(Provider::new::<Parameters>(
        "demand",
        "Demand",
        "Edit only the required throughput",
        Arc::new(|project, fields| {
            fields.number("rate", "Rate", "item/s", &mut project.target_per_second)
        }),
    ));
    let mut games = app.try_finish(Games::assemble).unwrap();
    games
        .set_preference(
            LOADER_ID,
            Parameters::ID,
            Preference::Provider("demand".into()),
        )
        .unwrap();
    let session = open(&games, ORDER);
    let schema = session.run(Some(Parameters::ID), None, "{}").unwrap();
    assert_eq!(schema.provider.as_deref(), Some("demand"));
    assert_eq!(schema.result["properties"].as_object().unwrap().len(), 1);
    assert!(
        session
            .edited(Parameters::ID, None, r#"{"target":"55"}"#)
            .is_err()
    );
    let form = loaders(&games)
        .configure(
            LOADER_ID,
            ORDER.into(),
            vec![Change {
                id: "rate".into(),
                value: "55".into(),
            }],
        )
        .unwrap();

    games
        .set_preference(LOADER_ID, Parameters::ID, Preference::Disabled)
        .unwrap();
    let disabled = open(&games, ORDER);
    assert!(disabled.run(Some(Parameters::ID), None, "{}").is_err());
    assert!(
        disabled
            .edited(Parameters::ID, Some("demand"), r#"{"rate":"55"}"#)
            .is_err()
    );
    let adapters = loaders(&games);
    let result = adapters.configure(LOADER_ID, ORDER.into(), vec![]);
    assert_eq!(result.unwrap_err().code, "read-only-loader");
    assert!(
        adapters
            .evaluate(LOADER_ID, ORDER.into(), Mode::Preview, false)
            .is_ok()
    );

    // A session is pinned to its own installation, even after the host changes.
    let edited = session
        .edited(Parameters::ID, None, r#"{"rate":"55"}"#)
        .unwrap()
        .unwrap();
    assert_eq!(order(&edited).target_per_second, 55.);
    assert_eq!(edited.save().unwrap().document, form.document.unwrap());
}
