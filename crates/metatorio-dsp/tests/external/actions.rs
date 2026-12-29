//! A third-party editor reserves working equipment for the jet used by this
//! result. No built-in DSP editor, selection key or copy format is involved.
use super::*;
use metatorio_dsp::{
    Document, GAME,
    order::{Draft, Line},
    report::plan_editor,
};
use metatorio_games::{Capability, Editor, Preference, Selected, Service};
use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering::Relaxed},
};

const AUTO: &str = r#"{"automatic":true,"method":"full"}"#;

struct Reserve;
impl Capability for Reserve {
    const GAME: &'static str = GAME;
    const ID: &'static str = "reserve";
    type Provider = f64; // capacity allowance over measured utilization
}

#[derive(Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct Reservation {
    device: i32,
    measured: f64,
}

impl Editor for Reserve {
    type Document = Document;
    type Change = Reservation;

    fn edit(
        _: &Document,
        draft: &mut Draft,
        policy: Selected<'_, Self>,
        r: Reservation,
    ) -> Result<(), String> {
        draft.append_line(Line {
            kind: "jet".into(),
            choice: json!({"device":r.device}),
            max_machines: Some(r.measured * policy.provider),
        });
        Ok(())
    }
}

fn service(calls: Arc<AtomicUsize>) -> Service {
    plan_editor::<Reserve>("Reserve", "Reserve one more jet", move |_, plan, editor| {
        calls.fetch_add(1, Relaxed);
        if *editor.provider <= 0. {
            return Err("invalid allowance".into());
        }
        let extra = plan
            .lines
            .iter()
            .find(|r| !r.candidate.configured && r.candidate.line.kind == "jet");
        Ok(extra.map(|r| {
            (
                editor.label().into(),
                Reservation {
                    device: r.candidate.process.machine,
                    measured: r.machines,
                },
            )
        }))
    })
}

fn policy(id: &str, factor: f64) -> Provider {
    Provider::new::<Reserve>(id, id, "Reserve machines", Arc::new(factor))
}

pub(super) fn install(app: &mut App) {
    app.provide::<Service>(service(Arc::default()));
    app.provide::<Provider>(policy("measured", 1.).preferred());
}

#[test]
fn optional_editors_cannot_change_the_plan_or_rebind_open_documents() {
    let bare = games();
    let pure = open(&bare, project())
        .unwrap()
        .query(None, None, AUTO)
        .unwrap();
    assert!(pure.view.unwrap().edits.is_empty());
    assert!(
        bare.descriptors()[0]
            .capabilities
            .iter()
            .all(|c| !c.editor && c.id != "catalog")
    );
    let calls = Arc::new(AtomicUsize::new(0));
    let mut app = application(Jet::default());
    app.provide::<Service>(service(calls.clone()));
    app.provide::<Provider>(policy("double", 2.));
    app.provide::<Provider>(policy("broken", 0.));
    let mut g = app.try_finish(Games::assemble).unwrap();
    let descriptor = |g: &Games| {
        g.descriptors()
            .remove(0)
            .capabilities
            .into_iter()
            .find(|c| c.id == Reserve::ID)
            .unwrap()
    };
    assert!(descriptor(&g).editor);
    assert_eq!(descriptor(&g).default_provider, None);
    let query = |s: &Session| {
        let answer = s.query(None, None, AUTO).unwrap();
        assert_eq!(answer.raw, pure.raw);
        answer.view.unwrap()
    };
    let explicit = open(&g, project()).unwrap();
    assert!(query(&explicit).edits.is_empty());
    g.set_preference(GAME, Reserve::ID, Preference::Provider("double".into()))
        .unwrap();
    assert_eq!(descriptor(&g).default_provider.as_deref(), Some("double"));
    let active = open(&g, project()).unwrap();
    active.run(None, None, AUTO).unwrap();
    assert_eq!(
        calls.load(Relaxed),
        0,
        "raw solves do not construct optional reports"
    );
    let [edit]: [_; 1] = query(&active).edits.try_into().unwrap();
    assert_eq!(edit.capability, Reserve::ID);
    assert_eq!(edit.provider, "double");
    assert_eq!(
        serde_json::from_str::<Value>(&edit.input).unwrap(),
        json!({"device":4,"measured":2.})
    );
    g.set_preference(GAME, Reserve::ID, Preference::Disabled)
        .unwrap();
    assert!(descriptor(&g).unavailable.is_some());
    let disabled = open(&g, project()).unwrap();
    assert!(query(&disabled).edits.is_empty());
    assert!(query(&explicit).edits.is_empty());
    assert_eq!(calls.load(Relaxed), 1);
    let apply = |s: &Session| s.edited(&edit.capability, Some(&edit.provider), &edit.input);
    assert!(apply(&disabled).is_err());
    let changed = apply(&active).unwrap().unwrap();
    let saved: Value = serde_json::from_str(&changed.save().unwrap().document).unwrap();
    assert_eq!(saved["lines"][1]["max_machines"], 4.);
    assert_eq!(
        open(&bare, saved)
            .unwrap()
            .run(None, None, "{}")
            .unwrap()
            .result["objective"],
        10.5
    );
    assert!(
        changed
            .query(None, None, AUTO)
            .unwrap()
            .view
            .unwrap()
            .edits
            .is_empty()
    );
    assert_eq!(
        calls.load(Relaxed),
        2,
        "successor retained the installation"
    );
    g.set_preference(GAME, Reserve::ID, Preference::Provider("broken".into()))
        .unwrap();
    let rejected = query(&open(&g, project()).unwrap());
    assert!(rejected.edits.is_empty());
    assert!(
        rejected
            .notes
            .iter()
            .any(|n| n.contains("invalid allowance"))
    );
}

