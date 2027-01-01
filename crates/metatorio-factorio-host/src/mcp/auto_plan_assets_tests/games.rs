#[path = "../../../../../tests/support/purchases.rs"]
mod purchases;
use super::*;
use crate::extensions::select_providers;
use ecs_app::App;
use metatorio_games::{Games, Provider};
use metatorio_runtime::suggestion::Recommendations;
use purchases::{DUMP, LOCAL, ORDERS};
use test_client::call;

fn configured(selection: &str) -> FactoryTools {
    let mut app = App::new().add(metatorio_bundle::bundled_games);
    app.provide::<Provider>(Provider::new::<Recommendations>(
        "quiet",
        "Quiet",
        "Return no suggestions",
        Arc::new(|_, _, _| Ok(())),
    ));
    let games = select_providers(app.try_finish(Games::assemble).unwrap(), selection).unwrap();
    with_games(games)
}

fn with_games(games: Games) -> FactoryTools {
    let state = FactorioEditor::with_extensions(
        metatorio_bundle::BUNDLED
            .with_games(games, Vec::<std::path::PathBuf>::new())
            .unwrap(),
    )
    .unwrap();
    {
        let mut rt = state.runtime.lock().unwrap();
        let dump = json!({
            "quality":{"normal":{"level":0}},
            "item":{"plate":{"stack_size":80}},
            "recipe":{"a":{"enabled":true,"results":[{"type":"item","name":"plate","amount":1}]},
                      "b":{"enabled":true,"results":[{"type":"item","name":"plate","amount":2}]}}
        });
        let store = PrototypeStore::load_with(&dump, |b| rt.catalog_passes().attach(b)).unwrap();
        rt.install_context("workshop".into(), store).unwrap();
        rt.set_active_context(Some("workshop".into()));
    }
    FactoryTools::new(Arc::new(TestHost { state }))
}

