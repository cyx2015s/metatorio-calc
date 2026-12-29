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
        .add(metatorio_browser::install)
        .try_finish(Games::assemble)
        .unwrap();
    let answer = open(&games).run(Some("browse"), None, LOOKUP).unwrap();
    assert_eq!(answer.provider.as_deref(), Some("details"));
    assert_eq!(answer.result["result"]["stack_size"], 100.0);
}
