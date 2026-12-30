//! Optional backend code can be present through a different dependency.
//! This probe is also run with SDK features forced on but no corresponding
//! tool selected in the distribution.
use ecs_app::App;
use metatorio_bundle::bundled_games;
use metatorio_games::Games;

#[test]
fn only_selected_tools_are_exposed_by_the_product() {
    let games = App::new()
        .add(bundled_games)
        .try_finish(Games::assemble)
        .unwrap();
    let descriptors = games.descriptors();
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
        let dsp_tools = game.id == "dsp" && cfg!(feature = "dsp-tools");
        tool("marginals", cfg!(feature = "marginals") || dsp_tools);
        if matches!(game.id.as_str(), "dsp" | "factorio") {
            tool("catalog", cfg!(feature = "browser") || dsp_tools);
            tool("network", cfg!(feature = "network") || dsp_tools);
        }
        match game.id.as_str() {
            "dsp" => tool("adopt", dsp_tools),
            "factorio" => {
                tool("recommend", cfg!(feature = "recommend"));
                tool("startup", cfg!(feature = "insights"));
            }
            "foundry" => tool("export", true),
            "catalog" => tool("preview", true),
            _ => {}
        }
    }
}
