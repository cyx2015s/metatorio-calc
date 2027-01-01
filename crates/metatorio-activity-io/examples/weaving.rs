//! A standalone application composed of a catalog reader and one native plugin.
//! Run with cargo run -p metatorio-activity-io --example weaving.
//! The source format is the literal word "ribbon", one space and an integer.

use ecs_app::{App, order::Node};
use metatorio_activity_io::{
    Failure, Fidelity, Mode, Model, NativeProgram, Outcome,
    editor::{Change, Editor, FieldKind},
    loaders::{self, Loader, Loaders},
    project,
};
use metatorio_production::{ActivityTable, Program, Row};

#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
enum Resource {
    Ribbon,
    Loom(u8),
}

struct Weaving(Program<Resource, &'static str>);

fn demand(text: &str) -> Result<u16, Failure> {
    let token = text
        .strip_prefix("ribbon ")
        .ok_or_else(|| Failure::invalid("expected a ribbon order"))?;
    metres(token)
}

fn metres(token: &str) -> Result<u16, Failure> {
    token
        .parse()
        .map_err(|_| Failure::invalid("expected an integer in 0..=65535"))
}

impl Weaving {
    fn compile(demand: u16) -> Result<Self, String> {
        use Resource::*;
        // Each metre uses one minute on one loom. The two allowances are local.
        let mut b = ActivityTable::new();
        b.row(Ribbon, Row::Equal(demand.into()))?;
        b.row(Loom(1), Row::AtMost(3.))?;
        b.row(Loom(2), Row::AtMost(8.))?;
        b.activity("local", 1., [(Ribbon, 1.), (Loom(1), 1.)])?;
        b.activity("remote", 2., [(Ribbon, 1.), (Loom(2), 1.)])?;
        b.finish().map(Self)
    }
}

impl NativeProgram for Weaving {
    type Resource = Resource;
    type Activity = &'static str;
    fn model(&self) -> Model {
        Model {
            id: "weaving".into(),
            cost_unit: "coins/hour".into(),
            fidelity: Fidelity::Exact,
            assumptions: vec![],
        }
    }
    fn program(&self) -> &Program<Resource, &'static str> {
        &self.0
    }
    fn row(&self, r: &Resource) -> (String, String) {
        match r {
            Resource::Ribbon => ("ribbon".into(), "m/hour".into()),
            Resource::Loom(n) => (format!("loom-{n}"), "minutes/hour".into()),
        }
    }
    fn activity(&self, a: &&'static str) -> (String, String) {
        ((*a).into(), "m/hour".into())
    }
}

pub fn install(app: &mut App) {
    let loader = Loader::native("Weaving", "Two independent looms", |text, eval| {
        let compiled = Weaving::compile(demand(text)?).map_err(Failure::invalid)?;
        eval.native(&compiled)
    })
    .with_revision(&["looms/1", "ribbon-editor/1"])
    .with_example("Order seven metres", "ribbon 7");
    app.provide::<Loaders>(Node::new("weaving", loader));
    let editor = Editor::with_writer(
        |text, fields| {
            let length = demand(text)?;
            // Check the original token before a fractional order can round to
            // a whole metre. The shared numeric control still owns the form.
            let requested = fields.pending_value("length").map(metres);
            let mut display = f64::from(length);
            fields.number("length", "Ribbon", "m/hour", &mut display)?;
            requested.unwrap_or(Ok(length))
        },
        |length| Ok(format!("ribbon {length}")),
    );
    app.provide::<Editor>(Node::new("weaving", editor));
}

// The shell's contract test imports the real plugin without running this demo.
#[cfg_attr(test, allow(dead_code))]
fn main() {
    let loaders = App::new()
        .add(loaders::install)
        .add(install)
        .try_finish(Loaders::assemble)
        .unwrap();
    let order = "ribbon 7";
    let initial = loaders.configure("weaving", order.into(), vec![]).unwrap();
    assert!(initial.document.is_none() && initial.preview.is_none());
    assert_eq!(initial.fields[0].value, "7");
    assert!(matches!(&initial.fields[0].kind, FieldKind::Number { unit } if unit == "m/hour"));
    let edit = |value: &str| {
        let change = Change {
            id: "length".into(),
            value: value.into(),
        };
        loaders.configure("weaving", order.into(), vec![change])
    };
    let edited = edit("8").unwrap();
    assert_eq!(edited.document.as_deref(), Some("ribbon 8"));
    assert_eq!(edited.fields[0].value, "8");
    assert_eq!(edit("0").unwrap().document.as_deref(), Some("ribbon 0"));
    assert_eq!(
        edit("65535").unwrap().document.as_deref(),
        Some("ribbon 65535")
    );
    assert_eq!(edit("eight").unwrap_err().code, "invalid-change");
    for invalid in [
        "1.5",
        "11.0000000000000001",
        "7.99999999999999999",
        "-1",
        "65536",
    ] {
        assert_eq!(
            edit(invalid).unwrap_err().code,
            "invalid-model",
            "{invalid}"
        );
    }
    let preview = loaders
        .evaluate("weaving", order.into(), Mode::Preview, false)
        .unwrap();
    let reviewed = Some(preview.revision());
    let compiled = loaders
        .compile("weaving", order.into(), reviewed, false)
        .unwrap();
    assert_eq!(compiled.program().rows().len(), 3);
    assert_eq!(compiled.program().activities().len(), 2);

    let run = |order: &str| loaders.evaluate("weaving", order.into(), Mode::Full(None), false);
    let changed = run(edited.document.as_deref().unwrap()).unwrap();
    assert_eq!(changed.revision(), edited.preview.unwrap().revision());
    assert!(
        matches!(changed.outcome(), Outcome::Solved { cost, .. } if (*cost - 13.).abs() < 1e-7)
    );
    for (demand, expected) in [(1, 1.), (3, 3.), (7, 11.), (11, 19.)] {
        let report = run(&format!("ribbon {demand}")).unwrap();
        let Outcome::Solved { cost, .. } = report.outcome() else {
            panic!("expected a solution")
        };
        assert!((cost - expected).abs() < 1e-7);
        println!("order={demand} cost={cost}");
    }
    assert_eq!(run("ribbon 12").unwrap_err().code, "infeasible");
    assert_eq!(run("ribbon -5").unwrap_err().code, "invalid-model");

    // A second application without the native plugin can recover the exact
    // input text and solve the whole catalog, including the unused options.
    let package = project::pack(&loaders, "weaving", order, reviewed).unwrap();
    let other = Loaders::portable();
    let recovered = project::read(&package, Some(&other)).unwrap();
    assert_eq!(recovered.state, project::ActivityCompatibility::Missing);
    assert_eq!(recovered.source, order);
    let replay = other
        .evaluate("catalog", recovered.catalog, Mode::Full(None), false)
        .unwrap();
    assert_eq!(replay.revision(), preview.revision());
    let Outcome::Solved { cost, .. } = replay.outcome() else {
        panic!("expected a solution")
    };
    assert!((cost - 11.).abs() < 1e-7);
    println!("recovered '{order}' without the weaving plugin, cost={cost}");
}
