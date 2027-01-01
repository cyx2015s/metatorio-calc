//! A host can implement the typed service without depending on the catalog
//! recommender, its algorithms or a concrete solver backend.
use ecs_app::App;
use metatorio_core::DualVar;
use metatorio_core::mechanic::MechanicKind;
use metatorio_data::store::PrototypeGroup;
use metatorio_factorio_catalog::preset::SelectionEdit;
use metatorio_factorio_catalog::preset::{MechanicAction, Suggestion};
use metatorio_games::{Games, Provider, Source};
use metatorio_runtime::{
    Runtime, factorio,
    suggestion::{Recommendations, install_service},
};
use std::sync::Arc;

#[test]
fn a_plain_runtime_does_not_silently_install_a_recommender() {
    let rt = Runtime::new();
    let games = rt.games();
    assert!(games.contains_document::<factorio::Project>());
    assert!(
        games
            .descriptors()
            .iter()
            .all(|game| game.capabilities.iter().all(|c| c.id != "recommend"))
    );
    assert!(games.select::<Recommendations>(None).is_err());
    assert!(games.select::<Recommendations>(Some("catalog")).is_err());
}

#[test]
fn an_independent_provider_can_run_on_the_original_project_without_a_catalog_fallback() {
    let contract = App::new()
        .add(factorio::install_game)
        .add(install_service)
        .try_finish(Games::assemble)
        .unwrap();
    let descriptors = contract.descriptors();
    let [command] = descriptors[0].capabilities.as_slice() else {
        panic!("expected only the recommendation contract")
    };
    assert_eq!(command.id, "recommend");
    assert!(command.input_schema.is_some());
    assert!(command.providers.is_empty());
    assert!(command.unavailable.is_some());
    assert!(contract.select::<Recommendations>(None).is_err());

    let mut app = App::new();
    app.provide::<Provider>(
        Provider::new::<Recommendations>(
            "guide",
            "Guide",
            "Suggest an approved iron recipe",
            Arc::new(|source, flow, emit| {
                if flow != metatorio_core::Resource::from(DualVar::item("iron-plate".into()))
                    || source.store.get(PrototypeGroup::Recipe, "smelt").is_none()
                {
                    return Err("no approved recipe".into());
                }
                emit.push(Suggestion {
                    host: None,
                    matched_end: None,
                    preset: metatorio_factorio_catalog::preset::NewMechanic::new(
                        MechanicKind::Recipe,
                    )
                    .with(MechanicAction::Select(SelectionEdit::Recipe(
                        "smelt".into(),
                    ))),
                    name: "smelt".into(),
                    role: "producer".into(),
                    note: Some("approved".into()),
                });
                Ok(())
            }),
        )
        .preferred(),
    );
    let games = app.try_finish(|slots| contract.extend(slots)).unwrap();
    let source = Source {
        document: include_str!("../../../example/extensions/line-exchange/factory.metatorio"),
        data: Some(include_bytes!(
            "../../../example/extensions/line-exchange/dump.json"
        )),
    };
    let session = games.open("factorio", source, "{}").unwrap();
    let input =
        serde_json::json!({"resource":{"flow":DualVar::item("iron-plate".into())}}).to_string();
    let reply = session.run(Some("recommend"), None, &input).unwrap();
    assert_eq!(reply.provider.as_deref(), Some("guide"));
    assert_eq!(reply.result["scope"], 2);
    let row = &reply.result["result"]["entries"][0]["suggestion"];
    assert_eq!(row["note"], "approved");
    assert_eq!(
        row["preset"],
        serde_json::json!({"kind":"recipe","fields":[{"select":{"role":"recipe","value":{"id":"smelt","quality":"normal"}}}]})
    );
    assert!(
        session
            .run(Some("recommend"), Some("catalog"), &input)
            .is_err()
    );
    let unsupported = serde_json::json!({"resource":{"flow":DualVar::electricity()}}).to_string();
    let error = session
        .run(Some("recommend"), None, &unsupported)
        .unwrap_err();
    assert!(error.contains("no approved recipe"), "{error}");
    assert!(contract.select::<Recommendations>(Some("guide")).is_err());
}
