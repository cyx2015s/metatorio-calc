use ecs_app::App;
use metatorio_games::{
    Capability, Document, Empty, Game, GameSelection, Games, Operation, Preference, Provider,
    ReportView, Request, Service, Source, Writable,
};
use serde::Deserialize;
use std::sync::{Arc, Mutex};

struct Textile(String, Mutex<ReportView>);

impl Document for Textile {
    const GAME: &'static str = "loom";
    const DATA: Option<&'static str> = Some("yarn");
    type Selection = Empty;
    type Solve = Empty;

    fn open(
        _: &Games,
        _: &mut metatorio_games::Slots<'_>,
        source: Source<'_>,
        _: Empty,
    ) -> Result<Self, String> {
        assert_eq!(source.data.unwrap(), [255, 0, 3]);
        Ok(Self(source.document.to_owned(), Mutex::default()))
    }

    fn solve(&self, _: Empty) -> Result<impl metatorio_games::Response, String> {
        Ok(metatorio_games::present(&self.0, |_| {
            std::mem::take(&mut *self.1.lock().unwrap())
        }))
    }
}

impl Writable for Textile {
    fn save(&self) -> Result<String, String> {
        Ok(self.0.trim().to_owned())
    }
    fn selection(&self) -> Empty {
        Empty {}
    }
}

struct Sample;
impl Capability for Sample {
    const GAME: &'static str = "loom";
    const ID: &'static str = "sample";
    type Provider = dyn Fn(&Textile, usize) -> Result<&str, String> + Send + Sync;
}

#[derive(schemars::JsonSchema, Deserialize)]
struct Args {
    index: usize,
}

impl Operation<Textile> for Sample {
    type Input = Args;
    fn invoke<'a>(
        doc: &'a Textile,
        p: metatorio_games::Selected<'a, Self>,
        args: Args,
    ) -> Result<impl metatorio_games::Response + 'a, String> {
        (p.provider)(doc, args.index)
    }
}

fn app() -> App {
    let mut app = App::new();
    app.provide::<Service>(Service::command::<Textile, Sample>(
        "Sample",
        "Pick a thread",
    ));
    app.provide::<Provider>(
        Provider::new::<Sample>(
            "pick",
            "Pick",
            "Pick by ID",
            Arc::new(|d, i| {
                d.0.split(',')
                    .nth(i)
                    .ok_or_else(|| "out of bounds".to_owned())
            }),
        )
        .preferred(),
    );
    app
}

fn games() -> Games {
    let mut app = app();
    app.provide::<Game>(Game::document::<Textile>("Loom", "Weave fabric"));
    app.try_finish(Games::assemble).unwrap()
}

fn source() -> Source<'static> {
    Source {
        document: "red,green,blue",
        data: Some(&[255, 0, 3]),
    }
}

impl metatorio_games::Editable for Textile {
    type Draft<'a> = String;
    fn propose(
        &self,
        apply: impl FnOnce(&mut String) -> Result<(), String>,
    ) -> Result<Option<Self>, String> {
        let mut draft = self.0.clone();
        apply(&mut draft)?;
        Ok((draft != self.0).then_some(Self(draft, Mutex::default())))
    }
}

#[test]
fn worksheet_offers_keep_their_own_provider_across_unrelated_game_changes() {
    use metatorio_games::worksheet::{RowEdit, SheetGroup, SheetRow, Worksheet, WorksheetEditor};
    use metatorio_games::{Editor, Selected};

    struct Threads;
    impl Capability for Threads {
        const GAME: &'static str = Textile::GAME;
        const ID: &'static str = "threads";
        type Provider = ();
    }
    impl Editor<Textile> for Threads {
        type Change = Vec<RowEdit>;
        fn edit(
            _: &Textile,
            text: &mut String,
            _: Selected<'_, Self>,
            edits: Vec<RowEdit>,
        ) -> Result<(), String> {
            let mut remove = std::collections::HashSet::new();
            for edit in edits {
                let RowEdit::Remove { row, .. } = edit else {
                    return Err("remove only".into());
                };
                remove.insert(row);
            }
            *text = text
                .split(',')
                .filter(|id| !remove.contains(*id))
                .collect::<Vec<_>>()
                .join(",");
            Ok(())
        }
    }
    impl WorksheetEditor<Textile> for Threads {
        fn worksheet(doc: &Textile, _: Selected<'_, Self>) -> Result<Worksheet, String> {
            Ok(Worksheet {
                groups: vec![SheetGroup {
                    id: "colours".into(),
                    rows: doc
                        .0
                        .split(',')
                        .map(|id| SheetRow {
                            id: id.into(),
                            removable: true,
                            ..Default::default()
                        })
                        .collect(),
                    ..Default::default()
                }],
                ..Default::default()
            })
        }
    }

    let mut app = App::new();
    app.provide::<Game>(Game::writable::<Textile>("Loom", "Weave fabric"));
    app.provide::<Service>(Service::worksheet::<Textile, Threads>(
        "Threads",
        "Remove a colour",
    ));
    let shared = Arc::new(());
    for id in ["local", "alias"] {
        app.provide::<Provider>(Provider::new::<Threads>(
            id,
            id,
            "Thread editor",
            shared.clone(),
        ));
    }
    let games = app.try_finish(Games::assemble).unwrap();

    let remove = vec![RowEdit::Remove {
        group: "colours".into(),
        row: "green".into(),
    }];
    let mut view = ReportView::default();
    let local = || games.select::<Threads>(Some("local")).unwrap();
    view.propose(local(), "Remove green", &remove);
    // A stale address cannot rebind a proposal, even to another registration
    // of the same implementation.
    for (game, provider) in [("loom", "alias"), ("dye", "local"), ("loom", "missing")] {
        view.propose(local(), "Retarget", &remove);
        let edit = view.edits.last_mut().unwrap();
        edit.game = game.to_owned();
        edit.provider = provider.to_owned();
    }
    let mut extra = App::new();
    extra.provide::<Game>(Game::new("dye", "Dye", "Unrelated game"));
    let extended = extra.try_finish(|slots| games.extend(slots)).unwrap();
    let doc = extended.open(Textile::GAME, source(), "{}").unwrap();
    *doc.read::<Textile>().unwrap().1.lock().unwrap() = view;
    let query = doc.query(None, None, "{}").unwrap();
    let [offer]: [_; 1] = query.view.unwrap().edits.try_into().unwrap();
    let wire = serde_json::to_value(offer).unwrap();
    let next = doc
        .edited(
            wire["capability"].as_str().unwrap(),
            wire["provider"].as_str(),
            wire["input"].as_str().unwrap(),
        )
        .unwrap()
        .unwrap();
    assert_eq!(next.save().unwrap().document, "red,blue");
}

