use ecs_app::App;
use metatorio_games::{
    Capability, Document, Empty, Game, Games, Operation, Preference, Provider, Request, Service,
    Source,
};
use serde::{Deserialize, Serialize};
use std::sync::Arc;

struct Textile(String);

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
        Ok(Self(source.document.to_owned()))
    }

    fn solve(&self, _: Empty) -> Result<impl Serialize, String> {
        Ok(&self.0)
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

impl Operation for Sample {
    type Document = Textile;
    type Input = Args;
    fn invoke<'a>(
        doc: &'a Textile,
        p: metatorio_games::Selected<'a, Self>,
        args: Args,
    ) -> Result<impl Serialize + 'a, String> {
        (p.provider)(doc, args.index)
    }
}

fn app() -> App {
    let mut app = App::new();
    app.provide::<Service>(Service::command::<Sample>("Sample", "Pick a thread"));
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
        fn solve(&self, [a, b]: Self::Solve) -> Result<impl Serialize, String> {
            Ok([self.0, a, b])
        }
    }

    let mut app = App::new();
    app.provide::<Game>(Game::document::<Order>("Order", "Resolve IDs"));
    app.provide::<Game>(Game::new("static", "Static", "No document"));
    let g = app.try_finish(Games::assemble).unwrap();
    assert_eq!(games().companion("loom").unwrap(), Some("yarn"));
    assert_eq!(g.companion("order").unwrap(), None);
    assert!(g.companion("static").is_err());
    assert!(g.companion("missing").is_err());
    let d = g
        .open(
            "order",
            Source {
                document: "",
                data: None,
            },
            "18446744073709551615",
        )
        .unwrap();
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
    app.provide::<Game>(Game::document::<Textile>("Loom", "Weave fabric"));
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
    g.set_preference("loom", "sample", Preference::Disabled)
        .unwrap();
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
