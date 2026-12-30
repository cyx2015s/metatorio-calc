//! Tiny, freely distributable catalog. No installed game required.
use ecs_app::App;
use metatorio_games::{Games, Session, Source};
use serde_json::{Value, json};

fn order() -> Session {
    order_with(App::new().add(metatorio_dsp::install))
}

#[cfg(feature = "highs")]
#[path = "spray/basis.rs"]
mod basis;

#[cfg(any(feature = "highs", feature = "microlp"))]
#[path = "spray/transport.rs"]
mod transport;

fn order_with(app: App) -> Session {
    configured(app, json!({}))
}

fn item(id: i32) -> Value {
    json!({"id":id,"name":format!("item {id}"),"stack":20,"fluid":false,"productive":id == 1})
}

fn catalog() -> Vec<u8> {
    let items = (1..=7).map(item).collect::<Vec<_>>();
    serde_json::to_vec(&json!({
        "format":metatorio_dsp::catalog::FORMAT,"items":items,"technologies":[],"veins":[],
        "equipment":[{"item":3,"belt":{"cargo_per_second":10}},
                     {"item":4,"power":{"work_j_per_tick":100,"idle_j_per_tick":0},
                      "coater":{"buffer":120,"agents":[5,7]}},
                     {"item":6,"power":{"work_j_per_tick":100,"idle_j_per_tick":0},
                      "assembler":{"department":"particle","speed":1}}],
        "proliferators":[{"item":5,"points":4,"charges":60},{"item":7,"points":1,"charges":12}],
        "recipes":[{"id":1,"department":"particle","ticks":60,"name":"work",
            "inputs":[{"item":1,"units":1}],"outputs":[{"item":2,"units":1}],"non_productive":false}],
        "fractionation":[]
    })).unwrap()
}

fn configured(app: App, parameters: Value) -> Session {
    let file = json!({"rules":{"parameters":parameters},"targets":[{"item":2,"per_second":5}],"supplies":[{"item":1,"cost":10},{"item":5,"cost":6}]});
    read(app, &file.to_string()).unwrap()
}

fn read(app: App, document: &str) -> Result<Session, String> {
    read_data(app, document, &catalog())
}

fn read_data(app: App, document: &str, data: &[u8]) -> Result<Session, String> {
    app.add(metatorio_dsp_logistics::install)
        .try_finish(Games::assemble)
        .unwrap()
        .open(
            "dsp",
            Source {
                document,
                data: Some(data),
            },
            "{}",
        )
}

fn edit(s: &Session, change: Value) -> Result<Session, String> {
    s.edited("spray-settings", None, &change.to_string())?
        .ok_or_else(|| "no update".into())
}

fn settings(s: &Session) -> Value {
    let file: Value = serde_json::from_str(&s.save().unwrap().document).unwrap();
    file["rules"]["parameters"]["spray"].clone()
}

fn activate(s: &Session) -> Session {
    edit(s, json!({"mode":"extra","agent":"5","belt":"3"})).unwrap()
}

#[cfg(all(feature = "highs", feature = "tools"))]
#[test]
fn network_preserves_coating_between_the_sprayer_and_the_assembler() {
    let report = activate(&order())
        .run(
            Some("network"),
            Some("louvain"),
            r#"{"automatic":true,"method":"columns"}"#,
        )
        .unwrap()
        .result;
    let lines = report["plan"]["lines"].as_array().unwrap();
    assert_eq!(lines.len(), 2);
    let line = |machine: i32| {
        let index = lines
            .iter()
            .position(|row| row["candidate"]["process"]["machine"] == machine)
            .unwrap();
        json!({"line": index})
    };
    let (sprayer, assembler) = (line(4), line(6));
    assert_eq!(report["line_zones"], json!([0, 0]));
    let routes = report["shipments"].as_array().unwrap();
    assert_eq!(routes.len(), 4); // raw feed, agent, coated feed and delivered product
    for (from, to, points) in [
        (json!("purchase"), sprayer.clone(), 0),
        (sprayer, assembler, 4),
    ] {
        let route = routes
            .iter()
            .find(|r| r["material"] == json!({"item":1, "points":points}))
            .unwrap();
        assert_eq!(route["from"], from);
        assert_eq!(route["to"], to);
        assert!((route["per_second"].as_f64().unwrap() - 4.).abs() < 1e-8);
    }
}

#[cfg(feature = "highs")]
#[test]
fn delivery_reuses_the_same_optional_editor_and_keeps_the_plan_without_it() {
    let solve = r#"{"automatic":true}"#;
    let request = r#"{"solve":{"automatic":true},"transport":{"belt":3}}"#;
    let analysis = |s: &Session| s.query(Some("transport"), None, request).unwrap();
    let bare = activate(&order_with(App::new().add(metatorio_dsp::install_core)));
    let plain = analysis(&bare);
    assert!(plain.view.unwrap().edits.is_empty());
    let plan = bare.run(None, None, solve).unwrap().result;
    let raw: Value = serde_json::from_str(&plain.raw).unwrap();
    assert_eq!(raw["result"]["plan"], plan);

    #[cfg(feature = "editors")]
    {
        let rich = activate(&order());
        let delivery = analysis(&rich);
        assert_eq!(plain.raw, delivery.raw);
        let [action]: [_; 1] = delivery.view.unwrap().edits.try_into().unwrap();
        let [basic]: [_; 1] = rich
            .query(None, None, solve)
            .unwrap()
            .view
            .unwrap()
            .edits
            .try_into()
            .unwrap();
        assert_eq!(action.input, basic.input);
        assert_eq!(action.provider, basic.provider);
        assert_eq!(action.capability, basic.capability);
        let changed = rich
            .edited(&action.capability, Some(&action.provider), &action.input)
            .unwrap()
            .unwrap();
        let replay = changed.run(None, None, "{}").unwrap().result;
        assert_eq!(replay["objective"], plan["objective"]);
        assert_eq!(replay["balances"], plan["balances"]);
    }
}

