//! Public SDK client: compile a connected pair of field transforms, publish
//! only a typed native constraint and compare with independent arithmetic.
#[path = "../examples/feeder/author.rs"]
mod author;
use ecs_app::App;
use metatorio_dsp::{Document, constraint::Constraint};
use metatorio_games::{Games, Preference, Session, Source};
use serde_json::{Value, json};

fn catalog() -> Vec<u8> {
    let items = (1..=6)
        .map(|id| {
            json!({
                "id":id, "name":format!("item {id}"), "stack":20, "fluid":false,"productive":false
            })
        })
        .collect::<Vec<_>>();
    serde_json::to_vec(&json!({
        "format":metatorio_dsp::catalog::FORMAT, "items":items, "technologies":[], "veins":[],
        "equipment":[{"item":3,"belt":{"cargo_per_second":4}},
                     {"item":4,"belt":{"cargo_per_second":2}},
                     {"item":5,"power":{"work_j_per_tick":20,"idle_j_per_tick":2},
                      "fractionator":{"feed_buffer":4,"product_buffer":1,"return_buffer":3}},
                     {"item":6,"power":{"work_j_per_tick":100,"idle_j_per_tick":1},
                      "assembler":{"department":"particle","speed":1}}],
        "recipes":[{"id":1,"department":"particle","ticks":180,"name":"batch",
            "inputs":[{"item":1,"units":2}],"outputs":[{"item":2,"units":1}],"non_productive":true}],
        "fractionation":[{"id":2,"name":"loop","feed":1,"product":2,"successes":1,"trials":4}]
    })).unwrap()
}

fn file() -> Value {
    json!({"targets":[{"item":2,"per_second":3}],"supplies":[{"item":1,"cost":10}],
     "rules":{"parameters":{"fractionate":{"belt":3}}}})
}

fn lines() -> Value {
    json!([{"kind":"make","choice":{"recipe":1,"machine":6}},
        {"kind":"fractionate","choice":{"method":2,"machine":5,"belt":3}}])
}

fn app() -> App {
    App::new()
        .add(metatorio_dsp::install)
        .add(metatorio_dsp_logistics::install)
}

