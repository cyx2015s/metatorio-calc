//! Replace the producer without touching the extension that coats its inputs.
use super::*;
use metatorio_dsp::{
    Document,
    mechanism::{Capacity, Context, Direction, Draw, Mechanism, Port, Process, provider},
    vanilla::{Make, Manufacture},
};
use metatorio_dsp_logistics::{
    Transport,
    spray::{Choice, ID, Mode},
};
use metatorio_games::{Empty, Provider};
use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering},
};

#[cfg(feature = "editors")]
#[path = "replay.rs"]
mod replay;

fn bare() -> App {
    let app = App::new()
        .add(metatorio_dsp::contracts)
        .add(metatorio_dsp::pricing::install);
    #[cfg(feature = "editors")]
    let app = app.add(metatorio_dsp::tools::install);
    app
}

#[derive(serde::Deserialize, schemars::JsonSchema)]
struct Limits {
    enabled: bool,
    batches: f64,
}

struct Workshop(Arc<AtomicUsize>);

impl Mechanism for Workshop {
    type Choice = Make;
    type Settings = Limits;

    fn configure(&self, _: Context<'_>, config: &Limits) -> Result<Vec<Capacity>, String> {
        Ok(vec![Capacity {
            key: "fixture".into(),
            label: "专用夹具".into(),
            unit: "批/s".into(),
            maximum: config.batches,
        }])
    }

    fn generate(&self, _: Context<'_>, config: Option<Limits>) -> Result<Vec<Make>, String> {
        self.0.fetch_add(1, Ordering::Relaxed);
        Ok(if config.is_some_and(|c| c.enabled) {
            vec![Make {
                recipe: 1,
                machine: 6,
            }]
        } else {
            Vec::new()
        })
    }

    fn expand(&self, ctx: Context<'_>, choice: &Make) -> Result<Process, String> {
        let mut process = Manufacture.expand(ctx, choice)?;
        // Same ports, but two machine seconds, 1.5x power and a shared
        // fixture for every batch, including sprayed work.
        process.machine_seconds = 2.;
        process.work_multiplier = 1.5;
        process.draws.push(Draw {
            key: "fixture".into(),
            unit: "批/s".into(),
            amount: 1.,
        });
        Ok(process)
    }
}

fn workshop(enabled: bool, batches: f64) -> (Session, Arc<AtomicUsize>) {
    let calls = Arc::new(AtomicUsize::new(0));
    let mut app = bare();
    app.provide::<Provider>(provider(
        "make",
        "工作站",
        "受夹具限制",
        Workshop(calls.clone()),
    ));
    let session = configured(app, json!({"make":{"enabled":enabled,"batches":batches}}));
    (activate(&session), calls)
}

#[test]
fn a_coated_line_never_bypasses_the_installed_generator_or_its_capacity() {
    for (enabled, batches) in [(false, 20.), (true, 3.99)] {
        let (s, calls) = workshop(enabled, batches);
        for method in ["columns", "full"] {
            let err = s
                .run(
                    None,
                    None,
                    &json!({"automatic":true,"method":method}).to_string(),
                )
                .err();
            assert!(
                err.is_some(),
                "a hidden vanilla producer bypassed the workshop"
            );
        }
        assert_eq!(
            calls.load(Ordering::Relaxed),
            2,
            "one shared generator per planning run"
        );
    }
}

