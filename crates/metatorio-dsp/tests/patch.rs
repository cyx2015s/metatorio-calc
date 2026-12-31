//! Exercise the actual editor, including its extension and document checks.
use ecs_app::App;
use metatorio_dsp::{
    Document,
    mechanism::{self, Context, Mechanism, Process},
    order::Change,
};
use metatorio_games::{Games, Provider, Session, Source};
use schemars::JsonSchema;
use serde::Deserialize;
use serde_json::{Value, json};

// Independently authored settings. Leaving a field out of a replacement
// must not carry it across from the previous configuration.
#[derive(Deserialize, JsonSchema)]
struct Filter {
    enabled: bool,
    limit: Option<u32>,
}

struct Filters;
impl Mechanism for Filters {
    type Choice = i32;
    type Settings = Filter;

    fn configure(
        &self,
        _: Context<'_>,
        settings: &Filter,
    ) -> Result<Vec<mechanism::Capacity>, String> {
        if !settings.enabled && settings.limit.is_some() {
            return Err("limit on a disabled filter".into());
        }
        Ok(vec![])
    }
    fn generate(&self, _: Context<'_>, _: Option<Filter>) -> Result<Vec<i32>, String> {
        Ok(vec![])
    }
    fn expand(&self, _: Context<'_>, _: &i32) -> Result<Process, String> {
        Err("no filter lines".into())
    }
}

fn start() -> Session {
    let mut app = App::new().add(metatorio_dsp::install);
    app.provide::<Provider>(mechanism::provider("filter", "Filter", "Limits", Filters));
    let games = app.try_finish(Games::assemble).unwrap();
    let items = (1..=3)
        .map(|id| {
            json!({
                "id":id,"name":format!("Part {id}"),"stack":12,"fluid":false,"productive":false
            })
        })
        .collect::<Vec<_>>();
    let recipes = [(10, 2), (11, 3)].map(|(id, item)| json!({
        "id":id,"name":format!("Make {item}"),"department":"smelt","ticks":60,
        "inputs":[{"item":1,"units":1}],"outputs":[{"item":item,"units":1}],"non_productive":false
    }));
    let data = serde_json::to_vec(&json!({
        "format":metatorio_dsp::catalog::FORMAT,"items":items,"recipes":recipes,
        "fractionation":[],"veins":[],"technologies":[],
        "equipment":[{"item":3,"assembler":{"department":"smelt","speed":1},
                      "power":{"work_j_per_tick":1000,"idle_j_per_tick":0}}]
    }))
    .unwrap();
    let document = json!({
        "targets":[{"item":2,"per_second":4}],
        "supplies":[{"item":1,"cost":1},{"item":2,"cost":5}],
        "lines":[{"kind":"make","choice":{"recipe":10,"machine":3}}],
        "rules":{"allow_surplus":[1],"machines":[3],"exclude":[11],"researched":[],
                 "mining_speed":2,"max_rated_kw":5000,"cost_per_kw":0.1,
                 "parameters":{"filter":{"enabled":true,"limit":5},"make":{}}}
    })
    .to_string();
    games
        .open(
            "dsp",
            Source {
                document: &document,
                data: Some(&data),
            },
            "{}",
        )
        .unwrap()
}

fn file(s: &Session) -> Value {
    serde_json::from_str(&s.save().unwrap().document).unwrap()
}

fn patch(s: &Session, input: Value) -> Session {
    s.edited("parameters", None, &input.to_string())
        .unwrap()
        .unwrap()
}

#[test]
fn resubmitting_one_rule_does_not_reset_the_rest() {
    let s = start();
    for input in [
        json!({}),
        json!({"rules":{}}),
        json!({"rules":{"parameters":{}}}),
        json!({"rules":{"max_rated_kw":5000}}),
        json!({"rules":{"researched":[],"parameters":{"make":{}}}}),
    ] {
        assert!(
            s.edited("parameters", None, &input.to_string())
                .unwrap()
                .is_none(),
            "{input}"
        );
    }
    let mut expected = file(&s);
    let next = patch(&s, json!({"rules":{"max_rated_kw":4000}}));
    expected["rules"]["max_rated_kw"] = json!(4000.);
    assert_eq!(file(&next), expected);
    assert_eq!(
        s.read::<Document>().unwrap().project().rules().max_rated_kw,
        Some(5000.)
    );
}

