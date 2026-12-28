//! Use the generic game host only. Neither production nor the LP needs a
//! dispatch branch for this transport. Legacy inputs follow the file importer.
use ecs_app::App;
use metatorio_core::DualVar;
#[cfg(feature = "highs")]
use metatorio_games::Request;
use metatorio_games::{Games, Source};
use metatorio_runtime::factorio;
use metatorio_shell::extensions::bundled_games;
#[cfg(feature = "highs")]
use metatorio_shell::extensions::select_providers;
use serde_json::{Value, json};

const ORDERS: &str = include_str!("../../../example/extensions/purchases/sample.metatorio");
const DATA: &[u8] = include_bytes!("../../../example/extensions/purchases/dump.json");

fn bundled() -> Games {
    App::new()
        .add(bundled_games)
        .try_finish(Games::assemble)
        .unwrap()
}
fn input(document: &str) -> Source<'_> {
    Source {
        document,
        data: Some(DATA),
    }
}

#[test]
fn plain_lp_is_a_game_operation_without_optional_services() {
    let games = App::new()
        .add(factorio::install_game)
        .try_finish(Games::assemble)
        .unwrap();
    for (selection, expected, pointer) in [
        (
            r#"{"project":1,"scope":{"factory":2}}"#,
            14.,
            "/result/status/solved/cost",
        ),
        (r#"{"scope":{"universe":5}}"#, 117., "/result/status/cost"),
    ] {
        let doc = games.open("factorio", input(ORDERS), selection).unwrap();
        let answer = doc.run(None, None, "{}").unwrap();
        let cost = answer
            .result
            .pointer(pointer)
            .and_then(Value::as_f64)
            .unwrap();
        assert!((cost - expected).abs() < 1e-6, "{:?}", answer);
        assert!(answer.provider.is_none());
        assert!(doc.run(Some("plan"), None, "{}").is_err());
    }
}

#[test]
fn source_and_selection_are_checked_before_using_a_session() {
    let games = bundled();
    let mut source: Value = serde_json::from_str(ORDERS).unwrap();
    let mut copied = source["projects"][0]["factories"][0].clone();
    copied["id"] = json!(3);
    copied["external_inputs"][0]["penalty"] = json!(91);
    source["projects"][0]["factories"]
        .as_array_mut()
        .unwrap()
        .push(copied);
    let raw = source.to_string();
    let query = r#"{"scope":{"factory":3}}"#;
    let doc = games.open("factorio", input(&raw), query).unwrap();
    let answer = doc.run(None, None, "{}").unwrap().result;
    assert!(
        (answer["result"]["status"]["solved"]["cost"]
            .as_f64()
            .unwrap()
            - 182.)
            .abs()
            < 1e-6
    );
    assert_ne!(answer["scope"]["factory"], 3);
    assert!(
        answer["import_notices"]
            .as_array()
            .unwrap()
            .iter()
            .any(|n| n["code"] == "remapped-scope")
    );
    for bad in [
        "{}",
        r#"{"scope":{"factory":3},"scope":{"factory":2}}"#,
        r#"{"project":1,"factory":3}"#,
    ] {
        assert!(games.open("factorio", input(&raw), bad).is_err());
    }
    source["projects"][0]["context_id"] = json!("different-catalog");
    assert!(
        games
            .open("factorio", input(&source.to_string()), query)
            .is_err()
    );
    let missing = Source {
        document: ORDERS,
        data: None,
    };
    assert!(games.open("factorio", missing, query).is_err());
    assert!(games.open("foundry", input(ORDERS), "{}").is_err());
}

#[test]
fn exposed_commands_and_internal_capabilities_are_distinct() {
    let games = bundled();
    let ds = games.descriptors();
    let factorio = ds.iter().find(|g| g.id == "factorio").unwrap();
    let schema = &factorio.document.as_ref().unwrap().selection_schema;
    assert!(schema.pointer("/properties/scope").is_some());
    let service = |id: &str| factorio.capabilities.iter().find(|s| s.id == id).unwrap();
    assert!(service("recommend").input_schema.is_some());
    assert!(service("candidates").input_schema.is_none());
    let doc = games.open("factorio", input(ORDERS), "{}").unwrap();
    let view = doc.read::<factorio::Project>().unwrap();
    let rev = view.runtime().state().revision;
    let detail = doc
        .run(
            Some("browse"),
            None,
            r#"{"kind":"item","name":"se-arcosphere"}"#,
        )
        .unwrap();
    assert_eq!(detail.result["result"]["stack_size"], 100.0);
    let flow = serde_json::to_string(&DualVar::Item("se-arcosphere".into())).unwrap();
    let recommended = doc.run(Some("recommend"), Some("catalog"), &flow).unwrap();
    assert_eq!(recommended.provider.as_deref(), Some("catalog"));
    assert!(recommended.result["result"].is_array());
    for (capability, provider, arg) in [
        (Some("candidates"), None, "{}"),
        (Some("browse"), Some("missing"), "{}"),
        (None, Some("catalog"), "{}"),
        (None, None, r#"{"target":0}"#),
        (
            Some("browse"),
            None,
            r#"{"kind":"item","name":"bad","name":"se-arcosphere"}"#,
        ),
    ] {
        assert!(doc.run(capability, provider, arg).is_err());
    }
    assert_eq!(view.runtime().state().revision, rev);
}

#[cfg(feature = "highs")]
#[test]
fn one_native_session_compares_optimized_and_physical_planning_without_publishing() {
    let mut games = bundled();
    let source = input(ORDERS);
    for (selection, expected) in [("{}", 14.), (r#"{"scope":{"universe":5}}"#, 117.)] {
        let doc = games.open("factorio", source, selection).unwrap();
        let before = doc.run(None, None, "{}").unwrap().result;
        for provider in ["physical", "optimize"] {
            let result = doc.run(Some("plan"), Some(provider), "{}").unwrap();
            let cost = result.result["result"]["report"]["plan"]["objective"]
                .as_f64()
                .unwrap();
            assert!((cost - expected).abs() < 1e-6, "{result:?}");
            let plan = &result.result["result"]["report"]["plan"];
            let method = if provider == "optimize" {
                "column-generation"
            } else {
                "enumerated"
            };
            assert_eq!(plan["method"]["kind"], method);
            let purchases = if selection == "{}" { 1 } else { 3 };
            assert_eq!(plan["model"]["columns"]["nonzero"], purchases);
            assert_eq!(plan["candidates_used"], 0);
            if selection == "{}" {
                assert_eq!(plan["candidates"], 0);
                assert_eq!(plan["model"]["columns"]["total"], 1);
            }
            assert_eq!(result.provider.as_deref(), Some(provider));
        }
        assert_eq!(doc.run(None, None, "{}").unwrap().result, before);
    }
    let doc = games.open("factorio", source, "{}").unwrap();
    games = select_providers(games, "factorio/plan=-").unwrap();
    let request = Request {
        game: "factorio".into(),
        capability: Some("plan".into()),
        provider: None,
        input: None,
        selection: None,
    };
    let denied = games.execute(input("malformed"), &request).unwrap_err();
    assert!(denied.contains("已禁用"), "{denied}");
    assert!(doc.run(Some("plan"), None, "{}").is_ok());
}

#[test]
fn service_import_passes_follow_availability_and_are_pinned_to_the_open_document() {
    use ecs_app::order::Node;
    use metatorio_data::store::{Annotation, CatalogBuilder};
    use metatorio_games::{Capability, Operation, Preference, Provider, Service};
    use std::sync::Arc;

    struct Receipt;
    impl Annotation for Receipt {}
    struct Audit;
    impl factorio::CatalogPass for Audit {
        fn attach(&self, builder: &mut CatalogBuilder<'_>) -> Result<(), String> {
            builder.attach_resource(Receipt)
        }
    }
    impl Capability for Audit {
        const GAME: &'static str = factorio::ID;
        const ID: &'static str = "audit";
        type Provider = bool;
    }
    impl Operation for Audit {
        type Document = factorio::Project;
        type Input = metatorio_games::Empty;
        fn invoke<'a>(
            doc: &'a Self::Document,
            check: &'a bool,
            _: Self::Input,
        ) -> Result<impl serde::Serialize + 'a, String> {
            Ok(*check && doc.store().resource::<Receipt>().is_some())
        }
    }
    let mut app = App::new().add(factorio::install_game);
    app.provide::<Service>(
        Service::command::<Audit>("Audit", "Factory checks").prepare(|slots| {
            slots.provide::<dyn factorio::CatalogPass>(Node::new("receipt", Box::new(Audit)))
        }),
    );
    let games = app.try_finish(Games::assemble).unwrap();
    let absent = |games: &Games| {
        let doc = games.open("factorio", input(ORDERS), "{}").unwrap();
        assert!(
            doc.read::<factorio::Project>()
                .unwrap()
                .store()
                .resource::<Receipt>()
                .is_none()
        );
        assert!(doc.run(Some("audit"), Some("first"), "{}").is_err());
    };
    absent(&games);
    let mut implementations = App::new();
    for id in ["first", "second"] {
        implementations.provide::<Provider>(Provider::new::<Audit>(
            id,
            id,
            "Community",
            Arc::new(true),
        ));
    }
    let mut games = implementations
        .try_finish(|slots| games.extend(slots))
        .unwrap();
    let doc = games.open("factorio", input(ORDERS), "{}").unwrap();
    games
        .set_preference(factorio::ID, "audit", Preference::Disabled)
        .unwrap();
    absent(&games);
    assert!(doc.run(Some("audit"), None, "{}").is_err());
    for id in ["first", "second"] {
        assert_eq!(doc.run(Some("audit"), Some(id), "{}").unwrap().result, true);
    }
}

#[cfg(feature = "highs")]
#[test]
fn absent_candidates_do_not_waive_the_demand_or_forbid_zero_demand() {
    let games = bundled();
    let mut source: Value = serde_json::from_str(ORDERS).unwrap();
    for demand in [1., 0.] {
        for kind in ["factories", "universes"] {
            let scope = &mut source["projects"][0][kind][0];
            scope["external_inputs"] = json!([]);
            for target in scope["targets"].as_array_mut().unwrap() {
                target["amount"] = json!(demand);
            }
        }
        let raw = source.to_string();
        for selection in ["{}", r#"{"scope":{"universe":5}}"#] {
            let doc = games.open("factorio", input(&raw), selection).unwrap();
            for provider in ["physical", "optimize"] {
                let result = doc.run(Some("plan"), Some(provider), "{}");
                if demand == 0. {
                    let report = result.unwrap().result;
                    assert_eq!(report["result"]["report"]["plan"]["objective"], 0.);
                    assert_eq!(report["result"]["mechanics"], json!([]));
                } else {
                    let reason = result.unwrap_err();
                    assert!(
                        reason.contains("供给")
                            || reason.contains("不可行")
                            || reason.contains("无可行解"),
                        "{reason}"
                    );
                }
            }
        }
    }
}
