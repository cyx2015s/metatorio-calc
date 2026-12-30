//! No recommendations or prototype browser. Two legal settings on the
//! same device even share their title. IDs must survive the query verbatim.
use super::*;
use metatorio_games::{Games, Provider};
use metatorio_runtime::factorio::{
    self,
    processes::{self, Declaration, Facet, Process},
};

fn install_shop(rt: &mut metatorio_runtime::Runtime) {
    let raw = json!({"quality":{"normal":{"level":0,"next":"rare"},"rare":{"level":2}},
        "airborne-pollutant":{"mist":{}},
        "item":{"scrap-ore":{"stack_size":10},"plate":{"stack_size":10}},
        "container":{"box":{"inventory_size":1,"collision_box":[[0,0],[1,1]]}}});
    let store = PrototypeStore::load_with(&raw, |b| rt.catalog_passes().attach(b)).unwrap();
    rt.install_context("shop".into(), store).unwrap();
}

fn workshop() -> MetatorioMcp {
    let mut app = ecs_app::App::new().add(factorio::install);
    app.provide::<Provider>(processes::compiled_provider(
        "bench",
        3,
        "Workshop",
        "Instrument bench",
        |_| {
            Ok(["slow", "fast"]
                .into_iter()
                .enumerate()
                .map(|(i, mode)| Declaration {
                    id: (9_007_199_254_740_992_u64 + i as u64).to_string(),
                    title: "Sort".into(),
                    facets: vec![Facet {
                        key: "drive".into(),
                        label: "档位".into(),
                        value: mode.into(),
                        text: if i == 0 { "低速" } else { "高速" }.into(),
                    }],
                    process: Process {
                        required_tile: None,
                        machine: "box".into(),
                        watts: 0.,
                        ports: {
                            let mut ports = vec![
                                (DualVar::Item("scrap-ore".into()), -1.),
                                (DualVar::Item("plate".into()), 1. + i as f64),
                            ];
                            // Only the first mode has balanced returns.
                            // Neither appears in its net production column.
                            if i == 0 {
                                for key in [
                                    DualVar::Item(IdWithQuality::new("plate", "rare")),
                                    DualVar::Pollution {
                                        name: "mist".into(),
                                    },
                                ] {
                                    ports.extend([(key.clone(), -1.), (key, 1.)]);
                                }
                            }
                            ports
                        },
                    },
                })
                .collect())
        },
    ));
    let games = app.try_finish(Games::assemble).unwrap();
    let state = AppState::with_extensions(
        metatorio_bundle::BUNDLED
            .with_games(games, Vec::<std::path::PathBuf>::new())
            .unwrap(),
    );
    {
        let mut rt = state.runtime.lock().unwrap();
        install_shop(&mut rt);
        rt.set_active_context(Some("shop".into()));
        let draft = json!({"type":"process","machine":IdWithQuality::default(),
            "process":metatorio_core::ProcessKey::default()});
        let doc = metatorio_runtime::AppDocument::from_projects(
            serde_json::from_value(json!([{"id":1,"context_id":"shop",
                "factories":[{"id":2,"mechanics":[{"id":3,"enabled":false,"mechanic":draft}]}],
                "universes":[{"id":6,"mechanics":[{"id":7,"enabled":false,
                    "mechanic":{"type":"local","location":{"kind":"space"},"mechanic":draft}}]}]
            }]))
            .unwrap(),
        );
        rt.import_document_value(serde_json::to_value(doc).unwrap())
            .unwrap();
    }
    MetatorioMcp::for_tests(Arc::new(TestHost { state }))
}

