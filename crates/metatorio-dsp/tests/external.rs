//! A game contributor built independently of all vanilla mechanisms and
//! the installation parser. IDs and quantities are entirely synthetic.
use ecs_app::App;
use metatorio_dsp::mechanism::{
    self, Capacity, Context, Direction, Draw, Mechanism, Port, Process,
};
use metatorio_games::{Games, Provider, Session, Source};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering},
};

fn catalog() -> Vec<u8> {
    let items=(1..=4).map(|id|json!({"id":id,"name":format!("Part {id}"),"stack":12,"fluid":false,"productive":false})).collect::<Vec<_>>();
    serde_json::to_vec(
        &json!({"format":metatorio_dsp::catalog::FORMAT,"items":items,"recipes":[],
        "fractionation":[],"veins":[],"technologies":[],
        "equipment":[{"item":3,"power":{"work_j_per_tick":1000,"idle_j_per_tick":0}},
                     {"item":4,"power":{"work_j_per_tick":2000,"idle_j_per_tick":10}}]}),
    )
    .unwrap()
}
fn project() -> Value {
    // The plugin generates the same capped device with +0.0 setup time.
    json!({"targets":[{"item":2,"per_second":4}],"supplies":[{"item":1,"cost":1},{"item":2,"cost":5}],
       "rules":{"parameters":{"jet":{"air":3}}},
       "lines":[{"kind":"jet","choice":{"device":3,"setup_seconds":-0.0},"max_machines":0.5}]})
}

fn open(g: &Games, d: Value) -> Result<Session, String> {
    g.open(
        "dsp",
        Source {
            document: &d.to_string(),
            data: Some(&catalog()),
        },
        "{}",
    )
}

// Deliberately omit deny_unknown_fields. Nested extension inputs still
// have to follow the same named-record contract as the outer envelope.
#[derive(Serialize, Deserialize, JsonSchema, PartialEq)]
struct Machine {
    device: i32,
    #[serde(default)]
    inverted: bool,
    #[serde(default)]
    setup_seconds: f64,
    #[serde(skip)]
    transient: u8,
}
#[derive(Deserialize, JsonSchema)]
struct Air {
    air: f64,
}

#[derive(Default)]
struct Jet {
    generations: Arc<AtomicUsize>,
    lossy: bool,
    wrong_unit: bool,
    air_from: Option<&'static str>,
    byproduct_points: Option<u8>,
}
impl Mechanism for Jet {
    type Choice = Machine;
    type Settings = Air;

    fn configure(&self, _: Context<'_>, s: &Air) -> Result<Vec<Capacity>, String> {
        Ok(vec![Capacity {
            key: "compressed".into(),
            label: "Air".into(),
            unit: "L/s".into(),
            maximum: s.air,
        }])
    }
    fn generate(&self, _: Context<'_>, _: Option<Air>) -> Result<Vec<Machine>, String> {
        self.generations.fetch_add(1, Ordering::Relaxed);
        Ok([3, 4]
            .map(|device| Machine {
                device,
                inverted: false,
                setup_seconds: 0.,
                transient: u8::from(self.lossy),
            })
            .into())
    }
    fn expand(&self, ctx: Context<'_>, m: &Machine) -> Result<Process, String> {
        let unit = if self.wrong_unit { "L/min" } else { "L/s" };
        let air = match self.air_from {
            Some(owner) => ctx.basis::<Machine>(owner)?.draw("compressed", unit, 1.)?,
            None => ctx.draw("compressed", unit, 1.)?,
        };
        Ok(self.shot(m, vec![air]))
    }
}

impl Jet {
    fn shot(&self, m: &Machine, draws: Vec<Draw>) -> Process {
        let (feed, product) = if m.inverted { (2, 1) } else { (1, 2) };
        // Three parts pass through and two return. Only one is consumed.
        let mut ports = vec![
            Port::plain(feed, Direction::Feed, 3.),
            Port::plain(feed, Direction::Return, 2.),
            Port::plain(product, Direction::Product, 1.),
        ];
        if let Some(points) = self.byproduct_points {
            let mut byproduct = Port::plain(4, Direction::Product, 2.);
            byproduct.material.points = points;
            ports.push(byproduct);
        }
        Process {
            work_multiplier: 1.,
            machine: m.device,
            title: "Jet".into(),
            unit: "shot".into(),
            method: None,
            site: None,
            machine_seconds: (if m.device == 3 { 0.5 } else { 1. }) + m.setup_seconds,
            ports,
            draws,
            approximation: None,
        }
    }
}

fn application(jet: Jet) -> App {
    let mut app = App::new().add(metatorio_dsp::contracts);
    app.provide::<Provider>(mechanism::provider(
        "jet",
        "Spray",
        "An independent contributor",
        jet,
    ));
    app
}

fn games() -> Games {
    application(Jet::default())
        .try_finish(Games::assemble)
        .unwrap()
}

