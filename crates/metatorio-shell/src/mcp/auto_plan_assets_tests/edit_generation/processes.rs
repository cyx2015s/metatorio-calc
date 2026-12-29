//! No recommendations or prototype browser. Two legal settings on the
//! same device even share their title. IDs must survive the query verbatim.
use super::*;
use metatorio_games::{Games, Provider};
use metatorio_runtime::factorio::{
    self,
    processes::{self, Declaration, Facet, Process},
};

fn install_shop(rt: &mut metatorio_runtime::Runtime) {
    let raw = json!({"quality":{"normal":{"level":0}},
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
                        ports: vec![
                            (DualVar::Item("scrap-ore".into()), -1.),
                            (DualVar::Item("plate".into()), 1. + i as f64),
                        ],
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
        rt.import_document_value(json!({"projects":[{"id":1,"context_id":"shop",
            "factories":[{"id":2,"mechanics":[{"id":3,"enabled":false,"mechanic":draft}]}],
            "universes":[{"id":6,"mechanics":[{"id":7,"enabled":false,
                "mechanic":{"type":"local","location":{"kind":"space"},"mechanic":draft}}]}]
        }]}))
        .unwrap();
    }
    MetatorioMcp::for_tests(Arc::new(TestHost { state }))
}

#[tokio::test]
async fn template_discovery_is_paged_static_and_exclusive() {
    let mcp = workshop();
    let schema = json!(mcp.get_tool("get_planning_state").unwrap().input_schema);
    assert!(schema["properties"]["forms"].is_object());
    for spelling in [r#""create""#, r#""plant""#, r#""orbital-drop""#] {
        assert!(schema.to_string().contains(spelling), "{spelling}");
    }
    for invalid in [
        json!({"form":true}),
        json!({"mechanic":{"create":"plant","id":3}}),
        json!({"mechanic":{"create":"plant"},"piker":{"prototype":"item"}}),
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
        json!({"project":1,"factory":2,"mechanic":{"create":"process"}}),
        json!({"project":1,"universe":6,"mechanic":{"create":"process"},"recompute":true}),
        json!({"project":1,"factory":2,"mechanic":{"create":"process"},"picker":{"prototype":"machine"}}),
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
    let template = json!({"create":process["kind"]});
    let role = &process["selectors"][0]["role"];
    assert_eq!(role, "process");
    for (kind, scope) in [("factory", 2), ("universe", 6)] {
        let view = state.runtime.lock().unwrap().state().read_snapshot();
        // A missing provider/key is an error on the original row. It
        // cannot prevent the client from learning which choice to repair
        // or from obtaining a guard against the published generation.
        let old = if kind == "factory" { 3 } else { 7 };
        let missing = payload(
            read(json!({"project":1,(kind):scope,"mechanic":old}))
                .await
                .unwrap(),
        );
        assert_eq!(missing["mechanic"]["id"], old);
        assert_eq!(
            missing["mechanic"]["mechanic"]["process"],
            json!(metatorio_core::ProcessKey::default())
        );
        assert!(missing["expansion"]["error"].is_string());
        let choices = || {
            read(json!({"project":1,(kind):scope,"mechanic":template,
            "picker":{"prototype":role},"limit":1,"offset":1}))
        };
        let page = payload(choices().await.unwrap());
        assert_eq!(missing["edit_guard"], page["edit_guard"]);
        assert_eq!(page["mechanic"], template);
        assert_eq!(page["page"]["totals"]["options.choices"], 2);
        let key = &page["options"]["choices"][0]["process"];
        // Keys contain canonical JSON. A string choice must not alias a number.
        assert_eq!(key["id"], r#""9007199254740993""#);
        let mut add = json!({"mechanic":{"kind":template["create"],"fields":[
            {"select":{"role":role,"value":key}}
        ]}});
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
            read(json!({"project":1,(kind):scope,"mechanic":id}))
                .await
                .unwrap(),
        );
        assert_eq!(row["target"], json!({(kind):scope}));
        assert_eq!(&row["mechanic"]["id"], id);
        let fields = &row["mechanic"]["mechanic"];
        assert_eq!(&fields["process"], key);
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
            read(json!({"project":1,(kind):scope,"mechanic":id,"offset":1,"limit":1}))
                .await
                .unwrap(),
        );
        assert_eq!(tail["page"]["totals"]["expansion.outputs"], 1);
        assert_eq!(tail["expansion"]["inputs"], json!([]));
        assert_eq!(tail["expansion"]["outputs"], json!([]));
        assert_eq!(row["mechanic"], tail["mechanic"]);
    }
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
            "project":1,(kind):scope,"mechanic":mechanic,"picker":{"prototype":role},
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
