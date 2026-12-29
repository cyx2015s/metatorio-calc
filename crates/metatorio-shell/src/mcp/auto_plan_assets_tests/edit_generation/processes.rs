//! No recommendations or prototype browser. Two legal settings on the
//! same device even share their title. IDs must survive the query verbatim.
use super::*;
use metatorio_games::{Games, Provider};
use metatorio_runtime::factorio::{
    self,
    processes::{self, Declaration, Facet, Process},
};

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
        let raw = json!({"quality":{"normal":{"level":0}},
            "item":{"scrap-ore":{"stack_size":10},"plate":{"stack_size":10}},
            "container":{"box":{"inventory_size":1,"collision_box":[[0,0],[1,1]]}}});
        let store = PrototypeStore::load_with(&raw, |b| rt.catalog_passes().attach(b)).unwrap();
        rt.install_context("shop".into(), store).unwrap();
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