#[test]
fn settings_preserve_unchanged_physics_and_reject_invalid_combinations() {
    let base = order();
    let active = activate(&base);
    let previous = settings(&active);
    assert_eq!(previous["coater"], 4);
    assert_eq!(previous["transport"], json!({"belt":3,"stack":1}));
    assert_eq!(previous["agents"], json!([5]));
    for change in [
        json!({"belt":"4"}),
        json!({"agent":"3"}),
        json!({"mode":"off","stack":"4"}),
        json!({"stack":"5"}),
        json!({"mode":"free"}),
    ] {
        assert!(edit(&active, change).is_err());
        assert_eq!(settings(&active), previous);
    }
    let all = edit(&active, json!({"agent":"all","stack":"4"})).unwrap();
    let own = edit(&all, json!({"self_spray":true})).unwrap();
    let after = settings(&own);
    assert_eq!(after["agents"], json!([5, 7]));
    assert_eq!(after["transport"], json!({"belt":3,"stack":4}));
    assert_eq!(after["modes"], json!(["extra"]));
    assert_eq!(after["self_spray"], true);
    assert!(settings(&edit(&own, json!({"mode":"off"})).unwrap()).is_null());
    assert!(settings(&base).is_null());
}

#[cfg(feature = "highs")]
#[test]
fn selecting_all_agents_uses_the_new_coater_even_if_the_old_one_used_all() {
    let mut data: Value = serde_json::from_slice(&catalog()).unwrap();
    data["items"]
        .as_array_mut()
        .unwrap()
        .extend([8, 9].map(item));
    data["equipment"].as_array_mut().unwrap().push(json!({
        "item":8,"power":{"work_j_per_tick":100,"idle_j_per_tick":0},
        "coater":{"buffer":120,"agents":[5,7,9]}
    }));
    data["proliferators"]
        .as_array_mut()
        .unwrap()
        .push(json!({"item":9,"points":2,"charges":24}));
    let open = |data: &Value| {
        read_data(
            App::new().add(metatorio_dsp::install),
            r#"{"targets":[{"item":2,"per_second":5}]}"#,
            &serde_json::to_vec(data).unwrap(),
        )
        .unwrap()
    };
    let first = edit(
        &open(&data),
        json!({"coater":"4","agent":"all","mode":"extra","belt":"3"}),
    )
    .unwrap();
    let menu = |s: &Session| s.run(Some("spray-settings"), None, "{}").map(|r| r.result);
    let agents = &menu(&first).unwrap()["properties"]["agent"];
    let options = agents["oneOf"].as_array().unwrap();
    assert_eq!(agents["default"], "current");
    assert!(options.iter().any(|o| o["const"] == "all"));
    let keep = edit(&first, json!({"coater":"8"})).unwrap();
    let all = edit(&first, json!({"coater":"8","agent":"all"})).unwrap();
    assert_eq!(settings(&keep)["agents"], json!([5, 7]));
    assert_eq!(settings(&all)["agents"], json!([5, 7, 9]));
    let two_points = |s: &Session| {
        let doc = s.read::<metatorio_dsp::Document>().unwrap();
        let plan = doc.candidates(true).unwrap();
        plan.candidates.iter().any(|c| {
            c.process.machine == 6 && c.process.ports.iter().any(|p| p.material.points == 2)
        })
    };
    assert!(!two_points(&keep));
    assert!(two_points(&all));

    data["equipment"]
        .as_array_mut()
        .unwrap()
        .retain(|e| e.get("belt").is_none());
    let no_belt = menu(&open(&data)).unwrap_err();
    assert!(no_belt.contains("传送带"), "{no_belt}");
}

#[cfg(feature = "highs")]
#[test]
fn only_real_coated_inputs_can_pay_for_extra_output() {
    // Product demand 5/s, four raw units and four spray charges per second.
    // Self-coating spends one charge of each bonus dose on itself.
    let normal = activate(&order());
    for own in [false, true] {
        let s = if own {
            edit(&normal, json!({"self_spray":true})).unwrap()
        } else {
            activate(&order())
        };
        let doses = 4. / if own { 74. } else { 60. };
        let expected = 40. + 6. * doses + 4. + (4. + if own { doses } else { 0. }) / 10.;
        for method in ["full", "columns"] {
            let r = s
                .run(
                    None,
                    None,
                    &json!({"automatic":true,"method":method}).to_string(),
                )
                .unwrap()
                .result;
            assert!((r["objective"].as_f64().unwrap() - expected).abs() < 1e-8);
        }
    }
}