#[tokio::test]
async fn template_discovery_is_paged_static_and_exclusive() {
    let mcp = workshop();
    let schema = json!(mcp.get_tool("get_planning_state").unwrap().input_schema);
    assert!(schema["properties"]["forms"].is_object());
    for spelling in [r#""template""#, r#""plant""#, r#""orbital-drop""#] {
        assert!(schema.to_string().contains(spelling), "{spelling}");
    }
    for invalid in [
        json!({"form":true}),
        json!({"mechanic":{"template":{"kind":"plant"},"id":3}}),
        json!({"mechanic":{"template":{"kind":"plant"}},"piker":{"prototype":"item"}}),
    ] {
        assert!(serde_json::from_value::<PlanningStateParams>(invalid).is_err());
    }
    let read = |q| mcp.get_planning_state(params(q));
    for invalid in [
        json!({"forms":true,"project":1}),
        json!({"forms":true,"picker":"fuel"}),
        json!({"forms":true,"mechanic":3}),
        json!({"forms":true,"recompute":true}),
        json!({"forms":true,"check_machines":true}),
        json!({"project":1,"target":{"factory":2},"mechanic":{"template":{"kind":"process"}}}),
        json!({"project":1,"target":{"universe":6},"mechanic":{"template":{"kind":"process"}},"recompute":true}),
        json!({"project":1,"target":{"factory":2},"mechanic":{"template":{"kind":"process"}},"picker":{"prototype":"machine"}}),
    ] {
        assert!(read(invalid.clone()).await.is_err(), "{invalid}");
    }
    assert!(
        payload(read(json!({})).await.unwrap())
            .get("forms")
            .is_none()
    );
    let forms = metatorio_runtime::editor::forms();
    for i in 0..=forms.len() {
        let part = payload(
            read(json!({"forms":true,"offset":i,"limit":1}))
                .await
                .unwrap(),
        );
        assert_eq!(part["page"]["totals"]["forms"], forms.len());
        assert_eq!(part["forms"], json!(&forms[i..(i + 1).min(forms.len())]));
        assert!(part.get("edit_guard").is_none());
    }
}

