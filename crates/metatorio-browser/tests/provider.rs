//! Consumer-side contract test. Also runs with no detail implementation or LP backend.
use ecs_app::App;
use metatorio_browser::{Browser, PrototypeDetail, install_service};
use metatorio_games::{Games, Preference, Provider, Session, Source};
use metatorio_runtime::factorio;
use std::sync::Arc;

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
fn a_standalone_reader_can_choose_a_provider_without_installing_details() {
    let mut app = App::new().add(factorio::install_game).add(install_service);
    app.provide::<Provider>(
        Provider::new::<Browser>(
            "names",
            "Names",
            "Only the name of a known item",
            Arc::new(|p| {
                Ok(p.store.item(p.name).map(|item| PrototypeDetail {
                    name: item.name.clone(),
                    kind: p.kind.into(),
                    ..Default::default()
                }))
            }),
        )
        .preferred(),
    );
    let mut games = app.try_finish(Games::assemble).unwrap();
    let reader = open(&games);
    let answer = reader.run(Some("browse"), None, LOOKUP).unwrap();
    assert_eq!(answer.provider.as_deref(), Some("names"));
    assert_eq!(answer.result["result"]["name"], "se-arcosphere");
    assert!(answer.result["result"]["stack_size"].is_null());
    assert!(reader.run(Some("browse"), Some("details"), LOOKUP).is_err());
    games
        .set_preference(factorio::ID, "browse", Preference::Disabled)
        .unwrap();
    assert!(
        open(&games)
            .run(Some("browse"), Some("names"), LOOKUP)
            .is_err()
    );
}

#[cfg(feature = "details")]
#[test]
fn the_optional_provider_uses_the_same_session_contract() {
    let games = App::new()
        .add(factorio::install_game)
        .add(metatorio_browser::install)
        .try_finish(Games::assemble)
        .unwrap();
    let answer = open(&games).run(Some("browse"), None, LOOKUP).unwrap();
    assert_eq!(answer.provider.as_deref(), Some("details"));
    assert_eq!(answer.result["result"]["stack_size"], 100.0);
}
