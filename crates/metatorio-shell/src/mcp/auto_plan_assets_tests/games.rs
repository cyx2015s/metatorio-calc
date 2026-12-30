use super::*;
use crate::extensions::select_providers;
use ecs_app::App;
use metatorio_games::{Games, Provider};
use metatorio_runtime::suggestion::Recommendations;

fn configured(selection: &str) -> MetatorioMcp {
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

fn with_games(games: Games) -> MetatorioMcp {
    let state = AppState::with_extensions(
        metatorio_bundle::BUNDLED
            .with_games(games, Vec::<std::path::PathBuf>::new())
            .unwrap(),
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
        rt.install_context("workshop".into(), store).unwrap();
        rt.set_active_context(Some("workshop".into()));
    }
    MetatorioMcp::for_tests(Arc::new(TestHost { state }))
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
    let off = configured("factorio/recommend=-,factorio/browse=-,factorio/network=-");
    for name in ["suggest", "prototype_detail", "analyze_factory_clusters"] {
        assert!(off.get_tool(name).is_none());
        assert!(on.get_tool(name).is_some());
        let message = MetatorioMcp::configured(off.host.clone(), &[name.into()])
            .err()
            .unwrap();
        assert!(
            message.contains(name) && message.contains("已禁用"),
            "{message}"
        );
    }
    assert!(off.get_tool("dispatch").is_some());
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
    let mcp = with_games(app.try_finish(Games::assemble).unwrap());
    let selected = MetatorioMcp::configured(
        mcp.host.clone(),
        &["suggest".into(), "prototype_detail".into()],
    )
    .unwrap();
    assert_eq!(selected.tools.list_all().len(), 2);
    assert!(mcp.get_tool("analyze_factory_clusters").is_none());
    assert!(mcp.get_tool("auto_plan").is_none());
    let ask = |provider: Option<&str>| {
        Parameters(
            serde_json::from_value(json!({
                "flow":DualVar::Electricity, "provider":provider,
            }))
            .unwrap(),
        )
    };
    let inspect = |provider: Option<&str>| {
        Parameters(InspectPrototype {
            context_id: None,
            kind: "item".into(),
            name: "plate".into(),
            provider: provider.map(str::to_owned),
        })
    };
    assert!(selected.suggest(ask(None)).await.is_err());
    assert!(selected.prototype_detail(inspect(None)).await.is_err());
    assert_eq!(
        payload(selected.suggest(ask(Some("empty"))).await.unwrap())["suggestions"],
        json!([])
    );
    assert_eq!(
        payload(
            selected
                .prototype_detail(inspect(Some("raw")))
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
        assert!(mcp.get_tool("auto_plan").is_none());
        assert!(mcp.get_tool("analyze_factory").is_some());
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

fn native_call<T: serde::de::DeserializeOwned>(
    document: &str,
    data: Option<&str>,
    request: serde_json::Value,
) -> Parameters<crate::app::GameRun<T>> {
    Parameters(
        serde_json::from_value(json!({
            "run_id":"native-test",
            "document":document,
            "data":data,
            "request":request,
        }))
        .unwrap(),
    )
}

#[tokio::test]
async fn detached_game_commands_cannot_write_or_consult_the_active_workspace() {
    let mcp = configured("factorio/recommend=quiet");
    let before = mcp.host.state().runtime.lock().unwrap().state().revision();
    let project = include_str!("../../../../../example/extensions/purchases/sample.metatorio");
    let dump = include_str!("../../../../../example/extensions/purchases/dump.json");
    let basic = payload(
        mcp.evaluate_game(native_call(project, Some(dump), json!({"game":"factorio"})))
            .await
            .unwrap(),
    );
    assert_eq!(basic["result"]["result"]["status"]["cost"], 14.0);
    assert_ne!(basic["result"]["context_id"], "workshop");
    let wrong = mcp
        .evaluate_game(native_call(project, None, json!({"game":"factorio"})))
        .await
        .unwrap_err();
    assert!(wrong.message.contains("dump"));
    let built_in = payload(
        mcp.evaluate_game(native_call(
            project,
            Some(dump),
            json!({
                "game":"factorio",
                "capability":"recommend",
                "input":json!({"flow":DualVar::Item(IdWithQuality::from("plate"))}).to_string(),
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
        mcp.evaluate_game(native_call(
            brass,
            None,
            json!({
                "game":"foundry", "capability":"export", "input":r#"{"allow_approximate":true}"#
            }),
        ))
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
        serde_json::from_value::<crate::app::GameRun>(json!({
            "run_id":"x","document":project,"path":"unused","request":{"game":"factorio"}
        }))
        .is_err()
    );
}

#[tokio::test]
async fn native_commands_use_the_same_cancellation_keys_as_other_mcp_reads() {
    check_native_cancellation(true).await;
    check_native_cancellation(false).await;
}

async fn check_native_cancellation(mounted: bool) {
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
    let state = if mounted {
        AppState::with_extensions(extensions)
    } else {
        AppState::without_workspace(extensions)
    };
    assert_eq!(state.has_workspace(), mounted);
    let mcp = MetatorioMcp::for_tests(Arc::new(TestHost { state }));
    let make = || {
        native_call(
            include_str!("../../../../../example/extensions/purchases/sample.metatorio"),
            Some(include_str!(
                "../../../../../example/extensions/purchases/dump.json"
            )),
            json!({"game":"factorio", "capability":"recommend","provider":"slow",
            "input":json!({"flow":DualVar::Item(IdWithQuality::from("plate"))}).to_string()}),
        )
    };
    let stop = async {
        tokio::time::timeout(std::time::Duration::from_secs(15), ready.notified())
            .await
            .unwrap();
        assert_eq!(mcp.host.state().runtime.try_lock().is_ok(), mounted);
        let duplicate = mcp.evaluate_game(make()).await.unwrap_err();
        assert!(duplicate.message.contains("标识"), "{duplicate:?}");
        mcp.cancel_analysis(Parameters(AnalysisCancellation {
            run_id: "native-test".into(),
        }))
        .await
        .unwrap();
        release.send(()).unwrap();
    };
    let (out, ()) = tokio::join!(mcp.evaluate_game(make()), stop);
    let error = out.unwrap_err();
    assert!(error.message.contains("已取消"), "{error:?}");
}

#[tokio::test]
async fn native_copy_preserves_exact_input_and_keeps_the_desktop_out_of_band() {
    let mcp = configured("factorio/recommend=quiet");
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
    let project = include_str!("../../../../../example/extensions/purchases/sample.metatorio");
    let dump = include_str!("../../../../../example/extensions/purchases/dump.json");
    let price = "project/1/factory/2/external-input/4/penalty";
    let change = |input: &str| {
        native_call(
            project,
            Some(dump),
            json!({
                "game":"factorio","capability":"parameters","input":input
            }),
        )
    };
    let duplicate = format!(r#"{{"{price}":"2","{price}":"3"}}"#);
    assert!(mcp.edit_game_copy(change(&duplicate)).await.is_err());
    assert!(
        mcp.edit_game_copy(native_call(
            "malformed",
            None,
            json!({
                "game":"foundry","capability":"export","input":"{}"
            })
        ))
        .await
        .unwrap_err()
        .message
        .contains("不支持编辑")
    );
    let result = payload(
        mcp.edit_game_copy(change(&json!({(price):"2.5"}).to_string()))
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
        mcp.copy_game_document(native_call(
            saved["document"].as_str().unwrap(),
            Some(dump),
            json!({"game":"factorio","selection":saved["selection"]}),
        ))
        .await
        .unwrap(),
    );
    assert_eq!(copy["warnings"], json!([]));
    assert_eq!(copy["selection"], saved["selection"]);
    assert_eq!(copy["document"], saved["document"]);
    let solved = payload(
        mcp.evaluate_game(native_call(
            saved["document"].as_str().unwrap(),
            Some(dump),
            json!({
                "game":"factorio","selection":saved["selection"]
            }),
        ))
        .await
        .unwrap(),
    );
    assert_eq!(solved["result"]["result"]["status"]["cost"], 5.0);
    assert_eq!(mark(), before);
}

#[tokio::test]
async fn native_game_receives_exact_companion_bytes_and_rejects_paths() {
    let mcp = configured("factorio/recommend=quiet");
    fn read(data: serde_json::Value) -> serde_json::Result<crate::app::GameRun> {
        serde_json::from_value(json!({
            "run_id":"binary-test", "document":"sample",
            "data":data, "request":{"game":"third-party"}
        }))
    }
    for (data, expected) in [
        (json!("✓"), "✓".as_bytes().to_vec()),
        (json!({"base64":"AP+A"}), vec![0, 255, 128]),
        (json!({"base64":""}), vec![]),
    ] {
        let result = mcp
            .native_game(read(data).unwrap(), |_, source, _| {
                Ok(json!({"bytes":source.data}))
            })
            .await
            .unwrap();
        assert_eq!(payload(result)["bytes"], json!(expected));
    }
    for rejected in [
        json!({"path":"hidden"}),
        json!({"base64":"AA==","path":"hidden"}),
        json!([1, 2, 3]),
    ] {
        assert!(read(rejected).is_err());
    }
    let err = mcp
        .native_game::<_, ()>(read(json!({"base64":"AB=="})).unwrap(), |_, _, _| {
            panic!("a noncanonical encoding cannot reach a loader")
        })
        .await
        .unwrap_err();
    assert!(err.message.contains("Base64"), "{err:?}");
}
