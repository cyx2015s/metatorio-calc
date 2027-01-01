use super::*;
use metatorio_activity_io::editor::{Change, FieldKind};
use metatorio_foundry::{
    Orientation,
    game::{Parameters, worksheet::Orders},
};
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
fn worksheet_repairs_a_mixing_order_without_a_successful_solve() {
    use metatorio_games::worksheet::RowEdit;
    let games = games();
    let initial = open(&games, &games.example(LOADER_ID, "{}").unwrap());
    let sheet = |s: &Session| {
        s.query(Some(Orders::ID), None, "{}")
            .unwrap()
            .worksheet
            .unwrap()
    };
    let controls = sheet(&initial);
    let preset = &controls.presets[0];
    assert!(preset.consent.is_some());
    let solve = |s: &Session| s.run(None, None, &preset.input);
    let row = |s: &Session, group: &str, title: &str, changes: &[(&str, &str)]| {
        let w = sheet(s);
        let group = w.groups.iter().find(|g| g.id == group).unwrap();
        let row = group.rows.iter().find(|r| r.title.contains(title)).unwrap();
        let mut values = row.values.clone();
        for &(field, value) in changes {
            *values.get_mut(field).unwrap() = value.into();
        }
        RowEdit::Set {
            group: group.id.clone(),
            row: Some(row.id.clone()),
            values,
        }
    };
    let update = |s: &Session, rows: &[RowEdit]| {
        s.edited(Orders::ID, None, &serde_json::to_string(rows).unwrap())
    };
    assert!(!controls.lists["machines"].iter().any(|c| c.value == "cold"));
    let order_edit = |machine: &str| {
        row(
            &initial,
            "order",
            "brass",
            &[("target", "40"), ("machine", machine)],
        )
    };
    let capacity = || row(&initial, "stress", "mill", &[("capacity", "400")]);
    assert!(update(&initial, &[capacity(), order_edit("cold")]).is_err());
    // 150 fast mixers use 600 SU. The order is still editable at 400 SU.
    let limited = update(&initial, &[order_edit("mixer@2"), capacity()])
        .unwrap()
        .unwrap();
    assert!(solve(&limited).is_err());
    let automatic = update(&limited, &[order_edit("")]).unwrap().unwrap();
    assert_eq!(order(&automatic).selected_machine, None);
    let price =
        |s: &Session, value: &str| update(s, &[row(s, "supplies", "copper", &[("price", value)])]);
    assert!(price(&automatic, "0").unwrap().is_none());
    let missing = price(&automatic, "").unwrap().unwrap();
    assert!(solve(&missing).is_err());
    assert!(price(&missing, "1e-400").is_err());
    let fixed = price(&missing, "1.5").unwrap().unwrap();
    let reopened = open(&games, &fixed.save().unwrap().document);
    let result = solve(&reopened).unwrap();
    // 200 slow and 50 fast mixers, plus 20 copper/s at 1.5 each.
    assert!((result.result["answer"]["cost"].as_f64().unwrap() - 280.).abs() < 1e-5);
    assert_eq!(order(&initial).target_per_second, 100.);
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
fn an_external_editor_cannot_publish_an_invalid_typed_order() {
    let project: Project = serde_json::from_str(ORDER).unwrap();
    let checked = game::Document::try_from(project.clone()).unwrap();
    assert_eq!(checked.project(), &project);

    for invalid in ["version", "rate", "unused cost", "heat"] {
        let mut draft = project.clone();
        match invalid {
            "version" => draft.version += 1,
            "rate" => draft.target_per_second = f64::NAN,
            "unused cost" => draft.machines.last_mut().unwrap().cost = f64::INFINITY,
            "heat" => draft.selected_machine = Some("cold".into()),
            _ => unreachable!(),
        }
        assert!(game::Document::try_from(draft).is_err(), "{invalid}");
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
fn a_community_picker_binds_the_same_candidates_for_read_and_edit() {
    use metatorio_foundry::game::candidates::Candidates;
    use metatorio_games::{Editor, Selected, Service};

    // This extra picker intentionally shows only representatives with a
    // particular prefix. The ordinary manual picker remains unrestricted.
    struct Picker;
    impl Capability for Picker {
        const GAME: &'static str = LOADER_ID;
        const ID: &'static str = "shortlist";
        type Provider = str;
    }

    fn choices<'a>(
        order: &'a game::Document,
        selected: Selected<'_, Picker>,
    ) -> Result<Vec<&'a str>, String> {
        let prefix = selected.provider;
        let mut rows = order
            .project()
            .candidates(selected.required::<Candidates>()?.provider)?
            .retained;
        rows.retain(|id| id.starts_with(prefix));
        Ok(rows)
    }

    impl Editor<game::Document> for Picker {
        type Change = String;

        fn schema(order: &game::Document, selected: Selected<'_, Self>) -> Result<Value, String> {
            let available = choices(order, selected)?;
            Ok(json!({"type": "string", "enum": available}))
        }

        fn edit(
            order: &game::Document,
            project: &mut metatorio_foundry::Project,
            selected: Selected<'_, Self>,
            id: String,
        ) -> Result<(), String> {
            if !choices(order, selected)?.contains(&id.as_str()) {
                return Err("not on the shortlist".into());
            }
            project.selected_machine = Some(id);
            Ok(())
        }
    }

    let mut app = App::new();
    app.provide::<Service>(
        Service::editor::<game::Document, Picker>("Pick", "Pick a representative")
            .requires::<Candidates>(),
    );
    app.provide::<Provider>(
        Provider::new::<Picker>("local", "Local", "IDs starting with l", Arc::from("l"))
            .preferred(),
    );
    let mut host = app
        .add(game::install)
        .add(community::install)
        .try_finish(Games::assemble)
        .unwrap();
    let raw = serde_json::to_string(&super::candidates::variant_order()).unwrap();
    let all = open(&host, &raw);
    host.set_preference(
        LOADER_ID,
        Candidates::ID,
        Preference::Provider("frontier".into()),
    )
    .unwrap();
    let reduced = open(&host, &raw);
    host.set_preference(LOADER_ID, Candidates::ID, Preference::Disabled)
        .unwrap();
    let offline = open(&host, &raw);
    let options = |s: &Session| s.run(Some(Picker::ID), None, "{}").unwrap().result["enum"].clone();
    assert_eq!(options(&all), json!(["legacy", "lighter"]));
    assert_eq!(options(&reduced), json!(["lighter"]));
    let pin = |s: &Session| s.edited(Picker::ID, None, r#""legacy""#);
    let picked = pin(&all).unwrap().unwrap();
    assert_eq!(order(&picked).selected_machine.as_deref(), Some("legacy"));
    assert!(pin(&picked).unwrap().is_none());
    assert!(pin(&reduced).is_err());
    assert!(offline.run(Some(Picker::ID), Some("local"), "{}").is_err());
    assert!(pin(&offline).is_err());
    assert!(
        offline
            .edited(game::Parameters::ID, None, r#"{"machine":"legacy"}"#)
            .unwrap()
            .is_some()
    );
}

#[test]
fn a_batch_cannot_reveal_or_hide_its_own_control_in_either_client() {
    const SOURCE: &str = include_str!("../../fixtures/brass.json");
    const LIMIT: &str = "capacity/mill";
    for target_first in [false, true] {
        let mut app = App::new().add(game::install);
        app.provide::<Provider>(Provider::new::<Parameters>(
            "conditional",
            "Conditional limits",
            "Edit the mill only in one throughput range",
            Arc::new(move |project, fields| {
                // Starting at 100, writing 50 either reveals the limit before
                // it is declared, or hides it after its edit has been read.
                if target_first {
                    fields.number("target", "Rate", "item/s", &mut project.target_per_second)?;
                }
                if (project.target_per_second < 100.) == target_first {
                    fields.number(LIMIT, "Mill", "SU", &mut project.networks[0].capacity)?;
                }
                if !target_first {
                    fields.number("target", "Rate", "item/s", &mut project.target_per_second)?;
                }
                Ok(())
            }),
        ));
        let mut games = app.try_finish(Games::assemble).unwrap();
        games
            .set_preference(
                LOADER_ID,
                Parameters::ID,
                Preference::Provider("conditional".into()),
            )
            .unwrap();
        let session = open(&games, SOURCE);
        let adapters = loaders(&games);
        let visible = |s: &Session| {
            let schema = s.run(Some(Parameters::ID), None, "{}").unwrap().result;
            schema["properties"].get(LIMIT).is_some()
        };
        assert_eq!(visible(&session), !target_first);
        let native = |s: &Session, target: &str| {
            let changes = json!({"target":target, (LIMIT):"321"});
            s.edited(Parameters::ID, None, &changes.to_string())
        };
        let activity = |s: &Session, target: &str| {
            let changes = [("target", target), (LIMIT, "321")]
                .into_iter()
                .map(|(id, value)| Change {
                    id: id.into(),
                    value: value.into(),
                })
                .collect();
            adapters.configure(LOADER_ID, s.save().unwrap().document, changes)
        };
        let error = native(&session, "50").err().expect("cross-mode batch");
        assert!(error.contains(LIMIT), "{error}");
        assert_eq!(activity(&session, "50").unwrap_err().code, "invalid-change");
        assert_eq!(order(&session).networks[0].capacity, 1000.);
        assert_eq!(order(&session).target_per_second, 100.);

        // Changing the selector alone is legal. An ordinary two-field
        // batch inside the visible range must still round-trip identically.
        let switched = session
            .edited(Parameters::ID, None, r#"{"target":"50"}"#)
            .unwrap()
            .unwrap();
        assert_eq!(visible(&switched), target_first);
        let (start, target) = if target_first {
            (&switched, "60")
        } else {
            (&session, "110")
        };
        let edited = native(start, target).unwrap().unwrap();
        assert_eq!(order(&edited).networks[0].capacity, 321.);
        assert_eq!(
            edited.save().unwrap().document,
            activity(start, target).unwrap().document.unwrap()
        );
        assert!(native(&edited, target).unwrap().is_none());
    }
}

fn rate_only(id: &str) -> Provider {
    Provider::new::<Parameters>(
        id,
        "Demand",
        "Edit only the required throughput",
        Arc::new(|project, fields| {
            fields.number("rate", "Rate", "item/s", &mut project.target_per_second)
        }),
    )
}

#[test]
fn a_replacement_with_the_same_editor_id_cannot_claim_the_stock_revision() {
    let stock = App::new()
        .add(game::install_core)
        .add(game::install_parameters)
        .try_finish(Games::assemble)
        .unwrap();
    assert!(stock.select::<Export>(None).is_err());
    assert!(stock.select::<game::candidates::Candidates>(None).is_ok());
    #[cfg(feature = "highs")]
    assert!(stock.select::<game::pricing::Pricer>(None).is_ok());
    let original = loaders(&stock);
    let archive = project::pack(&original, LOADER_ID, ORDER, None).unwrap();
    let read =
        |file: &str, installed: &Loaders| project::read(file, Some(installed)).unwrap().state;

    // A host may give the stock implementation a different local name.
    // Both the worksheet and saved activity still use the same controls.
    let mut app = App::new();
    app.provide::<Provider>(Provider::new::<Parameters>(
        "alias",
        "Alias",
        "Reuse the stock form",
        stock.select::<Parameters>(None).unwrap().shared(),
    ));
    let mut alias = app.try_finish(|slots| stock.extend(slots)).unwrap();
    alias
        .set_preference(
            LOADER_ID,
            Parameters::ID,
            Preference::Provider("alias".into()),
        )
        .unwrap();
    assert!(
        open(&alias, ORDER)
            .query(Some(Orders::ID), None, "{}")
            .unwrap()
            .worksheet
            .is_some()
    );
    assert_eq!(
        read(&archive, &loaders(&alias)),
        ActivityCompatibility::Matching
    );

    let mut app = App::new().add(game::install_core).add(game::install_export);
    let id = stock.resolve(LOADER_ID, Parameters::ID, None).unwrap();
    app.provide::<Provider>(rate_only(id).preferred());
    let mut other = app.try_finish(Games::assemble).unwrap();
    assert_eq!(other.select::<Export>(None).unwrap().id(), EQUIPMENT);
    let replaced = loaders(&other);
    let form = replaced.configure(LOADER_ID, ORDER.into(), vec![]).unwrap();
    assert_eq!(form.fields.len(), 1);
    assert_eq!(form.fields[0].id, "rate");
    assert_eq!(read(&archive, &replaced), ActivityCompatibility::Unpinned);
    let repacked = project::pack(&replaced, LOADER_ID, ORDER, None).unwrap();
    assert_eq!(read(&repacked, &original), ActivityCompatibility::Unpinned);

    other
        .set_preference(LOADER_ID, Parameters::ID, Preference::Disabled)
        .unwrap();
    assert_eq!(
        read(&archive, &loaders(&other)),
        ActivityCompatibility::Matching
    );
}

#[test]
fn both_clients_use_the_selected_provider_and_never_restore_a_disabled_one() {
    let mut app = App::new().add(game::install);
    app.provide::<Provider>(rate_only("demand"));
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
    // A sheet for the stock editor cannot expose purchases or machines
    // behind a rate-only replacement or a disabled parameter service.
    for restricted in [&session, &disabled] {
        assert!(restricted.query(Some(Orders::ID), None, "{}").is_err());
        assert!(
            restricted
                .edited(
                    Orders::ID,
                    Some("standard"),
                    r#"{"kind":"set","group":"stress","row":"mill","values":{"capacity":"1"}}"#
                )
                .is_err()
        );
    }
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
