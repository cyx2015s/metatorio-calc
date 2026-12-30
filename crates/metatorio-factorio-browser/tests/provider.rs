//! The bundled provider is a normal consumer of the open game API.
use ecs_app::App;
use metatorio_games::{Games, Session, Source};
use metatorio_runtime::factorio;

const LOOKUP: &str = r#"{"kind":"item","name":"se-arcosphere"}"#;
fn open(games: &Games) -> Session {
    let source = Source {
        document: include_str!("../../../example/extensions/purchases/sample.metatorio"),
        data: Some(include_bytes!(
            "../../../example/extensions/purchases/dump.json"
        )),
    };
    games.open(factorio::ID, source, "{}").unwrap()
}

#[test]
fn the_optional_provider_uses_the_same_session_contract() {
    let games = App::new()
        .add(factorio::install_game)
        .add(metatorio_factorio_browser::install)
        .try_finish(Games::assemble)
        .unwrap();
    let answer = open(&games).run(Some("browse"), None, LOOKUP).unwrap();
    assert_eq!(answer.provider.as_deref(), Some("details"));
    assert_eq!(answer.result["result"]["stack_size"], 100.0);
}

#[test]
fn a_material_is_not_its_namesake_and_related_factories_do_not_become_new_roots() {
    let games = App::new()
        .add(factorio::install_game)
        .add(metatorio_factorio_browser::install)
        .try_finish(Games::assemble)
        .unwrap();
    let schema = games.descriptors()[0]
        .capabilities
        .iter()
        .find(|c| c.id == "catalog")
        .unwrap()
        .input_schema
        .clone()
        .unwrap();
    let kinds = schema["properties"]["kind"]["oneOf"].as_array().unwrap();
    assert!(kinds.iter().any(|k| k["const"] == "fluid"));
    assert!(kinds.iter().any(|k| k["const"] == ""));
    let mut data: serde_json::Value = serde_json::from_str(include_str!(
        "../../../example/extensions/purchases/dump.json"
    ))
    .unwrap();
    // A delimiter-bearing name is opaque. Material, recipe and machine
    // namespaces coexist. The same tech grants a completely unrelated row.
    let same = "A:B/@5";
    data["item"][same] = serde_json::json!({"stack_size":1});
    data["fluid"] = serde_json::json!({same:{"default_temperature":15}});
    data["assembling-machine"] = serde_json::json!({same:{"crafting_speed":1}});
    data["recipe"] = serde_json::json!({
        same:{"ingredients":[{"type":"item","name":same,"amount":1}]},
        "wet":{"ingredients":[{"type":"fluid","name":same,"amount":1}]},
        "unrelated":{}
    });
    data["technology"] = serde_json::json!({"gate":{"effects":[
        {"type":"unlock-recipe","recipe":"wet"},
        {"type":"unlock-recipe","recipe":"unrelated"}
    ]}});
    let session = games
        .open(
            "factorio",
            Source {
                document: include_str!("../../../example/extensions/purchases/sample.metatorio"),
                data: Some(&serde_json::to_vec(&data).unwrap()),
            },
            "{}",
        )
        .unwrap();
    let read = |kind: &str, direct_only: bool| {
        session.run(
            Some("catalog"),
            None,
            &serde_json::json!({
                "kind":kind, "query":same,"exact_id":true,"direct_only":direct_only
            })
            .to_string(),
        )
    };
    let rows = read("fluid", false).unwrap().result;
    let rows = rows["result"].as_array().unwrap();
    assert_eq!(rows.len(), 3);
    assert_eq!(
        rows[0],
        serde_json::json!({"name":same,"kind":"fluid","prototype_type":"fluid","direct":true})
    );
    assert!(
        rows.iter()
            .any(|r| r["kind"] == "recipe" && r["name"] == "wet" && r["direct"] == false)
    );
    assert!(
        rows.iter()
            .any(|r| r["kind"] == "technology" && r["name"] == "gate")
    );
    assert_eq!(
        read("item", false).unwrap().result["result"]
            .as_array()
            .unwrap()
            .len(),
        2
    );
    assert_eq!(
        read("", true).unwrap().result["result"]
            .as_array()
            .unwrap()
            .len(),
        4
    );
    assert!(read("unknown", false).is_err());
    let lookup = |kind: &str| {
        session
            .run(
                Some("browse"),
                None,
                &serde_json::json!({"kind":kind, "name":same}).to_string(),
            )
            .unwrap()
            .result
    };
    assert_eq!(lookup("item")["result"]["stack_size"], 1.);
    assert!(lookup("unknown")["result"].is_null());
}
