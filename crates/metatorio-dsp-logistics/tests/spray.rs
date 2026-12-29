//! Tiny, freely distributable catalog. No installed game required.
use ecs_app::App;
use metatorio_games::{Games, Session, Source};
use serde_json::{Value, json};

fn order() -> Session {
    let items = (1..=7)
        .map(|id| json!({"id":id,"name":format!("item {id}"),"stack":20,"fluid":false,"productive":id == 1}))
        .collect::<Vec<_>>();
    let catalog = serde_json::to_vec(&json!({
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
    })).unwrap();
    let file = json!({"targets":[{"item":2,"per_second":5}],"supplies":[{"item":1,"cost":10},{"item":5,"cost":6}]});
    App::new()
        .add(metatorio_dsp::install)
        .add(metatorio_dsp_logistics::install)
        .try_finish(Games::assemble)
        .unwrap()
        .open(
            "dsp",
            Source {
                document: &file.to_string(),
                data: Some(&catalog),
            },
            "{}",
        )
        .unwrap()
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
