//! Optional backend code can be present through a different dependency.
//! This probe is also run with SDK features forced on but no corresponding
//! tool selected in the distribution.
use ecs_app::App;
use metatorio_bundle::bundled_games;
use metatorio_games::Games;

fn installation() -> Games {
    App::new()
        .add(bundled_games)
        .try_finish(Games::assemble)
        .unwrap()
}

#[test]
fn only_selected_tools_are_exposed_by_the_product() {
    let games = installation();
    let descriptors = games.descriptors();
    assert_eq!(descriptors.len(), usize::from(cfg!(feature = "factorio")));
    for game in &descriptors {
        let tool = |id: &str, expected: bool| {
            let exposed = game.capabilities.iter().any(|c| c.id == id);
            assert_eq!(exposed, expected, "discovery for {}/{id}", game.id);
            assert_eq!(
                games.resolve(&game.id, id, None).is_ok(),
                expected,
                "default invocation for {}/{id}",
                game.id
            );
        };
        tool("marginals", cfg!(feature = "marginals"));
        tool("pricing", cfg!(feature = "highs"));
        tool("catalog", cfg!(feature = "browser"));
        tool("network", cfg!(feature = "network"));
        tool("recommend", cfg!(feature = "recommend"));
        tool("startup", cfg!(feature = "insights"));
    }
}