#[test]
fn selecting_coated_work_composes_the_chosen_power_time_and_draw_before_pricing() {
    let (s, calls) = workshop(true, 4.);
    let check = |r: &Value| {
        // Four coated batches cost 40 in feed, .4 in spray, .4 in coaters
        // and eight machines. Draw is 8*6*1.5*2.5 + .4*6 kW.
        assert!(
            (r["objective"].as_f64().unwrap() - 48.8).abs() < 1e-8,
            "{r}"
        );
        assert!(
            (r["rated_kw"].as_f64().unwrap() - 182.4).abs() < 1e-8,
            "{r}"
        );
        assert_eq!(r["lines"].as_array().unwrap().len(), 2);
    };
    for method in ["full", "columns"] {
        check(
            &s.run(
                None,
                None,
                &json!({"automatic":true,"method":method}).to_string(),
            )
            .unwrap()
            .result,
        );
    }
    assert_eq!(calls.load(Ordering::Relaxed), 2);
    #[cfg(feature = "editors")]
    {
        let [action]: [_; 1] = s
            .query(None, None, r#"{"automatic":true}"#)
            .unwrap()
            .view
            .unwrap()
            .edits
            .try_into()
            .unwrap();
        let changed = s
            .edited(&action.capability, Some(&action.provider), &action.input)
            .unwrap()
            .unwrap();
        let count = calls.load(Ordering::Relaxed);
        check(&changed.run(None, None, "{}").unwrap().result);
        assert_eq!(
            count,
            calls.load(Ordering::Relaxed),
            "replay needs expansion, not generation"
        );
    }
}

fn coated(recipe: i32, machine: i32) -> Choice {
    Choice::Manufacture {
        recipe,
        machine,
        points: 4,
        mode: Mode::Extra,
    }
}

#[test]
fn the_same_id_and_wire_shape_do_not_imply_the_same_choice_contract() {
    #[derive(serde::Serialize, serde::Deserialize, schemars::JsonSchema, PartialEq)]
    #[serde(transparent)]
    struct OtherBatch(Make);

    let s = order();
    let ctx = s.read::<Document>().unwrap().context();
    let foreign = OtherBatch(Make {
        recipe: 1,
        machine: 6,
    });
    assert_eq!(json!(foreign), json!({"recipe":1,"machine":6}));
    assert!(ctx.basis::<OtherBatch>(Make::KIND).is_err());
    assert!(ctx.basis::<Make>(Make::KIND).is_ok());
}

// Keep the installed choice contract and generator, but change the physics.
struct Alternative(fn(Context<'_>, &Make) -> Result<Process, String>);

impl Mechanism for Alternative {
    type Choice = Make;
    type Settings = Empty;

    fn generate(&self, ctx: Context<'_>, config: Option<Empty>) -> Result<Vec<Make>, String> {
        Manufacture.generate(ctx, config)
    }
    fn expand(&self, ctx: Context<'_>, choice: &Make) -> Result<Process, String> {
        (self.0)(ctx, choice)
    }
}

impl Alternative {
    fn app(self) -> App {
        let mut app = bare();
        app.provide::<Provider>(provider(Make::KIND, "替代制造", "独立的设备模型", self));
        app
    }
    fn session(self) -> Session {
        order_with(self.app())
    }
}

#[test]
fn auxiliary_feed_is_neither_lost_nor_automatically_coated() {
    let plain = Alternative(|ctx, choice| {
        let mut work = Manufacture.expand(ctx, choice)?;
        // The manufacturer consumes one extra unit of item 5 per batch,
        // distinct from any supply to the coater.
        work.ports.push(Port::plain(5, Direction::Feed, 1.));
        Ok(work)
    })
    .session();
    let automatic = r#"{"automatic":true}"#;
    let plan = plain.run(None, None, automatic).unwrap().result;
    assert!((plan["objective"].as_f64().unwrap() - 5. * (1. + 10. + 6.)).abs() < 1e-8);
    let ctx = plain.read::<Document>().unwrap().context();
    let manual = ctx
        .basis::<Choice>(ID)
        .unwrap()
        .expand(&coated(1, 6))
        .unwrap_err();
    let generated = activate(&plain).run(None, None, automatic).unwrap_err();
    for error in [manual, generated] {
        assert!(error.contains("端口"), "{error}");
    }
}

#[test]
fn a_make_based_on_sprayed_work_reports_the_cycle_in_both_directions() {
    let s = Alternative(|ctx, choice| {
        ctx.basis::<Choice>(ID)?
            .expand(&coated(choice.recipe, choice.machine))
    })
    .session();
    let ctx = s.read::<Document>().unwrap().context();
    let manual = ctx
        .basis::<Choice>(ID)
        .unwrap()
        .expand(&coated(1, 6))
        .unwrap_err();
    assert!(manual.contains("spray → make → spray"), "{manual}");
    let generated = activate(&s)
        .run(None, None, r#"{"automatic":true}"#)
        .unwrap_err();
    assert!(generated.contains("make → spray → make"), "{generated}");
}

#[test]
fn an_independent_coater_does_not_require_a_manufacturing_family() {
    let s = order_with(bare());
    let doc = s.read::<Document>().unwrap();
    let basis = doc.context().basis::<Choice>(ID).unwrap();
    let work = basis
        .expand(&Choice::Coat {
            item: 1,
            coater: 4,
            transport: Transport { belt: 3, stack: 1 },
            agent: 5,
            self_spray: false,
        })
        .unwrap();
    assert_eq!(work.ports[2].material.points, 4);
    assert!(basis.expand(&coated(1, 6)).unwrap_err().contains("make"));
    assert!(edit(&s, json!({"mode":"extra","agent":"5","belt":"3"})).is_err());
    assert!(settings(&s).is_null());
    assert!(s.query(Some("spray-settings"), None, "{}").is_err());
    assert!(doc.candidates(true).is_ok());
}