#[test]
fn copy_requires_an_installed_writer_but_no_services() {
    let request = GameSelection {
        game: "loom".into(),
        selection: None,
    };
    let wrong = Source {
        document: "",
        data: Some(b"the reader must not run"),
    };
    let read_only = games();
    let error = read_only.save_copy(wrong, &request).unwrap_err();
    assert!(error.contains("未安装原生文档保存入口"), "{error}");
    assert_eq!(
        read_only
            .open("loom", source(), "{}")
            .unwrap()
            .save()
            .unwrap_err(),
        error
    );

    let mut app = App::new();
    app.provide::<Game>(Game::writable::<Textile>("Loom", "Weave fabric"));
    let games = app.try_finish(Games::assemble).unwrap();
    let padded = Source {
        document: " red,green,blue\n",
        ..source()
    };
    let saved = games.save_copy(padded, &request).unwrap();
    assert_eq!(saved.document, source().document);
    assert_eq!(saved.selection, "{}");
    assert!(saved.warnings.is_empty());
    let missing_data = Source {
        data: None,
        ..padded
    };
    assert!(
        games
            .save_copy(missing_data, &request)
            .unwrap_err()
            .contains("yarn")
    );
    let bad_selection = GameSelection {
        selection: Some("[]".into()),
        ..request
    };
    assert!(games.save_copy(padded, &bad_selection).is_err());
    assert!(serde_json::from_str::<GameSelection>(r#"{"game":"loom","input":"{}"}"#).is_err());
}

#[cfg(feature = "cli")]
#[test]
fn missing_writer_is_reported_before_reading_any_input() {
    use metatorio_games::cli::{Command, DocumentArgs};
    let command = Command::GameCopy {
        source: DocumentArgs {
            game: "loom".into(),
            document: std::path::PathBuf::new(),
            data: None,
            selection: None,
        },
    };
    // An empty path would produce input-error in the same read as stdin.
    let error = command.execute(Ok(games())).unwrap_err();
    assert_eq!(error["code"], "game-error");
    assert!(
        error["message"]
            .as_str()
            .unwrap()
            .contains("未安装原生文档保存入口")
    );
}

#[test]
fn commands_borrow_native_contents_and_stay_pinned() {
    let mut g = games();
    let doc = g.open("loom", source(), "{}").unwrap();
    let req = Request {
        game: "loom".into(),
        selection: None,
        capability: Some("sample".into()),
        provider: None,
        input: Some(r#"{"index":1}"#.into()),
    };
    let one = g.execute(source(), &req).unwrap();
    assert_eq!(one.result, "green");
    assert_eq!(one.provider.as_deref(), Some("pick"));
    g.set_preference("loom", "sample", Preference::Disabled)
        .unwrap();
    let wrong = Source {
        document: "",
        data: Some(b"the reader must not run"),
    };
    assert!(g.execute(wrong, &req).unwrap_err().contains("禁用"));
    assert_eq!(
        doc.run(Some("sample"), None, r#"{"index":2}"#)
            .unwrap()
            .result,
        "blue"
    );
    assert_eq!(
        g.open("loom", source(), "{}")
            .unwrap()
            .run(None, None, "{}")
            .unwrap()
            .result,
        "red,green,blue"
    );
}

#[test]
fn every_command_has_a_matching_reader_and_strict_arguments() {
    let mut unbound = app();
    unbound.provide::<Game>(Game::new("loom", "Loom", "Missing reader"));
    assert!(
        unbound
            .try_finish(Games::assemble)
            .unwrap_err()
            .contains("文档")
    );
    let g = games();
    assert!(g.open("loom", source(), "[]").is_err());
    let d = g.open("loom", source(), "{}").unwrap();
    for bad in [
        "[1]",
        r#"{"index":0,"extra":true}"#,
        r#"{"index":0,"index":1}"#,
        r#"{"index":1e-500}"#,
        r#"{"index":2}ignored"#,
        r#"{"index":-1}"#,
    ] {
        assert!(d.run(Some("sample"), None, bad).is_err(), "{bad}");
    }
    let query = &g.descriptors()[0].capabilities[0];
    assert!(
        query
            .input_schema
            .as_ref()
            .unwrap()
            .pointer("/properties/index")
            .is_some()
    );
}

#[test]
fn companion_lookup_and_native_id_round_trip_do_not_require_a_provider() {
    struct Order(u64);
    impl Document for Order {
        const GAME: &'static str = "order";
        type Selection = u64;
        type Solve = [u64; 2];

        fn open(
            _: &Games,
            _: &mut metatorio_games::Slots<'_>,
            _: Source<'_>,
            id: u64,
        ) -> Result<Self, String> {
            Ok(Self(id))
        }
        fn solve(&self, [a, b]: Self::Solve) -> Result<impl metatorio_games::Response, String> {
            Ok([self.0, a, b])
        }
    }

    let mut app = App::new();
    let starter = "  order\r\n9007199254740993\n";
    app.provide::<Game>(Game::document::<Order>("Order", "Resolve IDs").with_example(starter));
    app.provide::<Game>(Game::new("static", "Static", "No document"));
    let g = app.try_finish(Games::assemble).unwrap();
    assert_eq!(games().companion("loom").unwrap(), Some("yarn"));
    assert_eq!(g.companion("order").unwrap(), None);
    assert!(g.companion("static").is_err());
    assert!(g.companion("missing").is_err());
    let selection = "18446744073709551615";
    let text = g.example("order", selection).unwrap();
    assert_eq!(text, starter);
    let source = Source {
        document: &text,
        data: None,
    };
    for invalid in ["{}", "[1]", "18446744073709551616"] {
        assert!(g.example("order", invalid).is_err());
        assert!(g.open("order", source, invalid).is_err());
    }
    let d = g.open("order", source, selection).unwrap();
    let reply = d
        .run(None, None, "[9223372036854775808,9223372036854775809]")
        .unwrap();
    let wire = serde_json::to_vec(&reply).unwrap();
    let output: serde_json::Value = serde_json::from_slice(&wire).unwrap();
    let ids: [u64; 3] = serde_json::from_value(output["result"].clone()).unwrap();
    assert_eq!(ids, [u64::MAX, 1 << 63, (1 << 63) + 1]);
    assert!(d.run(None, None, "[0,18446744073709551616]").is_err());
}

#[test]
fn native_readers_cannot_silently_skip_enabled_imports() {
    let mut app = app();
    app.provide::<Game>(Game::writable::<Textile>("Loom", "Weave fabric"));
    app.provide::<Provider>(
        Provider::new::<Sample>("dyed", "Dyed", "Read dyes", Arc::new(|_, _| Ok("dyed")))
            .prepare(|_| Err("unknown dye batch".into())),
    );
    let mut g = app.try_finish(Games::assemble).unwrap();
    let loaded = g.open("loom", source(), "{}");
    let err = loaded
        .err()
        .expect("active non-default imports must run too");
    assert!(
        err.contains("loom/sample/dyed") && err.contains("unknown dye batch"),
        "{err}"
    );
    let request = GameSelection {
        game: "loom".into(),
        selection: None,
    };
    assert_eq!(g.save_copy(source(), &request).unwrap_err(), err);
    g.set_preference("loom", "sample", Preference::Disabled)
        .unwrap();
    assert_eq!(
        g.save_copy(source(), &request).unwrap().document,
        source().document
    );
    let base = g.open("loom", source(), "{}").unwrap();
    assert_eq!(base.run(None, None, "{}").unwrap().result, "red,green,blue");
}

#[test]
fn unconsumed_import_slots_report_the_game_and_slot() {
    struct HostWidget;
    impl ecs_app::Slot for HostWidget {
        type Item = ();
    }
    let mut app = app();
    app.provide::<Game>(Game::document::<Textile>("Loom", "Weave fabric"));
    app.provide::<Provider>(
        Provider::new::<Sample>("dyed", "Dyed", "Read dyes", Arc::new(|_, _| Ok("dyed")))
            .prepare(|slots| slots.provide::<HostWidget>(())),
    );
    let g = app.try_finish(Games::assemble).unwrap();
    let err = g
        .open("loom", source(), "{}")
        .err()
        .expect("no reader consumes HostWidget");
    assert!(err.contains("HostWidget") && err.contains("loom"), "{err}");
}