#[cfg(feature = "editors")]
#[test]
fn independent_offers_are_both_executable_regardless_of_registration_order() {
    use metatorio_dsp::tools::adopt;
    for reverse in [false, true] {
        let app = application(Jet::default());
        let app = if reverse {
            app.add(adopt::install).add(install)
        } else {
            app.add(install).add(adopt::install)
        };
        let mut g = app.try_finish(Games::assemble).unwrap();
        let view = |g: &Games| {
            open(g, project())
                .unwrap()
                .query(None, None, AUTO)
                .unwrap()
                .view
                .unwrap()
        };
        let session = open(&g, project()).unwrap();
        let [adopt, reserve]: [_; 2] = session
            .query(None, None, AUTO)
            .unwrap()
            .view
            .unwrap()
            .edits
            .try_into()
            .unwrap();
        assert_eq!(
            (adopt.capability.as_str(), adopt.provider.as_str()),
            ("adopt", "append")
        );
        assert_eq!(
            (reserve.capability.as_str(), reserve.provider.as_str()),
            (Reserve::ID, "measured")
        );
        // Either alternative must act independently on the same plan. The
        // external editor caps the device, the stock one just appends it.
        for (offer, cap) in [(adopt, Value::Null), (reserve, json!(2.))] {
            let updated = session
                .edited(&offer.capability, Some(&offer.provider), &offer.input)
                .unwrap()
                .unwrap();
            let saved: Value = serde_json::from_str(&updated.save().unwrap().document).unwrap();
            assert_eq!(saved["lines"].as_array().unwrap().len(), 2);
            assert_eq!(saved["lines"][0]["max_machines"], 0.5);
            assert_eq!(saved["lines"][1]["choice"]["device"], 4);
            assert_eq!(saved["lines"][1]["max_machines"], cap);
            assert_eq!(
                updated.run(None, None, "{}").unwrap().result["objective"],
                10.5
            );
        }
        g.set_preference(GAME, "adopt", Preference::Disabled)
            .unwrap();
        let [only]: [_; 1] = view(&g).edits.try_into().unwrap();
        assert_eq!(only.capability, Reserve::ID);
        g.set_preference(GAME, Reserve::ID, Preference::Disabled)
            .unwrap();
        g.set_preference(GAME, "adopt", Preference::Default)
            .unwrap();
        let [only]: [_; 1] = view(&g).edits.try_into().unwrap();
        assert_eq!(only.capability, "adopt");
    }
}
