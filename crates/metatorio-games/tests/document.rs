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

    fn open(_: &Games, source: Source<'_>, _: Empty) -> Result<Self, String> {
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
        p: &'a Self::Provider,
        args: Args,
    ) -> Result<impl Serialize + 'a, String> {
        p(doc, args.index)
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
    let d = g.open("loom", source(), "{}").unwrap();
    for bad in [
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