#[cfg(all(feature = "editors", any(feature = "highs", feature = "microlp")))]
#[test]
fn a_worksheet_can_enable_all_machines_then_a_patch_can_disable_the_family() {
    use mechanism::{SettingsEditor, SettingsRow};
    use metatorio_dsp::tools::{parameters, worksheet};
    use metatorio_games::worksheet::SheetField;

    // No contract, a contract for any machine, or one specific model.
    struct Rental(Jet);
    impl Mechanism for Rental {
        type Choice = Machine;
        type Settings = Option<i32>;

        fn settings_editor(&self) -> Option<SettingsEditor<Self::Settings>> {
            Some(SettingsEditor::new(
                |_, current: Option<Option<i32>>| {
                    let id = current
                        .unwrap_or(Some(0))
                        .map(|id| id.to_string())
                        .unwrap_or_default();
                    Ok(Some(SettingsRow {
                        title: "Rental".into(),
                        description: "0 disables rental, blank allows any machine".into(),
                        fields: vec![SheetField::number("model", "Model", "", &id, true)],
                        lists: Default::default(),
                    }))
                },
                |_, values| match values["model"].as_str() {
                    "0" => Ok(None),
                    "" => Ok(Some(None)),
                    id => Ok(Some(Some(id.parse().map_err(|_| "Invalid machine")?))),
                },
            ))
        }

        fn generate(
            &self,
            ctx: Context<'_>,
            contract: Option<Self::Settings>,
        ) -> Result<Vec<Machine>, String> {
            let Some(model) = contract else {
                return Ok(Vec::new());
            };
            let mut machines = self.0.generate(ctx, None)?;
            machines.retain(|m| model.is_none_or(|id| m.device == id));
            Ok(machines)
        }

        fn expand(&self, _: Context<'_>, m: &Machine) -> Result<Process, String> {
            Ok(self.0.shot(m, vec![])) // The rental includes its air.
        }
    }

    let mut app = App::new()
        .add(metatorio_dsp::contracts)
        .add(worksheet::install)
        .add(parameters::install);
    app.provide::<Provider>(mechanism::provider(
        "rent",
        "Rental",
        "Jet rental",
        Rental(Jet::default()),
    ));
    let games = app.try_finish(Games::assemble).unwrap();
    let mut order = project();
    order["lines"] = json!([]);
    order["rules"]["parameters"] = json!({"rent":4});
    let restricted = open(&games, order).unwrap();
    let cost = |s: &Session| {
        s.run(None, None, r#"{"automatic":true,"method":"full"}"#)
            .unwrap()
            .result["objective"]
            .clone()
    };
    // Four parts cost 4 in feed and either four or two machine seconds.
    assert_eq!(cost(&restricted), 8.);
    let all = r#"[{"kind":"set","group":"mechanism:rent","row":"rent","values":{"model":""}}]"#;
    let enabled = restricted.edited("worksheet", None, all).unwrap().unwrap();
    assert_eq!(cost(&enabled), 6.);
    let saved = enabled.save().unwrap();
    let reopened = games
        .open(
            "dsp",
            Source {
                document: &saved.document,
                data: Some(&catalog()),
            },
            &saved.selection,
        )
        .unwrap();
    assert_eq!(cost(&reopened), 6.);
    assert!(reopened.edited("worksheet", None, all).unwrap().is_none());
    let disabled = reopened
        .edited(
            "parameters",
            None,
            r#"{"rules":{"parameters":{"rent":null}}}"#,
        )
        .unwrap()
        .unwrap();
    assert_eq!(cost(&disabled), 20.); // Only purchases remain.
}

#[test]
fn discovery_tracks_the_host_and_compiled_tool_set() {
    let shipped = App::new()
        .add(metatorio_dsp::install)
        .try_finish(Games::assemble)
        .unwrap();
    let core = App::new()
        .add(metatorio_dsp::install_core)
        .try_finish(Games::assemble)
        .unwrap();
    let installed =
        |g: &Games, id: &str| g.descriptors()[0].capabilities.iter().any(|c| c.id == id);
    assert_eq!(installed(&shipped, "catalog"), cfg!(feature = "browser"));
    assert!(!installed(&core, "catalog"));
    assert_eq!(installed(&shipped, "network"), cfg!(feature = "network"));
    assert!(!installed(&core, "network"));
    assert_eq!(
        installed(&shipped, "marginals"),
        cfg!(feature = "marginals")
    );
    assert!(!installed(&core, "marginals"));
    for id in ["trade", "parameters", "adopt"] {
        assert_eq!(installed(&shipped, id), cfg!(feature = "editors"));
        assert!(!installed(&core, id));
    }
}

#[cfg(feature = "editors")]
#[test]
fn the_installed_game_chooses_a_starter_the_user_can_actually_run() {
    use metatorio_games::Preference;
    let starter =
        |g: &Games| -> Value { serde_json::from_str(&g.example("dsp", "{}").unwrap()).unwrap() };
    let bare = App::new()
        .add(metatorio_dsp::install_base)
        .try_finish(Games::assemble)
        .unwrap();
    let mut interactive = App::new()
        .add(metatorio_dsp::install)
        .try_finish(Games::assemble)
        .unwrap();
    let manual = starter(&bare);
    assert!(!manual["lines"].as_array().unwrap().is_empty());
    let new = starter(&interactive);
    assert!(new["lines"].as_array().unwrap().is_empty());
    assert!(
        new["sites"]
            .as_array()
            .unwrap()
            .iter()
            .any(|s| s["positions"].is_null())
    );
    interactive
        .set_preference("dsp", "worksheet", Preference::Disabled)
        .unwrap();
    assert_eq!(starter(&interactive), manual);
    assert!(games().example("dsp", "{}").is_err());
}

#[cfg(feature = "browser")]
#[test]
fn a_catalog_alone_does_not_install_editors() {
    use metatorio_dsp::tools::browser;
    use metatorio_games::Preference;
    let mut g = application(Jet::default())
        .add(browser::install)
        .try_finish(Games::assemble)
        .unwrap();
    assert!(
        g.descriptors()[0]
            .capabilities
            .iter()
            .all(|c| !c.is_editor())
    );
    let read = |g: &Games| {
        open(g, project())
            .unwrap()
            .run(Some("catalog"), None, r#"{"query":"Part 4"}"#)
    };
    assert_eq!(read(&g).unwrap().result["items"][0]["item"]["id"], 4);
    g.set_preference("dsp", "catalog", Preference::Disabled)
        .unwrap();
    assert!(read(&g).is_err());
    assert!(open(&g, project()).unwrap().save().is_ok());
}

#[cfg(feature = "editors")]
#[test]
fn rejected_edits_and_noops_leave_the_original_world_unchanged() {
    use metatorio_dsp::{
        Document,
        order::{Supply, Target},
    };
    let g = application(Jet::default())
        .add(metatorio_dsp::tools::trade::install)
        .try_finish(Games::assemble)
        .unwrap();
    let session = open(&g, project()).unwrap();
    let doc = session.read::<Document>().unwrap();
    let entity = doc.project().world().iter::<Target>().next().unwrap().0;
    let schema = session.run(Some("trade"), None, "{}").unwrap().result;
    assert!(
        schema["properties"]["item"]["oneOf"][0]["title"]
            .as_str()
            .unwrap()
            .contains("Part")
    );
    let edit = |action: &str| session.edited("trade", None, action);
    assert!(edit(r#"{"item":"2","action":"remove_target"}"#).is_err());
    assert!(
        edit(r#"{"item":"2","action":"deliver","per_second":4}"#)
            .unwrap()
            .is_none()
    );
    let changed = edit(r#"{"item":"2","action":"deliver","per_second":2}"#)
        .unwrap()
        .unwrap();
    assert_eq!(
        doc.project()
            .world()
            .get::<Target>(entity)
            .unwrap()
            .per_second,
        4.
    );
    let next = changed.read::<Document>().unwrap();
    assert!(std::ptr::eq(doc.catalog(), next.catalog()));
    assert_eq!(
        next.project()
            .world()
            .get::<Target>(entity)
            .unwrap()
            .per_second,
        2.
    );
    let bought = changed
        .edited(
            "trade",
            None,
            r#"{"item":"1","action":"buy","unit_cost":0,"per_second":0}"#,
        )
        .unwrap()
        .unwrap();
    let reopened = open(
        &g,
        serde_json::from_str(&bought.save().unwrap().document).unwrap(),
    )
    .unwrap();
    let d = reopened.read::<Document>().unwrap();
    assert_eq!(d.project().world().iter::<Supply>().count(), 2);
    let input = d
        .project()
        .world()
        .iter::<Supply>()
        .find(|(_, s)| s.item == 1)
        .unwrap()
        .1;
    assert_eq!((input.cost, input.max_per_second), (0., Some(0.)));
}

#[test]
fn a_matching_signature_cannot_erase_an_input_or_substitute_a_unit() {
    let g = games();
    for wrong in [json!([3, false]), json!({"device":3,"ignored":1})] {
        let mut p = project();
        p["lines"][0]["choice"] = wrong;
        assert!(open(&g, p).is_err());
    }
    let mut d = project();
    d["rules"]["parameters"]["jet"]["extra"] = json!(true);
    assert!(open(&g, d).is_err());
    let mut d = project();
    d["rules"] = json!({});
    assert!(open(&g, d).err().unwrap().contains("compressed"));
    let bad = application(Jet {
        wrong_unit: true,
        ..Default::default()
    })
    .try_finish(Games::assemble)
    .unwrap();
    assert!(open(&bad, project()).err().unwrap().contains("单位"));
}

#[test]
fn independent_jets_cannot_appropriate_one_anothers_compressed_air() {
    let install = |air_from| {
        let mut app = application(Jet {
            air_from,
            ..Default::default()
        });
        app.provide::<Provider>(mechanism::provider(
            "other",
            "Other",
            "Independent supply",
            Jet::default(),
        ));
        app.try_finish(Games::assemble).unwrap()
    };
    let games = install(None);
    let shared = install(Some("other"));
    let mut order = project();
    order["rules"]["parameters"] = json!({"other":{"air":3}});
    assert!(
        open(&games, order.clone())
            .err()
            .unwrap()
            .contains("compressed")
    );
    // An explicit basis may lend capacity. Saving that agreement protects
    // against rebinding to equal numbers from another owner.
    order["rules"]["parameters"]["jet"] = json!({"air":3});
    let bound = open(&shared, order.clone())
        .unwrap()
        .save()
        .unwrap()
        .document;
    let mut bound: Value = serde_json::from_str(&bound).unwrap();
    assert!(open(&games, bound.clone()).err().unwrap().contains("容量"));
    bound["schema_version"]["requires"] = json!(["line-replay"]);
    bound["lines"][0]["replay"]["draws"] = json!([["compressed", "L/s", 1., 3.]]);
    assert!(open(&games, bound).is_err()); // The old proof has two possible owners.

    order["rules"]["parameters"]["jet"] = json!({"air":1});
    order["lines"]
        .as_array_mut()
        .unwrap()
        .push(json!({"kind":"other","choice":{"device":3}}));
    let session = open(&games, order).unwrap();
    let saved = serde_json::from_str(&session.save().unwrap().document).unwrap();
    let reopened = open(&games, saved).unwrap();
    #[cfg(any(feature = "microlp", feature = "highs"))]
    {
        let result = reopened
            .run(None, None, r#"{"method":"full"}"#)
            .unwrap()
            .result;
        assert_eq!(result["objective"], 6.);
        for (kind, used) in [("jet", 1.), ("other", 3.)] {
            let loads = result["capacities"].as_array().unwrap();
            let limit = loads
                .iter()
                .find(|l| l["owner"]["mechanism"] == kind)
                .unwrap();
            assert_eq!(limit["used"], used);
        }
    }
    assert_eq!(
        reopened.save().unwrap().document,
        session.save().unwrap().document
    );
}

#[test]
fn setup_time_distinguishes_jet_choices_but_signed_zero_does_not() {
    let g = games();
    let mut order = project();
    order["lines"]
        .as_array_mut()
        .unwrap()
        .push(json!({"kind":"jet","choice":{"device":3,"inverted":false}}));
    assert!(open(&g, order.clone()).err().unwrap().contains("重复产线"));

    order["lines"][1]["choice"]["setup_seconds"] = json!(0.25);
    let session = open(&g, order).unwrap();
    let doc = session.read::<metatorio_dsp::Document>().unwrap();
    let choices = doc.candidates(true).unwrap();
    let jets: Vec<_> = choices
        .candidates
        .iter()
        .filter(|c| c.process.machine == 3)
        .map(|c| (c.configured, c.process.machine_seconds, c.line.max_machines))
        .collect();
    assert_eq!(jets, [(true, 0.5, Some(0.5)), (true, 0.75, None)]);
}

#[cfg(any(feature = "microlp", feature = "highs"))]
#[test]
fn manual_run_respects_machine_seconds_and_keeps_the_return_loop() {
    let s = open(&games(), project()).unwrap();
    let a = s.run(None, None, "{}").unwrap().result;
    assert_eq!(a["active_machines"], 0.5);
    assert_eq!(a["rated_kw"], 30.);
    assert_eq!(a["objective"], 16.5);
    assert_eq!(a["balances"][0]["feed"], 3.);
    assert_eq!(a["balances"][0]["returned"], 2.);
    assert_eq!(a["balances"][0]["purchase"], 1.);
    assert_eq!(a["capacities"][0]["used"], 1.);
    assert_eq!(a["recirculated"], json!([{"item":1,"points":0}]));
    assert_eq!(a["startup_blocked"], json!([]));
}

#[cfg(feature = "highs")]
fn with_line_editor(jet: Jet) -> App {
    #[cfg(not(feature = "editors"))]
    use actions::install;
    #[cfg(feature = "editors")]
    use metatorio_dsp::tools::adopt::install;
    application(jet).add(install)
}

#[cfg(feature = "highs")]
fn apply_offer(doc: &Session, offer: &metatorio_games::ProposedEdit) -> Session {
    doc.edited(&offer.capability, Some(&offer.provider), &offer.input)
        .unwrap()
        .expect("the offered change must affect the order")
}

#[cfg(feature = "highs")]
fn saved_order(doc: &Session) -> Value {
    serde_json::from_str(&doc.save().unwrap().document).unwrap()
}

#[cfg(feature = "highs")]
#[test]
fn startup_uses_the_selected_material_loop_and_follows_adoption() {
    // Two opposite Jet cycles yield four by-products. Neither Part 1 nor
    // Part 2 is purchased unless there is a separate delivery of Part 2.
    let games = with_line_editor(Jet {
        byproduct_points: Some(0),
        ..Jet::default()
    })
    .add(metatorio_dsp::pricing::install)
    .try_finish(Games::assemble)
    .unwrap();
    let mut order = project();
    order["targets"] = json!([{"item":4,"per_second":4}]);
    order["lines"]
        .as_array_mut()
        .unwrap()
        .push(json!({"kind":"jet","choice":{"device":4,"inverted":true}}));
    for method in ["full", "columns"] {
        let doc = open(&games, order.clone()).unwrap();
        let input = json!({"method":method,"automatic":true}).to_string();
        let report = doc.run(None, None, &input).unwrap().result;
        assert_eq!(report["active_machines"], 1.5);
        assert_eq!(report["objective"], 1.5);
        assert_eq!(report["lines"].as_array().unwrap().len(), 2);
        let waiting = report["startup_blocked"].as_array().unwrap();
        assert_eq!(waiting.len(), 2);
        for row in waiting {
            let line = &report["lines"][row["line"].as_u64().unwrap() as usize];
            let id = if line["candidate"]["process"]["machine"] == 3 {
                1
            } else {
                2
            };
            assert_eq!(row["missing"], json!([{"item":id,"points":0}]));
        }
        let preview = doc.query(None, None, &input).unwrap().view.unwrap();
        assert!(preview.tables.iter().any(|t| {
            t.total == 2
                && ["Part 1", "Part 2"].iter().all(|part| {
                    t.rows.iter().any(|r| {
                        r.cells.iter().any(|s| s == part) && r.cells.iter().any(|s| s == "Jet")
                    })
                })
        }));

        // One extra delivery makes an actual feed necessary. The .5 cap
        // forces the optimizer to select an additional forward Jet.
        let mut next = order.clone();
        next["targets"]
            .as_array_mut()
            .unwrap()
            .push(json!({"item":2,"per_second":1}));
        let doc = open(&games, next).unwrap();
        let preview = doc.query(None, None, &input).unwrap().view.unwrap();
        let [offer] = preview.edits.as_slice() else {
            panic!("expected a single add-lines offer")
        };
        let changed = apply_offer(&doc, offer);
        let reopened = open(&games, saved_order(&changed)).unwrap();
        let actual = reopened.run(None, None, "{}").unwrap().result;
        assert_eq!(actual["lines"].as_array().unwrap().len(), 3);
        let balance = |id: i32| {
            actual["balances"]
                .as_array()
                .unwrap()
                .iter()
                .find(|b| b["item"] == id && b["points"] == 0)
                .unwrap()
        };
        assert_eq!(balance(1)["purchase"], 1.);
        assert_eq!(balance(2)["target"], 1.);
        assert_eq!(balance(4)["product"], 4.);
        assert_eq!(actual["startup_blocked"], json!([]));
    }
}

#[cfg(all(feature = "highs", feature = "marginals"))]
#[test]
fn shared_air_is_priced_in_its_declared_unit() {
    let games = application(Jet::default())
        .add(metatorio_dsp::tools::prices::install)
        .try_finish(Games::assemble)
        .unwrap();
    let mut order = project();
    order["rules"]["allow_surplus"] = json!([2]);
    let input = r#"{"automatic":true}"#;
    let report = open(&games, order.clone())
        .unwrap()
        .run(Some("marginals"), None, input)
        .unwrap()
        .result;
    assert_eq!(report["objective"], 10.5);
    assert_eq!(report["dual_objective"], 10.5);
    let constraint = |key: Value| {
        report["constraints"]
            .as_array()
            .unwrap()
            .iter()
            .find(|c| c["key"] == key)
            .unwrap()
    };
    let air = constraint(
        json!({"capacity":{"owner":{"mechanism":"jet"},"key":"compressed","unit":"L/s"}}),
    );
    assert_eq!(air["unit"], "L/s");
    assert_eq!(air["net"], 3.);
    assert_eq!(air["price"], -3.);
    // An extra half of device 3 replaces one whole device 4 at the same air usage.
    let limit = constraint(json!({"line_limit":0}));
    assert_eq!(limit["net"], 0.5);
    assert_eq!(limit["upper"], 0.5);
    assert_eq!(limit["price"], -1.);
    let product = constraint(json!({"material":{"item":2,"points":0}}));
    assert_eq!(product["net"], 4.);
    assert_eq!(product["lower"], 4.);
    assert!(product["upper"].is_null());
    assert_eq!(product["price"], 5.);
    // Another 0.25 L/s replaces a purchase by the second machine.
    order["rules"]["parameters"]["jet"]["air"] = json!(3.25);
    let next = open(&games, order)
        .unwrap()
        .run(None, None, input)
        .unwrap()
        .result;
    assert_eq!(
        next["objective"],
        10.5 + 0.25 * air["price"].as_f64().unwrap()
    );
}

#[cfg(all(feature = "highs", feature = "network"))]
#[test]
fn network_keeps_independent_lines_and_routes_only_the_unreturned_feed() {
    use metatorio_dsp::tools::network::{Network, install};

    let mut app = application(Jet::default())
        .add(metatorio_dsp::pricing::install)
        .add(install);
    app.provide::<Provider>(Provider::new::<Network>(
        "incomplete",
        "Incomplete",
        "Drops the second Jet",
        Arc::new(|_, _| Ok(vec![Some(0)])),
    ));
    let session = open(&app.try_finish(Games::assemble).unwrap(), project()).unwrap();
    let input = r#"{"automatic":true,"method":"columns"}"#;
    let run = |id| session.run(Some("network"), Some(id), input);
    let report = run("attribution").unwrap().result;
    let plan = &report["plan"];
    assert_eq!(plan["objective"], 10.5);
    assert_eq!(plan["balances"][0]["feed"], 9.);
    assert_eq!(plan["balances"][0]["returned"], 6.);
    assert_eq!(report["line_zones"], json!([0, 1]));
    // Both lines are called "Jet". The configured one runs once, the
    // other twice. Incoming quantities are 1 + 2, never their gross 3 + 6.
    let routes = report["shipments"].as_array().unwrap();
    assert_eq!(routes.len(), 5);
    for (line, amount) in [(0, 1.), (1, 2.)] {
        assert!(routes.iter().any(|edge| edge["from"] == "purchase"
            && edge["to"] == json!({"line":line})
            && edge["per_second"] == amount
            && edge["material"] == json!({"item":1,"points":0})));
    }
    assert!(routes.iter().any(|edge| edge["from"] == "purchase"
        && edge["to"] == "delivery"
        && edge["per_second"] == 1.
        && edge["material"] == json!({"item":2,"points":0})));
    assert!(run("incomplete").unwrap_err().contains("实际产线"));
}

#[cfg(feature = "highs")]
#[path = "external/actions.rs"]
mod actions;

#[cfg(feature = "highs")]
#[test]
fn surplus_on_a_delivery_is_not_a_return_or_a_license_to_discard_coated_goods() {
    let mut order = project();
    order["targets"] = json!([{"item":2,"per_second":1},{"item":4,"per_second":1}]);
    order["supplies"] = json!([{"item":1,"cost":1,"max_per_second":1}]);
    let host = |points| {
        application(Jet {
            byproduct_points: Some(points),
            ..Jet::default()
        })
        .add(metatorio_dsp::pricing::install)
        .try_finish(Games::assemble)
        .unwrap()
    };
    let plain = host(0);
    let coated = host(2);
    let exact = open(&plain, order.clone()).unwrap();
    order["rules"]["allow_surplus"] = json!([4]);
    let minimum = open(&plain, order.clone()).unwrap();
    // No demand for raw 4. Producing 4 with points still needs a real sink.
    order["targets"] = json!([{"item":2,"per_second":1}]);
    let no_sink = open(&coated, order).unwrap();
    for method in ["full", "columns"] {
        let options = json!({"automatic":true,"method":method}).to_string();
        let run = |s: &Session| s.run(None, None, &options).map(|r| r.result);
        for (blocked, material) in [(&exact, "Part 4"), (&no_sink, "Part 4 · 2 点")] {
            let error = run(blocked).unwrap_err();
            assert!(
                error.contains(&metatorio_solver::Error::Infeasible.to_string()),
                "{method}: {error}"
            );
            assert!(error.contains(material) && error.contains("2/s"), "{error}");
        }
        let answer = run(&minimum).unwrap();
        assert_eq!(answer["objective"], 1.5);
        let balances = &answer["balances"];
        assert_eq!(balances[0]["purchase"], 1.);
        assert_eq!(balances[0]["returned"], 2.);
        assert_eq!(balances[0]["surplus"], 0.);
        assert_eq!(balances[2]["item"], 4);
        assert_eq!(balances[2]["target"], 1.);
        assert_eq!(balances[2]["product"], 2.);
        assert_eq!(balances[2]["surplus"], 1.);
    }
}

#[path = "external/analysis.rs"]
mod analysis;

#[path = "external/composition.rs"]
mod composition;

#[path = "external/replay.rs"]
mod replay;

fn blocked_order() -> Value {
    let mut order = project();
    order["lines"] = json!([]);
    order["supplies"] = json!([]);
    order["rules"]["machines"] = json!([]);
    order
}

#[cfg(any(feature = "microlp", feature = "highs"))]
#[test]
fn a_missing_line_then_missing_feed_then_shared_site_limit_can_be_repaired() {
    let app = application(Jet::default()).add(metatorio_dsp::vanilla::install);
    #[cfg(feature = "highs")]
    let app = app.add(metatorio_dsp::pricing::install);
    let games = app.try_finish(Games::assemble).unwrap();
    let mut data: Value = serde_json::from_slice(&catalog()).unwrap();
    data["veins"] = json!([{"id":1,"name":"Ore","product":1,"mining_ticks":60}]);
    for (i, period) in [120, 60].into_iter().enumerate() {
        data["equipment"][i]["miner"] = json!({"source":"vein","period_ticks":period});
    }
    let data = serde_json::to_vec(&data).unwrap();
    let solve = |order: &Value, automatic: bool| {
        let session = games
            .open(
                "dsp",
                Source {
                    document: &order.to_string(),
                    data: Some(&data),
                },
                "{}",
            )
            .unwrap();
        session
            .run(None, None, &json!({"automatic":automatic}).to_string())
            .map(|r| r.result)
    };
    let mut order = json!({
        "targets":[{"item":2,"per_second":4}],
        "rules":{"parameters":{"jet":{"air":4}}}
    });
    let manual = solve(&order, false).unwrap_err();
    assert!(
        manual.contains("Part 2") && manual.contains("自动规划"),
        "{manual}"
    );
    let missing = solve(&order, true).unwrap_err();
    assert!(
        missing.contains("Part 1") && missing.contains("4/s"),
        "{missing}"
    );

    // The two drills provide at most 6/s together. Four shots need 12/s
    // gross but return 8/s, leaving exactly 2/s for direct delivery.
    order["sites"] = json!([{"id":"North","positions":1,"deposit":{
        "kind":"ore","vein":1,"coverage":[{"machine":3,"nodes":6},{"machine":4,"nodes":6}]
    }}]);
    order["targets"]
        .as_array_mut()
        .unwrap()
        .push(json!({"item":1,"per_second":3}));
    let capped = solve(&order, true).unwrap_err();
    for fact in ["North", "Part 1", "7/s", "6/s"] {
        assert!(capped.contains(fact), "{capped}");
    }
    order["supplies"] = json!([{"item":1,"cost":1,"max_per_second":1}]);
    let repaired = solve(&order, true).unwrap();
    let ore = repaired["balances"]
        .as_array()
        .unwrap()
        .iter()
        .find(|b| b["item"] == 1 && b["points"] == 0)
        .unwrap();
    // Tiny basis roundoff (e.g. 1.0000000000000004 on microlp) is not a
    // different purchase. Check the four independently derived rates.
    for (field, expected) in [
        ("feed", 12.),
        ("returned", 8.),
        ("product", 6.),
        ("purchase", 1.),
    ] {
        let actual = ore[field].as_f64().unwrap();
        assert!(
            (actual - expected).abs() <= 16. * f64::EPSILON * expected,
            "{field}: {actual} != {expected}"
        );
    }
    assert_eq!(ore["target"], 3.);
}

#[test]
fn unavailable_backends_precede_candidate_generation_and_infeasibility() {
    use metatorio_solver::{Error, LpSolver};

    let jet = Jet::default();
    let generations = jet.generations.clone();
    let app = application(jet);
    #[cfg(feature = "marginals")]
    let app = app.add(metatorio_dsp::tools::prices::install);
    let games = app.try_finish(Games::assemble).unwrap();
    let session = open(&games, blocked_order()).unwrap();
    for solver in LpSolver::ALL {
        let input = json!({"automatic":true,"solver":solver}).to_string();
        let check = |tool| {
            let before = generations.load(Ordering::Relaxed);
            let error = session.run(tool, None, &input).unwrap_err();
            let generated = generations.load(Ordering::Relaxed) - before;
            if solver.is_available() {
                let (status, hint) = error.split_once('\n').unwrap();
                assert_eq!(status, Error::Infeasible.to_string());
                assert!(hint.contains("Part 2"), "{hint}");
                assert_eq!(generated, 1);
            } else {
                assert_eq!(error, solver.unavailable_reason());
                assert_eq!(generated, 0);
            }
        };
        check(None);
        #[cfg(feature = "marginals")]
        check(Some("marginals"));
    }
}

#[cfg(not(feature = "highs"))]
#[test]
fn an_uncompiled_column_request_does_not_start_generation() {
    let jet = Jet::default();
    let generations = jet.generations.clone();
    let games = application(jet).try_finish(Games::assemble).unwrap();
    let session = open(&games, project()).unwrap();
    let input = r#"{"automatic":true,"solver":"highs","method":"columns"}"#;
    assert!(
        session
            .run(None, None, input)
            .unwrap_err()
            .contains("HiGHS")
    );
    assert_eq!(generations.load(Ordering::Relaxed), 0);
}

#[cfg(feature = "highs")]
mod pricing {
    use super::*;
    use metatorio_dsp::pricing::Pricing;

    #[test]
    fn requested_pricing_must_be_available_before_any_candidates_are_generated() {
        let jet = Jet::default();
        let generations = jet.generations.clone();
        let mut games = application(jet)
            .add(metatorio_dsp::pricing::install)
            .try_finish(Games::assemble)
            .unwrap();

        // Even an impossible order must report an unavailable service first.
        let blocked = blocked_order();
        let reject = |host: &Games, method: &str, pricing: Option<&str>| {
            let session = open(host, blocked.clone()).unwrap();
            let input = json!({"automatic":true,"method":method,"pricing":pricing});
            let error = session.run(None, None, &input.to_string()).unwrap_err();
            assert_eq!(error, host.resolve("dsp", "pricing", pricing).unwrap_err());
            assert_eq!(generations.load(Ordering::Relaxed), 0);
        };
        reject(&games, "default", Some("typo"));
        games
            .set_preference("dsp", "pricing", metatorio_games::Preference::Disabled)
            .unwrap();
        reject(&games, "columns", None);
        reject(&games, "default", Some("throughput"));

        let fallback = open(&games, project())
            .unwrap()
            .run(None, None, r#"{"automatic":true}"#)
            .unwrap()
            .result;
        assert_eq!(generations.load(Ordering::Relaxed), 1);
        assert_eq!(fallback["column_generation"], false);
        assert_eq!(fallback["objective"], 10.5);
    }

    #[test]
    fn independent_reverse_scan_respects_shared_cap_machine_limit_and_replay() {
        let calls = Arc::new(AtomicUsize::new(0));
        let heard = calls.clone();
        let mut app = with_line_editor(Jet::default());
        app.provide::<Provider>(
            Provider::new::<Pricing>(
                "reverse",
                "Reverse",
                "One improving choice at a time",
                Arc::new(move |_, round| {
                    heard.fetch_add(1, Ordering::Relaxed);
                    let mut last = None;
                    for (key, _) in round.omitted() {
                        if round.reduced_cost(key)? < 0. {
                            last = Some(key);
                        }
                    }
                    Ok(last.into_iter().collect())
                }),
            )
            .preferred(),
        );
        app.provide::<Provider>(Provider::new::<Pricing>(
            "stop",
            "Stop",
            "False certificate",
            Arc::new(|_, _| Ok(vec![])),
        ));
        let g = app.try_finish(Games::assemble).unwrap();
        let doc = open(&g, project()).unwrap();
        let solve = |o: &str| doc.run(None, None, o).map(|r| r.result);
        let full = solve(r#"{"automatic":true,"method":"full"}"#).unwrap();
        assert_eq!(calls.load(Ordering::Relaxed), 0);
        let columns = solve(r#"{"automatic":true}"#).unwrap();
        assert!(calls.load(Ordering::Relaxed) > 0);
        assert_eq!(columns["pricing"], "reverse");
        assert_eq!(columns["candidates"], 2);
        assert_eq!(columns["lines"][0]["machines"], 0.5);
        assert_eq!(columns["objective"], 10.5);
        assert_eq!(columns["capacities"][0]["used"], 3.);
        for field in [
            "objective",
            "rated_kw",
            "active_machines",
            "balances",
            "capacities",
        ] {
            assert_eq!(columns[field], full[field]);
        }
        let [proposed]: [_; 1] = doc
            .query(None, None, r#"{"automatic":true}"#)
            .unwrap()
            .view
            .unwrap()
            .edits
            .try_into()
            .unwrap();
        let pricing_before = calls.load(Ordering::Relaxed);
        let changed = apply_offer(&doc, &proposed);
        assert_eq!(
            calls.load(Ordering::Relaxed),
            pricing_before,
            "adoption must not price twice"
        );
        let saved = saved_order(&changed);
        assert_eq!(saved["lines"].as_array().unwrap().len(), 2);
        assert_eq!(saved["lines"][0]["max_machines"], 0.5);
        assert_eq!(saved["lines"][1]["choice"]["device"], 4);
        let reopened = open(&g, saved).unwrap();
        assert_eq!(
            reopened.run(None, None, "{}").unwrap().result["objective"],
            10.5
        );
        assert!(
            reopened
                .query(None, None, r#"{"automatic":true}"#)
                .unwrap()
                .view
                .unwrap()
                .edits
                .is_empty()
        );
        assert!(
            reopened
                .edited(
                    &proposed.capability,
                    Some(&proposed.provider),
                    &proposed.input
                )
                .is_err()
        );
        assert!(
            solve(r#"{"automatic":true,"pricing":"stop"}"#)
                .unwrap_err()
                .contains("missed an improving")
        );
    }

    #[test]
    fn generated_choices_must_survive_the_actual_editor_codec() {
        let g = application(Jet {
            lossy: true,
            ..Jet::default()
        })
        .try_finish(Games::assemble)
        .unwrap();
        let doc = open(&g, project()).unwrap();
        let result = doc.run(None, None, r#"{"automatic":true,"method":"full"}"#);
        assert!(result.err().unwrap().contains("不能无损"));
    }
}