#[tokio::test]
async fn a_template_can_create_a_whole_operating_point_without_a_placeholder_row() {
    let mcp = workshop();
    let read = |q| mcp.get_planning_state(params(q));
    let state = mcp.host.state();
    let catalog = payload(read(json!({"forms":true})).await.unwrap());
    let process = catalog["forms"]
        .as_array()
        .unwrap()
        .iter()
        .find(|form| form["required_selection"] == "process")
        .unwrap();
    assert_eq!(
        process["selectors"][0]["picker"],
        json!({"prototype":"process"})
    );
    assert!(
        process["components"]
            .as_array()
            .unwrap()
            .contains(&json!("machine"))
    );
    let template = json!({"template":{"kind":process["kind"],"fields":[]}});
    let role = &process["selectors"][0]["role"];
    assert_eq!(role, "process");
    for (kind, scope) in [("factory", 2), ("universe", 6)] {
        let view = state.runtime.lock().unwrap().state().read_snapshot();
        // A missing provider/key is an error on the original row. It
        // cannot prevent the client from learning which choice to repair
        // or from obtaining a guard against the published generation.
        let old = if kind == "factory" { 3 } else { 7 };
        let missing = payload(
            read(json!({"project":1,"target":{(kind):scope},"mechanic":old}))
                .await
                .unwrap(),
        );
        assert_eq!(missing["mechanic"]["id"], old);
        assert_eq!(
            missing["mechanic"]["mechanic"]["process"],
            json!(metatorio_core::ProcessKey::default())
        );
        assert!(missing["expansion"]["error"].is_string());
        let mut template = template.clone();
        if kind == "universe" {
            template["location"] = json!({"kind":"space"});
        }
        let choices = || {
            read(
                json!({"project":1,"target":{(kind):scope},"mechanic":template,
            "picker":{"prototype":role},"limit":1,"offset":1}),
            )
        };
        let page = payload(choices().await.unwrap());
        assert_eq!(missing["edit_guard"], page["edit_guard"]);
        assert_eq!(page["mechanic"], template);
        assert_eq!(page["page"]["totals"]["options.choices"], 2);
        let key = &page["options"]["choices"][0]["process"];
        // Keys contain canonical JSON. A string choice must not alias a number.
        assert_eq!(key["id"], r#""9007199254740993""#);
        let mut trial = template.clone();
        trial["template"]["fields"] = json!([{"select":{"role":role,"value":key}}]);
        let proposed = payload(
            read(json!({"project":1,"target":{(kind):scope},"mechanic":trial}))
                .await
                .unwrap(),
        );
        assert_eq!(proposed["level"], "template");
        assert_eq!(proposed["configuration"]["process"], *key);
        assert!(proposed["configuration"].get("id").is_none());
        assert_eq!(proposed["edit_guard"], page["edit_guard"]);
        assert_eq!(proposed["expansion"]["outputs"][0]["amount"], 2.);
        assert!(proposed["returns"].as_array().unwrap().is_empty());
        assert!(proposed["site"]["machine_allowed"].is_boolean());
        if kind == "universe" {
            assert_eq!(proposed["site"]["surface"], "space-platform");
            assert_eq!(
                proposed["expansion"]["inputs"][0]["location"],
                trial["location"]
            );
        }
        let mut add = json!({"mechanic":trial["template"]});
        if kind == "universe" {
            add["location"] = json!({"kind":"space"});
        }
        let commit = |expected: &Value| {
            mcp.dispatch(params(json!({
                "expected":expected,"message":{"scope":"edit","action":{"project":1,
                    "target":{(kind):scope},"action":{"add-mechanic":add}}}
            })))
        };
        // Reinstall identical names and keys at a new generation. A client
        // cannot submit an old page even if the document itself did not move.
        install_shop(&mut state.runtime.lock().unwrap());
        let stale = commit(&page["edit_guard"]).await.unwrap_err();
        assert_eq!(stale.data.unwrap()["code"], "stale-edit");
        let fresh = payload(choices().await.unwrap());
        assert_eq!(fresh["revision"], page["revision"]);
        assert_ne!(fresh["edit_guard"], page["edit_guard"]);
        assert_eq!(fresh["options"], page["options"]);
        assert!(view.is_current(state.runtime.lock().unwrap().state()));
        let receipt = payload(commit(&fresh["edit_guard"]).await.unwrap());
        assert_eq!(receipt["created"]["mechanics"].as_array().unwrap().len(), 1);
        let id = &receipt["created"]["mechanics"][0];
        let row = payload(
            read(json!({"project":1,"target":{(kind):scope},"mechanic":id}))
                .await
                .unwrap(),
        );
        assert_eq!(row["target"], json!({(kind):scope}));
        assert_eq!(&row["mechanic"]["id"], id);
        let fields = &row["mechanic"]["mechanic"];
        assert_eq!(&fields["process"], key);
        assert_eq!(row["expansion"], proposed["expansion"]);
        assert_eq!(row["site"], proposed["site"]);
        assert_eq!(*fields, proposed["configuration"]);
        assert_eq!(fields["machine"]["id"], "box");
        assert_eq!(row["expansion"]["inputs"][0]["amount"], 1.);
        assert_eq!(row["expansion"]["outputs"][0]["amount"], 2.);
        let location = row["expansion"]["outputs"][0].get("location");
        if kind == "factory" {
            assert!(location.is_none());
        } else {
            assert_eq!(location, Some(&json!({"kind":"space"})));
        }
        let tail = payload(
            read(json!({"project":1,"target":{(kind):scope},"mechanic":id,"offset":1,"limit":1}))
                .await
                .unwrap(),
        );
        assert_eq!(tail["page"]["totals"]["expansion.outputs"], 1);
        assert_eq!(tail["expansion"]["inputs"], json!([]));
        assert_eq!(tail["expansion"]["outputs"], json!([]));
        assert_eq!(row["mechanic"], tail["mechanic"]);
    }
}

#[test]
fn pollutant_search_uses_the_auxiliary_locale_without_crossing_namespaces() {
    let mcp = workshop();
    let rt = mcp.host.state().runtime.lock().unwrap();
    let store = rt.context_store_by_id("shop").unwrap();
    let index = crate::app::CatalogIndex {
        processes: metatorio_core::Processes::options(store).collect(),
        names: [
            (
                "airborne-pollutant/mist".into(),
                "酸[color=red]雾[/color]".into(),
            ),
            ("airborne-pollutant/plate".into(), "错误别名".into()),
        ]
        .into(),
        ..Default::default()
    };
    let results = crate::app::filter_processes(&index, Some("酸雾"));
    assert_eq!(results.len(), 1);
    assert_eq!(results[0].process, index.processes[0].process);
    assert!(crate::app::filter_processes(&index, Some("错误别名")).is_empty());
}

#[tokio::test]
async fn discover_and_select_whole_operating_points_without_recommendations() {
    let mcp = workshop();
    assert!(mcp.get_tool("suggest").is_none());
    let list = |name: &str, offset: usize| {
        mcp.list_prototypes(params(json!({
        "kind":"process","name_contains":name,"limit":1,"offset":offset})))
    };
    let first = payload(list("scrap ore", 0).await.unwrap());
    let next = payload(list("sort", 1).await.unwrap());
    let fast = payload(list("高速", 0).await.unwrap());
    assert_eq!(first["total"], 2);
    assert_eq!(first["page"]["totals"]["entries"], 2);
    let entry = &first["entries"][0];
    assert_eq!(entry["machine"]["quality"], "normal");
    assert_eq!(
        entry["items"],
        json!([
            {"id":"plate","quality":"normal"},
            {"id":"plate","quality":"rare"},
            {"id":"scrap-ore","quality":"normal"}
        ])
    );
    assert_eq!(entry["pollutants"], json!(["mist"]));
    for needle in ["rare", "mist"] {
        let page = payload(list(needle, 0).await.unwrap());
        assert_eq!(page["matched"], 1);
        assert_eq!(page["entries"], first["entries"]);
    }
    assert!(next["entries"][0].get("pollutants").is_none());
    assert_eq!(next["matched"], 2);
    assert_eq!(fast["matched"], 1);
    assert_eq!(next["entries"], fast["entries"]);
    assert_eq!(fast["entries"][0]["facets"][0]["value"], "fast");
    assert_ne!(
        first["entries"][0]["process"],
        next["entries"][0]["process"]
    );
    assert_eq!(payload(list("_ -", 0).await.unwrap())["matched"], 0);
    let key = &next["entries"][0]["process"];
    assert!(key["id"].as_str().unwrap().contains("9007199254740993"));
    assert_eq!(key["provider"], "bench");
    assert_eq!(key["revision"], 3);
    for (kind, scope, mechanic) in [("factory", 2, 3), ("universe", 6, 7)] {
        let query = |role: &str| {
            mcp.get_planning_state(params(json!({
            "project":1,"target":{(kind):scope},"mechanic":mechanic,"picker":{"prototype":role},
            "offset":1,"limit":1})))
        };
        assert!(query("machine").await.is_err());
        let choices = payload(query("process").await.unwrap());
        assert_eq!(choices["options"]["choices"], next["entries"]);
        assert_eq!(choices["page"]["totals"]["options.choices"], 2);
        let set = |id: &str| {
            mcp.dispatch(params(json!({
                "expected":choices["edit_guard"],"request_id":format!("{kind}-{id}"),
                "message":{"scope":"edit","action":{"project":1,"target":{(kind):scope},
                    "action":{"mechanic":{"mechanic":mechanic,"action":{"select":{
                        "role":"process","value":key}}}}}}
            })))
        };
        assert_eq!(payload(set("one").await.unwrap())["changed"], true);
        assert!(set("late").await.is_err());
    }
    let rt = mcp.host.state().runtime.lock().unwrap();
    for scope in [
        AnalysisScope::Factory(FactoryId(2)),
        AnalysisScope::Universe(metatorio_runtime::UniverseId(6)),
    ] {
        let row = rt
            .state()
            .read_scope(ProjectId(1), scope)
            .unwrap()
            .row(0)
            .local()
            .unwrap();
        assert_eq!(&json!(row.process.unwrap()), key);
        assert_eq!(row.machine.unwrap().id, "box");
    }
}

#[tokio::test]
async fn an_unbound_process_is_not_a_template_preview_and_returns_are_paged_separately() {
    let mcp = workshop();
    let read = |q| mcp.get_planning_state(params(q));
    let state = mcp.host.state();
    let before = state.runtime.lock().unwrap().state().checkpoint();
    let mut request = json!({"project":1,"target":{"factory":2},"mechanic":{"template":{"kind":"process"}},
        "picker":{"prototype":"process"},"limit":1});
    let options = payload(read(request.clone()).await.unwrap());
    let key = &options["options"]["choices"][0]["process"];
    request.as_object_mut().unwrap().remove("picker");
    assert!(read(request.clone()).await.is_err());
    request["mechanic"]["template"]["fields"] = json!([{"select":{"role":"process","value":key}}]);
    let first = payload(read(request.clone()).await.unwrap());
    assert_eq!(first["edit_guard"], options["edit_guard"]);
    assert_eq!(first["page"]["totals"]["returns"], 2);
    assert_eq!(first["page"]["totals"]["expansion.inputs"], 1);
    assert_eq!(first["page"]["totals"]["expansion.outputs"], 1);
    assert_eq!(first["returns"].as_array().unwrap().len(), 1);
    request["offset"] = json!(1);
    let last = payload(read(request.clone()).await.unwrap());
    assert_eq!(last["returns"].as_array().unwrap().len(), 1);
    assert_ne!(first["returns"], last["returns"]);
    assert!(last["expansion"]["inputs"].as_array().unwrap().is_empty());
    for page in [first, last] {
        assert_eq!(page["returns"][0][1], -1.);
        assert_eq!(page["returns"][0][2], 1.);
    }
    request["mechanic"]["template"]["fields"][0]["select"]["value"]["revision"] = json!(44);
    assert!(read(request).await.is_err());
    assert_eq!(state.runtime.lock().unwrap().state().checkpoint(), before);
}
