//! Consumer-side contract test. Also runs with no detail implementation or LP backend.
use ecs_app::App;
use metatorio_games::{Games, Preference, Provider};
use metatorio_runtime::factorio;
use metatorio_runtime::factorio::browse::{Browser, PrototypeDetail, install_service};
use std::sync::Arc;

#[path = "../../../tests/support/purchases.rs"]
mod purchases;
use purchases::{LOCAL, LOOKUP, ORDERS, input};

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
    let open = |games: &Games| {
        games
            .open(metatorio_factorio_catalog::ID, input(ORDERS), LOCAL)
            .unwrap()
    };
    let reader = open(&games);
    let answer = reader.run(Some("browse"), None, LOOKUP).unwrap();
    assert_eq!(answer.provider.as_deref(), Some("names"));
    assert_eq!(answer.result["result"]["name"], "se-arcosphere");
    assert!(answer.result["result"]["stack_size"].is_null());
    assert!(reader.run(Some("browse"), Some("details"), LOOKUP).is_err());
    games
        .set_preference(
            metatorio_factorio_catalog::ID,
            "browse",
            Preference::Disabled,
        )
        .unwrap();
    assert!(
        open(&games)
            .run(Some("browse"), Some("names"), LOOKUP)
            .is_err()
    );
}