#[cfg(any(feature = "microlp", feature = "highs"))]
#[test]
fn changing_a_slack_power_bound_does_not_change_make_or_buy() {
    let s = start();
    let next = patch(&s, json!({"rules":{"max_rated_kw":4000}}));
    // A machine consumes 60 kW, so making a part costs 1 + 1 + 6 vs buying at 5.
    let solve = |s: &Session| s.run(None, None, "{}").unwrap().result;
    let bought = solve(&next);
    assert_eq!(bought["active_machines"], 0.);
    assert_eq!(bought["objective"], 20.);
    let made = solve(&patch(&next, json!({"rules":{"cost_per_kw":0}})));
    assert_eq!(made["active_machines"], 4.);
    assert_eq!(made["objective"], 8.);
}

#[test]
fn explicit_clear_is_distinct_from_a_restrictive_empty_list() {
    let s = start();
    // The batch is checked as a whole. The existing manual line cannot
    // survive an empty machine whitelist unless removed in this same edit.
    assert!(
        s.edited("parameters", None, r#"{"rules":{"machines":[]}}"#)
            .is_err()
    );
    let next = patch(&s, json!({"lines":[],"rules":{"machines":[],"exclude":[]}}));
    let doc = file(&next);
    assert_eq!(doc["rules"]["machines"], json!([]));
    assert_eq!(doc["rules"]["researched"], json!([]));
    assert_eq!(doc["rules"]["exclude"], json!([]));
    assert_eq!(doc["lines"], json!([]));
    let clear = json!({"rules":{"machines":null,"researched":null,"max_rated_kw":null}});
    let cleared = patch(&next, clear.clone());
    let doc = file(&cleared);
    for field in ["machines", "researched", "max_rated_kw"] {
        assert!(doc["rules"].get(field).is_none(), "{field}");
    }
    assert!(
        cleared
            .edited("parameters", None, &clear.to_string())
            .unwrap()
            .is_none()
    );
    assert_eq!(doc["rules"]["parameters"], file(&s)["rules"]["parameters"]);
    assert_eq!(doc["supplies"], file(&s)["supplies"]);
}

#[test]
fn family_parameters_replace_and_clear_independently() {
    let s = start();
    let next = patch(
        &s,
        json!({"rules":{"parameters":{"filter":{"enabled":false}}}}),
    );
    assert_eq!(
        file(&next)["rules"]["parameters"],
        json!({"filter":{"enabled":false},"make":{}})
    );
    let cleared = patch(&next, json!({"rules":{"parameters":{"filter":null}}}));
    assert_eq!(file(&cleared)["rules"]["parameters"], json!({"make":{}}));
    let restored = patch(
        &cleared,
        json!({"rules":{
            "parameters":{"make":null,"filter":{"enabled":true,"limit":1}},
            "mining_speed":3,"allow_surplus":[],"cost_per_kw":0
        }}),
    );
    let doc = file(&restored);
    assert_eq!(
        doc["rules"]["parameters"],
        json!({"filter":{"enabled":true,"limit":1}})
    );
    assert_eq!(doc["rules"]["allow_surplus"], json!([]));
    assert_eq!(doc["rules"]["mining_speed"], 3.);
    assert_eq!(doc["rules"]["cost_per_kw"], 0.);
    assert!(
        cleared
            .edited(
                "parameters",
                None,
                r#"{"rules":{"parameters":{"filter":null}}}"#
            )
            .unwrap()
            .is_none()
    );
}

#[test]
fn invalid_payloads_do_not_drop_fields_or_commit_other_edits() {
    let s = start();
    let before = file(&s);
    for input in [
        r#"{"rules":null}"#,
        r#"{"rules":[]}"#,
        r#"{"targets":null}"#,
        r#"{"supplies":null}"#,
        r#"{"sites":null}"#,
        r#"{"lines":null}"#,
        r#"{"rules":{"allow_surplus":null}}"#,
        r#"{"rules":{"exclude":null}}"#,
        r#"{"rules":{"cost_per_kw":null}}"#,
        r#"{"rules":{"mining_speed":null}}"#,
        r#"{"rules":{"machines":[null]}}"#,
        r#"{"rules":{"max_rated_kw":"5000"}}"#,
        r#"{"rules":{"researched":false}}"#,
        r#"{"rules":{"parameters":null}}"#,
        r#"{"rules":{"parameters":{"filter":[]}}}"#,
        r#"{"rules":{"parameters":{"filter":{"limit":2}}}}"#,
        r#"{"rules":{"parameters":{"filter":{"enabled":true,"ignored":null}}}}"#,
        r#"{"rules":{"parameters":{"filter":{"enabled":false,"limit":2}}}}"#,
        r#"{"rules":{"parameters":{"filter":{"enabled":true},"filter":null}}}"#,
        r#"{"rules":{"parameters":{"missing":{}}}}"#,
        r#"{"rules":{"parameters":{"filter":null},"unexpected":null}}"#,
        r#"{"rules":{"max_rated_kw":0,"max_rated_kw":null}}"#,
        r#"{"rules":{"machines":null},"supplies":[{"item":2,"cost":1,"ignored":null}]}"#,
        r#"{"rules":{"parameters":{"filter":null}},"targets":[]}"#,
        r#"{"lines":[],"rules":{"cost_per_kw":-1}}"#,
    ] {
        assert!(s.edited("parameters", None, input).is_err(), "{input}");
    }
    assert_eq!(file(&s), before);
}

#[test]
fn lists_replace_as_a_unit_and_trade_changes_only_the_selected_item() {
    let s = start();
    let supplies = json!([{"item":2,"cost":1.5}]);
    let next = patch(&s, json!({"supplies":supplies}));
    let mut expected = file(&s);
    expected["supplies"] = supplies;
    assert_eq!(file(&next), expected);
    let allow = r#"{"item":"2","action":"allow_surplus"}"#;
    let allowed = next.edited("trade", None, allow).unwrap().unwrap();
    assert!(allowed.edited("trade", None, allow).unwrap().is_none());
    expected["rules"]["allow_surplus"] = json!([1, 2]);
    assert_eq!(file(&allowed), expected);
    let reset = allowed
        .edited("trade", None, r#"{"item":"2","action":"exact"}"#)
        .unwrap()
        .unwrap();
    assert_eq!(file(&reset), file(&next));
}

#[test]
fn sparse_changes_round_trip_and_schema_advertises_only_valid_clears() {
    for edit in [
        json!({}),
        json!({"supplies":[],"rules":{"researched":[],"machines":null,"max_rated_kw":null,"parameters":{"filter":null}}}),
    ] {
        let typed: Change = metatorio_json::from_record(edit.clone()).unwrap();
        assert_eq!(serde_json::to_value(typed).unwrap(), edit);
    }
    let schema = start().run(Some("parameters"), None, "{}").unwrap().result;
    assert!(schema.get("required").is_none(), "{schema}");
    assert_eq!(schema["properties"]["supplies"]["type"], "array");
    let rules = &schema["properties"]["rules"];
    assert_eq!(rules["type"], "object", "{rules}");
    assert!(rules.get("required").is_none(), "{rules}");
    assert_eq!(rules["properties"]["cost_per_kw"]["type"], "number");
    assert_eq!(rules["properties"]["parameters"]["type"], "object");
    for field in ["machines", "researched", "max_rated_kw"] {
        let prop = &rules["properties"][field];
        assert!(
            prop["type"].as_array().unwrap().contains(&json!("null")),
            "{prop}"
        );
        assert!(prop.get("default").is_none());
    }
}

#[test]
fn explicit_grants_propagate_into_equipment_without_researching_prerequisites() {
    // Same numeric IDs across items, methods and research. Two independent
    // grants can enable construction, but one completed grant has a
    // prerequisite whose *other* effects are deliberately not authorized.
    let recipes = [(1, 2), (2, 3)].map(|(id, item)| {
        json!({"id":id,"name":format!("Make {id}"),
            "department":"smelt","ticks":60,"non_productive":false,
            "inputs":[{"item":1,"units":1}],"outputs":[{"item":item,"units":1}]})
    });
    let technologies = [1, 2, 3, 4].map(|id| {
        json!({"id":id,"name":format!("Tech {id}"),"published":true,
            "hidden":id==4,"obsolete":false,"level":1,"max_level":1,
            "prerequisites":if id==2 {vec![1]}else{vec![]},"implicit":[],"discovery_items":[],
            "unlocks":match id {1=>vec![1], 4=>vec![], _=>vec![2]}})
    });
    let data = serde_json::to_vec(&json!({
        "format":metatorio_dsp::catalog::FORMAT,
        "items": (1..=4).map(|id|json!({"id":id,"name":format!("P{id}"),"stack":1,"fluid":false,"productive":false})).collect::<Vec<_>>(),
        "equipment":[{"item":3,"assembler":{"department":"smelt","speed":1},
                      "power":{"work_j_per_tick":1000,"idle_j_per_tick":0}},
                     {"item":4,"power":{"work_j_per_tick":1000,"idle_j_per_tick":0}}],
        "fractionation":[],"veins":[],
        "recipes":recipes,"technologies":technologies
    })).unwrap();
    let games = App::new()
        .add(metatorio_dsp::install)
        .try_finish(Games::assemble)
        .unwrap();
    let session = games
        .open(
            "dsp",
            Source {
                document: r#"{"targets":[{"item":2,"per_second":1}],"rules":{"exclude":[2]},
                              "supplies":[{"item":1,"cost":1},{"item":2,"cost":5}]}"#,
                data: Some(&data),
            },
            "{}",
        )
        .unwrap();
    let access = |s: &Session| {
        let c = s.read::<metatorio_dsp::Document>().unwrap().context();
        assert!(!c.permits_process(2));
        assert!(!c.researched(9999));
        [
            c.researched(1),
            c.researched(2),
            c.equipment_unlocked(3),
            c.equipment_unlocked(4),
        ]
    };
    for mask in 0..8 {
        let ids = (1..=3)
            .filter(|&id| mask & (1 << (id - 1)) != 0)
            .collect::<Vec<i32>>();
        let draft = patch(&session, json!({"rules":{"researched":ids}}));
        assert_eq!(
            access(&draft),
            [mask & 1 != 0, mask & 6 != 0, mask & 6 != 0, false]
        );
    }
    assert_eq!(access(&session), [true; 4]);

    // The worksheet edits the same order. Excluding the machine recipe
    // from production must not revoke the grant to use its machine.
    let edit = |s: &Session, edits: Value| s.edited("worksheet", None, &edits.to_string());
    let apply = |s: &Session, edits: Value| edit(s, edits).unwrap().unwrap();
    let blank = apply(
        &session,
        json!([
            {"kind":"set","group":"access","row":"machines","values":{"mode":"catalog"}},
            {"kind":"set","group":"access","row":"researched","values":{"mode":"list"}}
        ]),
    );
    assert_eq!(file(&blank)["rules"]["machines"], json!([3, 4]));
    assert_eq!(access(&blank), [false; 4]);
    // A discovered technology without a production grant is still progress.
    let research =
        |id: &str| json!({"kind":"set","group":"researched","row":null,"values":{"technology":id}});
    let part = apply(&blank, json!([research("4"), research("1")]));
    let ready = apply(&part, json!([research("2")]));
    assert_eq!(access(&ready), [true, true, true, false]);
    let blocked = apply(
        &ready,
        json!([
            {"kind":"set","group":"exclude","row":"2","values":{"method":"1"}}
        ]),
    );
    let remove = json!({"kind":"remove","group":"machines","row":"3"});
    let clear =
        json!({"kind":"set","group":"access","row":"machines","values":{"mode":"unrestricted"}});
    assert!(edit(&ready, json!([remove, clear])).is_err());
    let restricted = apply(&ready, json!([remove]));
    let restored = apply(&restricted, json!([clear]));
    assert_eq!(file(&restored)["rules"]["researched"], json!([4, 1, 2]));
    assert_eq!(file(&blocked)["rules"]["exclude"], json!([1]));
    #[cfg(any(feature = "microlp", feature = "highs"))]
    for (order, expected) in [
        (&part, 5.),
        (&ready, 2.),
        (&blocked, 5.),
        (&restricted, 5.),
        (&restored, 2.),
    ] {
        let solution = order.run(None, None, r#"{"automatic":true}"#).unwrap();
        assert_eq!(solution.result["objective"], expected);
    }
}