#[tokio::test]
async fn mcp_honours_explicit_choice_paging_and_disabled_services() {
    let get = |id: &str| {
        json!({
            "resource":{"flow":DualVar::item(IdWithQuality::from("plate"))},"provider":id,"limit":1,"offset":1,
        })
    };
    let host = configured("factorio/recommend=quiet");
    let on = &host.server;
    let menu = payload(call(on, "game_capabilities", json!({})).await.unwrap());
    assert_eq!(
        menu["games"],
        json!(host.host.state().games().unwrap().descriptors())
    );
    let detail = || json!({"kind":"item","name":"plate","provider":"details"});
    assert_eq!(
        payload(call(on, "prototype_detail", detail()).await.unwrap())["detail"]["stack_size"],
        80.0
    );
    assert_eq!(
        payload(call(on, "suggest", get("catalog")).await.unwrap())["suggestions"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
    let default = json!({"resource":{"flow":DualVar::item(IdWithQuality::from("plate"))}});
    assert_eq!(
        payload(call(on, "suggest", default).await.unwrap())["suggestions"],
        json!([])
    );
    assert!(call(on, "suggest", get("unknown")).await.is_err());

    let off = configured("factorio/recommend=-,factorio/browse=-,factorio/network=-").server;
    for name in ["suggest", "prototype_detail", "analyze_factory_clusters"] {
        assert!(off.get_tool(name).is_none());
        assert!(on.get_tool(name).is_some());
        assert!(off.clone().select(&[name.into()]).is_err());
        assert!(call(&off, name, json!({})).await.is_err());
    }
    assert!(off.get_tool("dispatch").is_some());
    assert!(call(&off, "prototype_detail", detail()).await.is_err());
    assert!(call(&off, "suggest", get("catalog")).await.is_err());
}

#[tokio::test]
async fn explicit_only_plugins_are_discoverable_without_defaults_or_bundled_algorithms() {
    let mut app = App::new()
        .add(metatorio_runtime::factorio::install_game)
        .add(metatorio_runtime::suggestion::install_service)
        .add(metatorio_runtime::factorio::browse::install_service);
    app.provide::<Provider>(Provider::new::<Recommendations>(
        "empty",
        "Empty",
        "A deliberately empty answer",
        Arc::new(|_, _, _| Ok(())),
    ));
    app.provide::<Provider>(
        Provider::new::<metatorio_runtime::factorio::browse::Browser>(
            "raw",
            "Raw",
            "Only the prototype name",
            Arc::new(|p| {
                Ok(Some(PrototypeDetail {
                    name: p.name.to_owned(),
                    ..Default::default()
                }))
            }),
        ),
    );
    let server = with_games(app.try_finish(Games::assemble).unwrap()).server;
    assert!(server.get_tool("analyze_factory_clusters").is_none());
    assert!(server.get_tool("auto_plan").is_none());
    let selected = server
        .select(&["suggest".into(), "prototype_detail".into()])
        .unwrap();
    assert_eq!(selected.tool_names().len(), 2);
    let ask = |provider: Option<&str>| json!({"resource":{"flow":DualVar::electricity()},"provider":provider});
    let inspect =
        |provider: Option<&str>| json!({"kind":"item","name":"plate","provider":provider});
    assert!(call(&selected, "suggest", ask(None)).await.is_err());
    assert!(
        call(&selected, "prototype_detail", inspect(None))
            .await
            .is_err()
    );
    assert_eq!(
        payload(
            call(&selected, "suggest", ask(Some("empty")))
                .await
                .unwrap()
        )["suggestions"],
        json!([])
    );
    assert_eq!(
        payload(
            call(&selected, "prototype_detail", inspect(Some("raw")))
                .await
                .unwrap()
        )["detail"]["name"],
        "plate"
    );
}

#[cfg(feature = "highs")]
#[tokio::test]
async fn no_draft_project_or_job_for_an_unavailable_planner() {
    for setup in ["factorio/plan=-", "factorio/candidates=-"] {
        let mcp = configured(setup);
        let server = &mcp.server;
        assert!(server.get_tool("auto_plan").is_none());
        assert!(server.get_tool("analyze_factory").is_some());
        let before = mcp.host.state().runtime.lock().unwrap().state().revision();
        let params =
            serde_json::from_value(json!({"targets":[{"item":"plate","amount":1.0}]})).unwrap();
        let error = mcp.auto_plan(Parameters(params)).await.unwrap_err();
        assert!(error.message.contains("已禁用"), "{error:?}");
        let rt = mcp.host.state().runtime.lock().unwrap();
        assert_eq!(rt.state().revision(), before);
        assert_eq!(rt.state().project_rows().len(), 0);
    }
}

fn native_call(document: &str, data: Option<&str>, request: Value) -> Value {
    json!({"run_id":"native-test","document":document,"data":data,"request":request})
}

#[tokio::test]
async fn detached_game_commands_cannot_write_or_consult_the_active_workspace() {
    let mcp = configured("factorio/recommend=quiet");
    let server = mcp.server;
    let before = mcp.host.state().runtime.lock().unwrap().state().revision();
    let basic = payload(
        call(
            &server,
            "evaluate_game",
            native_call(
                ORDERS,
                Some(DUMP),
                json!({"game":"factorio","selection":LOCAL}),
            ),
        )
        .await
        .unwrap(),
    );
    assert_eq!(basic["result"]["result"]["status"]["cost"], 14.0);
    assert_ne!(basic["result"]["context_id"], "workshop");
    let wrong = call(
        &server,
        "evaluate_game",
        native_call(ORDERS, None, json!({"game":"factorio","selection":LOCAL})),
    )
    .await
    .unwrap_err();
    assert!(wrong.message.contains("dump"));
    let built_in = payload(
        call(&server,"evaluate_game", native_call(
            ORDERS,
            Some(DUMP),
            json!({
                "game":"factorio", "selection":LOCAL,
                "capability":"recommend",
                "input":json!({"resource":{"flow":DualVar::item(IdWithQuality::from("plate"))}}).to_string(),
            }),
        ))
        .await
        .unwrap(),
    );
    assert_eq!(built_in["provider"], "quiet");
    assert_eq!(built_in["result"]["result"]["total"], 0);
    assert_eq!(built_in["result"]["result"]["entries"], json!([]));

    let brass = include_str!("../../../../metatorio-foundry/fixtures/brass-oriented.json");
    let result = payload(
        call(
            &server,
            "evaluate_game",
            native_call(
                brass,
                None,
                json!({
                    "game":"foundry", "capability":"export", "input":r#"{"allow_approximate":true}"#
                }),
            ),
        )
        .await
        .unwrap(),
    );
    assert_eq!(result["provider"], "equipment");
    assert_eq!(result["result"]["model"]["fidelity"], "approximate");
    assert_eq!(
        mcp.host.state().runtime.lock().unwrap().state().revision(),
        before
    );
    assert!(
        serde_json::from_value::<metatorio_game_mcp::GameRun>(json!({
            "run_id":"x","document":ORDERS,"path":"unused","request":{"game":"factorio","selection":LOCAL}
        }))
        .is_err()
    );
}

#[tokio::test]
async fn native_commands_use_the_same_cancellation_keys_as_other_mcp_reads() {
    let ready = Arc::new(tokio::sync::Notify::new());
    let (release, wait) = std::sync::mpsc::channel();
    let wait = std::sync::Mutex::new(wait);
    let mut app = App::new().add(metatorio_bundle::bundled_games);
    let started = ready.clone();
    app.provide::<Provider>(Provider::new::<Recommendations>(
        "slow",
        "Slow",
        "Pause until canceled",
        Arc::new(move |_, _, _| {
            started.notify_one();
            wait.lock()
                .unwrap()
                .recv_timeout(std::time::Duration::from_secs(15))
                .map_err(|e| e.to_string())?;
            Ok(())
        }),
    ));
    let games = app.try_finish(Games::assemble).unwrap();
    let extensions = metatorio_bundle::BUNDLED
        .with_games(games, Vec::<std::path::PathBuf>::new())
        .unwrap();
    let state = FactorioEditor::with_extensions(extensions).unwrap();
    let mcp = FactoryTools::new(Arc::new(TestHost { state }));
    let server = mcp.server;
    let make = || {
        native_call(
            ORDERS,
            Some(DUMP),
            json!({"game":"factorio","selection":LOCAL,"capability":"recommend","provider":"slow",
            "input":json!({"resource":{"flow":DualVar::item(IdWithQuality::from("plate"))}}).to_string()}),
        )
    };
    let stop = async {
        tokio::time::timeout(std::time::Duration::from_secs(15), ready.notified())
            .await
            .unwrap();
        assert!(mcp.host.state().runtime.try_lock().is_ok());
        let duplicate = call(&server, "evaluate_game", make()).await.unwrap_err();
        assert!(duplicate.message.contains("标识"), "{duplicate:?}");
        call(&server, "cancel_analysis", json!({"run_id":"native-test"}))
            .await
            .unwrap();
        release.send(()).unwrap();
    };
    let (out, ()) = tokio::join!(call(&server, "evaluate_game", make()), stop);
    let error = out.unwrap_err();
    assert!(error.message.contains("已取消"), "{error:?}");
}

#[tokio::test]
async fn native_copy_preserves_exact_input_and_keeps_the_desktop_out_of_band() {
    let mcp = configured("factorio/recommend=quiet");
    let server = mcp.server;
    let mark = || {
        mcp.host
            .state()
            .runtime
            .lock()
            .unwrap()
            .state()
            .checkpoint()
    };
    let before = mark();
    let price = "project/1/factory/2/external-input/4/penalty";
    let change = |input: &str| {
        native_call(
            ORDERS,
            Some(DUMP),
            json!({
                "game":"factorio","selection":LOCAL,"capability":"parameters","input":input
            }),
        )
    };
    let duplicate = format!(r#"{{"{price}":"2","{price}":"3"}}"#);
    assert!(
        call(&server, "edit_game_copy", change(&duplicate))
            .await
            .is_err()
    );
    assert!(
        call(
            &server,
            "edit_game_copy",
            native_call(
                "malformed",
                None,
                json!({
                    "game":"foundry","capability":"export","input":"{}"
                })
            )
        )
        .await
        .unwrap_err()
        .message
        .contains("不支持编辑")
    );
    let result = payload(
        call(
            &server,
            "edit_game_copy",
            change(&json!({(price):"2.5"}).to_string()),
        )
        .await
        .unwrap(),
    );
    assert_eq!(result["changed"], true);
    assert!(result["provider"].is_string());
    let saved = &result["saved"];
    let warnings = saved["warnings"].as_array().unwrap();
    assert_eq!(warnings.len(), 1);
    assert!(warnings[0].as_str().unwrap().contains("format-upgrade"));
    let copy = payload(
        call(
            &server,
            "copy_game_document",
            native_call(
                saved["document"].as_str().unwrap(),
                Some(DUMP),
                json!({"game":"factorio","selection":saved["selection"]}),
            ),
        )
        .await
        .unwrap(),
    );
    assert_eq!(copy["warnings"], json!([]));
    assert_eq!(copy["selection"], saved["selection"]);
    assert_eq!(copy["document"], saved["document"]);
    let solved = payload(
        call(
            &server,
            "evaluate_game",
            native_call(
                saved["document"].as_str().unwrap(),
                Some(DUMP),
                json!({
                    "game":"factorio","selection":saved["selection"]
                }),
            ),
        )
        .await
        .unwrap(),
    );
    assert_eq!(solved["result"]["result"]["status"]["cost"], 5.0);
    assert_eq!(mark(), before);
}