fn studio() -> Games {
    let mut app = app();
    author::install(&mut app).unwrap();
    app.try_finish(Games::assemble).unwrap()
}
fn read(g: &Games, data: &[u8], doc: &str) -> Result<Session, String> {
    g.open(
        "dsp",
        Source {
            document: doc,
            data: Some(data),
        },
        "{}",
    )
}
fn start() -> Session {
    read(&studio(), &catalog(), &file().to_string()).unwrap()
}
fn preview(s: &Session, by: &str, edits: Value) -> Result<Value, String> {
    s.run(
        Some("author-feed"),
        Some(by),
        &json!({"id":"in","item":1,"values":edits}).to_string(),
    )
    .map(|r| r.result)
}
fn patch(s: &Session, v: &Value) -> Result<Option<Session>, String> {
    s.edited("parameters", None, &v.to_string())
}
fn proposed(s: &Session, item: i32, values: Value) -> Session {
    let view = s
        .query(
            Some("author-feed"),
            Some("lua"),
            &json!({"id":"in","item":item,"values":values}).to_string(),
        )
        .unwrap();
    let [edit]: [_; 1] = view.view.unwrap().edits.try_into().unwrap();
    assert_eq!(edit.game, "dsp");
    s.edited(&edit.capability, Some(&edit.provider), &edit.input)
        .unwrap()
        .unwrap()
}
fn edited(s: &Session) -> Session {
    proposed(s, 1, json!({"route/lanes":"3","allowance/reserve":"25"}))
}
fn manual(s: &Session) -> Result<Value, String> {
    s.run(None, None, r#"{"method":"full","allow_approximate":true}"#)
        .map(|r| r.result)
}

#[test]
fn scripts_are_equivalent_to_native_fields_and_compilation_but_are_not_replay_aliases() {
    let s = start();
    for edits in [
        json!({}),
        json!({"route/lanes":"3","allowance/reserve":"25"}),
        json!({"route/belt":"4","route/lanes":"2","allowance/reserve":"12.5"}),
    ] {
        let mut a = preview(&s, "lua", edits.clone()).unwrap();
        let mut b = preview(&s, "native", edits).unwrap();
        let strip =
            |v: &mut Value| v["change"]["constraints"]["in"]["authoring"]["compilers"].take();
        assert_ne!(strip(&mut a), strip(&mut b));
        assert_eq!(a, b);
    }
    for by in ["lua", "native"] {
        for invalid in [
            json!({"route/lanes":"2.5"}),
            json!({"route/belt":"5"}),
            json!({"unknown/key":"1"}),
            json!({"allowance/reserve":"101"}),
            json!({"route/lanes":"0"}),
        ] {
            assert!(preview(&s, by, invalid).is_err());
        }
    }
    let new = edited(&s);
    assert_eq!(
        preview(&new, "lua", json!({})).unwrap()["capacity"]["maximum"],
        9.
    );
    // A missing edit must preserve the previously resolved reservation.
    assert_eq!(
        preview(&new, "lua", json!({"route/belt":"4"})).unwrap()["capacity"]["maximum"],
        4.5
    );
    assert!(
        preview(&new, "native", json!({}))
            .unwrap_err()
            .contains("版本已改变")
    );
}

#[test]
fn stored_constraints_are_individual_world_entities_and_sparse_edits_are_atomic() {
    let s = start();
    let old = s.save().unwrap().document;
    assert!(!old.contains("constraints"));
    let first = edited(&s);
    let entity = |s: &Session| {
        s.read::<Document>()
            .unwrap()
            .project()
            .world()
            .iter::<Constraint>()
            .find(|(_, c)| c.id == "in")
            .unwrap()
            .0
    };
    let changed = proposed(&first, 1, json!({"route/lanes":"4"}));
    assert_eq!(entity(&first), entity(&changed));
    let def = preview(&s, "lua", json!({})).unwrap()["change"]["constraints"]["in"].clone();
    let other = patch(&changed, &json!({"constraints":{"extra":def}}))
        .unwrap()
        .unwrap();
    assert_eq!(entity(&first), entity(&other));
    let active = patch(&other, &json!({"constraints":{"extra":null}}))
        .unwrap()
        .unwrap();
    assert_eq!(
        active.save().unwrap().document,
        changed.save().unwrap().document
    );
    let restored = patch(&active, &json!({"constraints":{"in":null}}))
        .unwrap()
        .unwrap();
    assert_eq!(restored.save().unwrap().document, old);
    let saved = first.save().unwrap().document;
    let mixed = json!({
        "constraints":{"second":def,"bad": {"provider":"ghost","version":1,"data":{}}},
        "rules":{"cost_per_kw":42}
    });
    assert!(patch(&first, &mixed).is_err());
    assert!(
        first
            .edited(
                "parameters",
                None,
                r#"{"constraints":{"in":null,"in":null}}"#
            )
            .is_err()
    );
    assert_eq!(first.save().unwrap().document, saved);
    assert_eq!(s.save().unwrap().document, old);
    let replay = read(&studio(), &catalog(), &saved).unwrap();
    assert_eq!(replay.save().unwrap().document, saved);
}

#[test]
fn stale_authoring_cannot_rebind_a_frozen_limit_or_mask_a_changed_lookup() {
    let old = edited(&start());
    let mut file: Value = serde_json::from_str(&old.save().unwrap().document).unwrap();
    file["constraints"]["in"]["authoring"]["values"]["route/lanes"] = json!("1");
    let replay = read(&studio(), &catalog(), &file.to_string()).unwrap();
    let masked = json!({"route/lanes":"3"});
    assert!(
        preview(&replay, "lua", masked.clone())
            .unwrap_err()
            .contains("重放")
    );
    let mut stale: Value = serde_json::from_str(&old.save().unwrap().document).unwrap();
    stale["constraints"]["in"]["authoring"]["compilers"]["route"] = json!("unknown-revision");
    let changed = read(&studio(), &catalog(), &stale.to_string()).unwrap();
    assert!(
        preview(&changed, "lua", masked.clone())
            .unwrap_err()
            .contains("版本已改变")
    );
    let mut updated: Value = serde_json::from_slice(&catalog()).unwrap();
    updated["equipment"][0]["belt"]["cargo_per_second"] = json!(5);
    let rebound = read(
        &studio(),
        &serde_json::to_vec(&updated).unwrap(),
        &old.save().unwrap().document,
    )
    .unwrap();
    assert!(
        preview(&rebound, "lua", masked)
            .unwrap_err()
            .contains("重放")
    );
}

#[test]
fn every_interpreter_is_mandatory_even_for_zero_installed_lines() {
    let source = edited(&start()).save().unwrap().document;
    let mut g = studio();
    g.set_preference("dsp", "constraints", Preference::Disabled)
        .unwrap();
    let err = |g: &Games, source: &str| read(g, &catalog(), source).err().expect("must reject");
    assert!(err(&g, &source).contains("已禁用"));
    let descriptor = g.descriptors().pop().unwrap();
    let author = descriptor
        .capabilities
        .iter()
        .find(|c| c.id == "author-feed")
        .unwrap();
    assert!(
        author
            .unavailable
            .as_deref()
            .unwrap()
            .contains("constraints")
    );
    let s = read(&g, &catalog(), &file().to_string()).unwrap();
    assert!(preview(&s, "lua", json!({})).is_err());
    let missing = App::new()
        .add(metatorio_dsp::install)
        .add(metatorio_dsp_logistics::install_loops)
        .try_finish(Games::assemble)
        .unwrap();
    assert!(err(&missing, &source).contains("constraint/in/feed/v1"));
    let mut file: Value = serde_json::from_str(&source).unwrap();
    file["constraints"]["in"]["version"] = json!(2);
    assert!(err(&studio(), &file.to_string()).contains("版本不兼容"));
    file["constraints"]["in"]["version"] = json!(1);
    for bad in [
        json!([1, 3, 3, 9]),
        json!({"item":1,"belt":3,"lanes":3,"maximum_per_second":13}),
        json!({"item":1,"belt":3,"lanes":3,"maximum_per_second":9,"typo":true}),
    ] {
        file["constraints"]["in"]["data"] = bad;
        assert!(err(&studio(), &file.to_string()).contains("参数无效"));
    }
}

#[test]
fn no_compiler_is_needed_to_use_the_frozen_interpreter_in_manual_orders() {
    let s = edited(&start());
    let fixed = patch(&s, &json!({"lines":lines()})).unwrap().unwrap();
    let host = app().try_finish(Games::assemble).unwrap();
    let saved = fixed.save().unwrap().document;
    let loaded = read(&host, &catalog(), &saved).unwrap();
    // Earlier writers used a single generated key. The frozen interpreter
    // still proves both different gross feeds before rebinding the file.
    let mut old: Value = serde_json::from_str(&saved).unwrap();
    old["schema_version"]["requires"] = json!(["line-replay", "frozen-constraints"]);
    for (i, feed) in [2., 4.].into_iter().enumerate() {
        old["lines"][i]["replay"]["draws"] = json!([["constraint/in/feed/v1", "件/s", feed, 9.]]);
    }
    let upgraded = read(&host, &catalog(), &old.to_string()).unwrap();
    assert_eq!(upgraded.save().unwrap().document, saved);
    assert!(preview(&loaded, "lua", json!({})).is_err());
    let answer = manual(&loaded).unwrap();
    // x loops, y ordinary batches. x + y = 3, 4x + 2y <= 9,
    // minimize 11x + 23y. Net consumption would miss this cut entirely.
    assert!((answer["objective"].as_f64().unwrap() - 51.).abs() < 1e-8);
    assert_eq!(answer["capacities"][0]["key"], "in");
    assert_eq!(
        answer["capacities"][0]["owner"],
        json!({"constraint":{"provider":"feed","version":1}})
    );
    assert!((answer["capacities"][0]["used"].as_f64().unwrap() - 9.).abs() < 1e-8);
    assert!(
        manual(&proposed(
            &fixed,
            1,
            json!({"route/lanes":"1","allowance/reserve":"0"})
        ))
        .is_err()
    );
}

#[test]
fn aggregate_input_counts_a_coater_feed_and_the_consumers_coated_feed() {
    let mut data: Value = serde_json::from_slice(&catalog()).unwrap();
    for id in [7, 8] {
        data["items"].as_array_mut().unwrap().push(json!({
            "id": id, "name":format!("item {id}"), "stack":20,"fluid":false,"productive":false
        }));
    }
    data["proliferators"] = json!([{"item":7,"points":1,"charges":10}]);
    data["equipment"].as_array_mut().unwrap().push(json!({
        "item":8, "power":{"work_j_per_tick":1,"idle_j_per_tick":0},
        "coater":{"buffer":10,"agents":[7]}
    }));
    let mut order = file();
    order["supplies"]
        .as_array_mut()
        .unwrap()
        .push(json!({"item":7,"cost":1}));
    order["lines"] = json!([
        {"kind":"spray","choice":{"operation":"coat","coater":8,"item":1,"agent":7,"transport":{"belt":3}}},
        {"kind":"spray","choice":{"operation":"manufacture","recipe":1,"machine":6,"points":1,"mode":"speed"}}
    ]);
    let s = read(
        &studio(),
        &serde_json::to_vec(&data).unwrap(),
        &order.to_string(),
    )
    .unwrap();
    let exact = proposed(&s, 1, json!({"route/lanes":"3"}));
    let answer = manual(&exact).unwrap();
    // The LP balances these states separately. The approved meter counts
    // every input port: 6/s before and 6/s after the coating operation.
    assert!((answer["capacities"][0]["used"].as_f64().unwrap() - 12.).abs() < 1e-8);
    let tighter = proposed(&exact, 1, json!({"allowance/reserve":"1"}));
    assert!(manual(&tighter).is_err());
}

#[tokio::test]
async fn undo_redo_and_rejection_keep_provenance_and_the_published_solver_limit() {
    use metatorio_workspace::{
        Companion, DocumentHost, GameDocumentEdit as Edit, edit_game_document, open_game_document,
        query_game_document, save_game_document,
    };
    let mut f = file();
    f["lines"] = lines();
    let host = DocumentHost::new(studio());
    let ticket = open_game_document(
        &host,
        "a".into(),
        "dsp".into(),
        f.to_string(),
        "{}".into(),
        |_| {
            Ok(Some(Companion {
                name: "data.json".into(),
                bytes: catalog(),
            }))
        },
    )
    .await
    .unwrap()
    .unwrap();
    let parameters =
        json!({"id":"in","item":1,"values":{"route/lanes":"3","allowance/reserve":"25"}});
    let [preview]: [_; 1] = query_game_document(
        &host,
        "p".into(),
        ticket.session.clone(),
        Some("author-feed".into()),
        Some("lua".into()),
        parameters.to_string(),
    )
    .await
    .unwrap()
    .actions
    .try_into()
    .unwrap();
    let edit = |session: String, change| edit_game_document(&host, "e".into(), session, change);
    let save = |session: String| save_game_document(&host, "s".into(), session);
    let objective = async |session: String| {
        let view = query_game_document(
            &host,
            "q".into(),
            session,
            None,
            None,
            r#"{"allow_approximate":true}"#.into(),
        )
        .await
        .unwrap();
        serde_json::from_str::<Value>(&view.raw).unwrap()["result"]["objective"]
            .as_f64()
            .unwrap()
    };
    let old = save(ticket.session.clone()).await.unwrap();
    let new = edit(ticket.session.clone(), Edit::Adopt { id: preview.id })
        .await
        .unwrap();
    assert!(save(ticket.session).await.is_err());
    assert!(new.undo.is_some() && new.modified);
    let saved = save(new.session.clone()).await.unwrap();
    assert!((objective(new.session.clone()).await - 51.).abs() < 1e-7);
    let undo = edit_game_document(&host, "u".into(), new.session, Edit::Undo {})
        .await
        .unwrap();
    assert!(undo.redo.is_some() && !undo.modified);
    assert_eq!(
        save(undo.session.clone()).await.unwrap().document,
        old.document
    );
    assert!((objective(undo.session.clone()).await - 33.).abs() < 1e-7);
    let mut bad = read(&studio(), &catalog(), &old.document)
        .unwrap()
        .run(Some("author-feed"), Some("lua"), &parameters.to_string())
        .unwrap()
        .result["change"]
        .take();
    bad["constraints"]["in"]["version"] = json!(9);
    assert!(
        edit(
            undo.session.clone(),
            Edit::Apply {
                capability: preview.capability,
                provider: Some(preview.provider),
                input: bad.to_string()
            }
        )
        .await
        .is_err()
    );
    let redo = edit_game_document(&host, "r".into(), undo.session, Edit::Redo {})
        .await
        .unwrap();
    assert_eq!(
        save(redo.session.clone()).await.unwrap().document,
        saved.document
    );
    assert!((objective(redo.session).await - 51.).abs() < 1e-7);
}

#[cfg(feature = "highs")]
mod planning {
    use super::*;
    use metatorio_dsp::pricing::Pricing;
    use metatorio_games::Provider;
    use std::sync::{Arc, Mutex};

    fn solve(s: &Session, method: &str, pricer: Option<&str>) -> Result<Value, String> {
        s.run(
            None,
            None,
            &json!({"automatic":true,"allow_approximate":true,"method":method,"pricing":pricer})
                .to_string(),
        )
        .map(|r| r.result)
    }

    #[test]
    fn exact_plans_skip_optional_loops_before_pricing_and_preserve_the_feed_meter() {
        let s = edited(&start());
        let saved = s.save().unwrap().document;
        for method in ["full", "columns"] {
            let input = json!({"automatic":true,"method":method});
            let result = s.run(None, None, &input.to_string()).unwrap().result;
            // The fractionator sorts before the assembler. Removing it must
            // leave the assembler's identity, gross use and price intact.
            assert_eq!(result["candidates"], 1);
            assert_eq!(result["column_generation"], method == "columns");
            assert_eq!(result["lines"][0]["candidate"]["line"]["kind"], "make");
            assert_eq!(result["approximation"], json!([]));
            let skipped = &result["excluded_approximations"][0];
            assert_eq!(skipped["kind"], "fractionate");
            assert_eq!(skipped["count"], 1);
            assert!(skipped["reason"].as_str().unwrap().contains("长期期望"));
            // Three batches consume 6/s and occupy 9 machines.
            assert!((result["objective"].as_f64().unwrap() - 69.).abs() < 1e-8);
            assert!((result["capacities"][0]["used"].as_f64().unwrap() - 6.).abs() < 1e-8);

            let delivery = s
                .query(
                    Some("transport"),
                    None,
                    &json!({"solve":input,"transport":{"belt":3}}).to_string(),
                )
                .unwrap();
            let raw: Value = serde_json::from_str(&delivery.raw).unwrap();
            assert_eq!(
                raw["result"]["plan"]["excluded_approximations"][0],
                *skipped
            );
            assert!(
                delivery
                    .view
                    .unwrap()
                    .notes
                    .iter()
                    .any(|note| note.contains("fractionate") && note.contains("allow_approximate"))
            );

            // With consent, each loop saves 12 but consumes 2 more feed.
            // The original 9/s cap admits exactly 1.5 loops.
            let accepted = solve(&s, method, None).unwrap();
            assert_eq!(accepted["candidates"], 2);
            assert!(accepted.get("excluded_approximations").is_none());
            assert_eq!(accepted["approximation"][0], skipped["reason"]);
            assert!((accepted["objective"].as_f64().unwrap() - 51.).abs() < 1e-8);
        }
        assert_eq!(s.save().unwrap().document, saved);
    }

    #[test]
    fn a_saved_loop_still_requires_consent_even_at_zero_load() {
        let mut configured = lines();
        configured[1]["max_machines"] = json!(0);
        let s = patch(&start(), &json!({"lines":configured}))
            .unwrap()
            .unwrap();
        let s = read(&studio(), &catalog(), &s.save().unwrap().document).unwrap();
        for automatic in [false, true] {
            let error = s
                .run(None, None, &json!({"automatic":automatic}).to_string())
                .unwrap_err();
            assert!(error.contains("已配置") && error.contains("fractionate"));
            assert!(error.contains("allow_approximate"));
        }
        let allowed = solve(&s, "columns", None).unwrap();
        assert_eq!(allowed["approximation"], json!([]));
        assert!(allowed.get("excluded_approximations").is_none());
        assert!((allowed["objective"].as_f64().unwrap() - 69.).abs() < 1e-8);
    }

    #[test]
    fn infeasible_exact_orders_explain_the_exclusions_without_lifting_line_limits() {
        let mut batch = lines()[0].clone();
        batch["max_machines"] = json!(6); // At most two of three batches.
        for change in [
            json!({"lines":[batch]}),
            json!({"rules":{"exclude":[1]}}),
            json!({"rules":{"exclude":[1]},"supplies":[]}),
        ] {
            let s = patch(&start(), &change).unwrap().unwrap();
            for method in ["full", "columns"] {
                let input = json!({"automatic":true,"method":method});
                let error = s.run(None, None, &input.to_string()).unwrap_err();
                assert!(error.contains("infeasible"), "{error}");
                assert!(
                    error.contains("fractionate") && error.contains("长期期望"),
                    "{error}"
                );
                assert!(error.contains("allow_approximate"));
                if change.get("supplies").is_none() {
                    let accepted = solve(&s, method, None).unwrap();
                    assert!((accepted["objective"].as_f64().unwrap() - 33.).abs() < 1e-8);
                }
            }
        }
    }

    #[test]
    fn both_pricers_and_full_lp_match_piecewise_optimum_without_any_compilers() {
        let mut bare = app();
        let quotes = Arc::new(Mutex::new(Vec::new()));
        let observed = quotes.clone();
        bare.provide::<Provider>(Provider::new::<Pricing>(
            "last",
            "Last",
            "One candidate per round",
            Arc::new(move |options, round| {
                let mut pass = Vec::new();
                assert!(options.iter().all(|c| c.process.draws.len() == 1));
                let mut offer = None;
                for (i, key) in round.omitted() {
                    let price = round.reduced_cost(i)?;
                    pass.push((*key, price));
                    if price < 0. {
                        offer = Some(i);
                    }
                }
                observed.lock().unwrap().push((round.phase(), pass));
                Ok(offer.into_iter().collect())
            }),
        ));
        let bare = bare.try_finish(Games::assemble).unwrap();
        let s = start();
        for reserve in [0., 10., 25., 48., 50., 50.5, 75., 100.] {
            let mut reference = None;
            for author in ["native", "lua"] {
                let spec = preview(
                    &s,
                    author,
                    json!({
                        "route/lanes":"3", "allowance/reserve":reserve.to_string()
                    }),
                )
                .unwrap();
                let capped = patch(&s, &spec["change"]).unwrap().unwrap();
                let replay = read(&bare, &catalog(), &capped.save().unwrap().document).unwrap();
                let bound = 12. * (1. - reserve / 100.);
                for (method, pricer) in [
                    ("full", None),
                    ("columns", Some("throughput")),
                    ("columns", Some("last")),
                ] {
                    let result = solve(&replay, method, pricer);
                    if bound < 6. {
                        assert!(result.unwrap_err().contains("infeasible"));
                        continue;
                    }
                    // Gross use is 6 + 2x. Each mass unit assigned to the
                    // cheaper loop saves 12, until the allowance or order binds.
                    let x = (bound - 6.) / 2.;
                    let answer = result.unwrap();
                    assert_eq!(answer["column_generation"], method == "columns");
                    assert!((answer["objective"].as_f64().unwrap() - (69. - 12. * x)).abs() < 1e-7);
                    assert!(
                        (answer["capacities"][0]["used"].as_f64().unwrap() - bound).abs() < 1e-7
                    );
                }
                // The same frozen data must also quote the same omitted
                // columns in both phases of this deterministic toy model.
                let trace = std::mem::take(&mut *quotes.lock().unwrap());
                if reserve == 25. {
                    assert!(trace.iter().any(|(_, pass)| !pass.is_empty()));
                }
                if let Some(expected) = &reference {
                    assert_eq!(expected, &trace);
                } else {
                    reference = Some(trace);
                }
            }
        }
    }

    #[test]
    #[ignore = "METATORIO_DSP_CATALOG must point to a locally exported vanilla catalog"]
    fn installed_deuterium_consumes_fifty_one_gross_and_one_and_a_half_net() {
        let catalog = std::fs::read(std::env::var_os("METATORIO_DSP_CATALOG").unwrap()).unwrap();
        let s = read(
            &studio(),
            &catalog,
            include_str!("../examples/feeder/order.json"),
        )
        .unwrap();
        let capped = proposed(
            &s,
            1120,
            json!({"route/lanes":"2","allowance/reserve":"15"}),
        );
        let bare = app().try_finish(Games::assemble).unwrap();
        let replay = read(&bare, &catalog, &capped.save().unwrap().document).unwrap();
        for method in ["full", "columns"] {
            let answer = solve(&replay, method, None).unwrap();
            let h = answer["balances"]
                .as_array()
                .unwrap()
                .iter()
                .find(|b| b["item"] == 1120)
                .unwrap();
            for (key, expected) in [("feed", 51.), ("returned", 49.5), ("purchase", 1.5)] {
                assert!(
                    (h[key].as_f64().unwrap() - expected).abs() < 1e-7,
                    "{key} {h}"
                );
            }
            let expected = 15. + 50. / 30. + 0.25;
            assert!((answer["objective"].as_f64().unwrap() - expected).abs() < 1e-7);
            eprintln!(
                "{method}: {h}, cost {}, columns {}",
                answer["objective"], answer["submitted"]
            );
        }
    }
}
