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
    assert_eq!(games.example("dsp", "{}").is_ok(), cfg!(feature = "dsp"));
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
        if matches!(game.id.as_str(), "dsp" | "factorio" | "foundry") {
            tool("pricing", cfg!(feature = "highs"));
        }
        if matches!(game.id.as_str(), "dsp" | "factorio") {
            tool("catalog", cfg!(feature = "browser") || dsp_tools);
            tool("network", cfg!(feature = "network") || dsp_tools);
        }
        match game.id.as_str() {
            "dsp" => {
                for id in ["worksheet", "adopt", "parameters", "trade"] {
                    tool(id, cfg!(feature = "dsp-editors"));
                }
            }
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

#[cfg(all(feature = "foundry", any(feature = "highs", feature = "microlp")))]
#[test]
fn foundry_pricing_is_an_explicit_product_choice_even_when_highs_is_linked() {
    let games = installation();
    let order = games.example("foundry", "{}").unwrap();
    let source = metatorio_games::Source {
        document: &order,
        data: None,
    };
    let session = games.open("foundry", source, "{}").unwrap();
    let input = r#"{"allow_approximate":true}"#;
    let full = session.run(None, None, input).unwrap();
    assert_eq!(full.result["answer"]["column_generation"], false);
    let priced = session.run(Some("pricing"), Some("scan"), input);
    if cfg!(feature = "highs") {
        let priced = priced.unwrap();
        assert_eq!(priced.result["answer"]["column_generation"], true);
        let cost =
            |reply: &metatorio_games::Reply| reply.result["answer"]["cost"].as_f64().unwrap();
        assert!((cost(&full) - cost(&priced)).abs() < 1e-5);
    } else {
        assert!(priced.is_err());
    }
}
