use super::*;
use crate::extensions::{Extensions, select_providers};
use ecs_app::App;
use metatorio_games::{Games, Provider};
use metatorio_runtime::suggestion::Recommendations;

fn configured(selection: &str) -> MetatorioMcp {
    let mut app = App::new().add(crate::extensions::bundled_games);
    app.provide::<Provider>(Provider::new::<Recommendations>(
        "quiet",
        "Quiet",
        "Return no suggestions",
        Arc::new(|_, _| Ok(vec![])),
    ));
    let games = select_providers(app.try_finish(Games::assemble).unwrap(), selection).unwrap();
    let state = AppState::with_extensions(
        Extensions::with_games(games, Vec::<std::path::PathBuf>::new()).unwrap(),
    );
    {
        let mut rt = state.runtime.lock().unwrap();
        let store = PrototypeStore::load(&json!({
            "quality":{"normal":{"level":0}},
            "item":{"plate":{"stack_size":80}},
            "recipe":{"a":{"enabled":true,"results":[{"type":"item","name":"plate","amount":1}]},
                      "b":{"enabled":true,"results":[{"type":"item","name":"plate","amount":2}]}}
        }))
        .unwrap();
        rt.install_context("workshop".into(), store);
        rt.set_active_context(Some("workshop".into()));
    }
    MetatorioMcp {
        host: Arc::new(TestHost { state }),
    }
}

#[tokio::test]
async fn mcp_honours_explicit_choice_paging_and_disabled_services() {
    let get = |id: &str| {
        Parameters(serde_json::from_value(json!({
        "flow":DualVar::Item(IdWithQuality::from("plate")),"provider":id,"limit":1,"offset":1,
    })).unwrap())
    };
    let on = configured("factorio/recommend=quiet");
    let menu = payload(on.game_capabilities().await.unwrap());
    assert_eq!(
        menu["games"],
        json!(on.host.state().games().unwrap().descriptors())
    );
    let detail = || {
        Parameters(InspectPrototype {
            context_id: None,
            kind: "item".into(),
            name: "plate".into(),
            provider: Some("details".into()),
        })
    };
    assert_eq!(
        payload(on.prototype_detail(detail()).await.unwrap())["detail"]["stack_size"],
        80.0
    );
    assert_eq!(
        payload(on.suggest(get("catalog")).await.unwrap())["suggestions"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
    let mut default = get("catalog");
    default.0.provider = None;
    default.0.page = serde_json::from_value(json!({})).unwrap();
    assert_eq!(
        payload(on.suggest(default).await.unwrap())["suggestions"],
        json!([])
    );
    assert!(on.suggest(get("unknown")).await.is_err());
    let off = configured("factorio/recommend=-,factorio/browse=-");
    assert!(
        off.prototype_detail(detail())
            .await
            .unwrap_err()
            .message
            .contains("已禁用")
    );
    assert!(
        off.suggest(get("catalog"))
            .await
            .unwrap_err()
            .message
            .contains("已禁用")
    );
}

#[cfg(feature = "highs")]
#[tokio::test]
async fn no_draft_project_or_job_for_an_unavailable_planner() {
    for setup in ["factorio/plan=-", "factorio/candidates=-"] {
        let mcp = configured(setup);
        let before = mcp.host.state().runtime.lock().unwrap().state().revision;
        let params =
            serde_json::from_value(json!({"targets":[{"item":"plate","amount":1.0}]})).unwrap();
        let error = mcp.auto_plan(Parameters(params)).await.unwrap_err();
        assert!(error.message.contains("已禁用"), "{error:?}");
        let rt = mcp.host.state().runtime.lock().unwrap();
        assert_eq!(rt.state().revision, before);
        assert_eq!(rt.state().project_rows().len(), 0);
    }
}
