//! Optional Factorio workspace services. Detached games do not use them.
use super::bundled_games;
use ecs_app::{App, order::Node};
use metatorio_activity_io::loaders::{self, Loader, Loaders};
use metatorio_extensions::Distribution;

pub const BUNDLED: Distribution = Distribution {
    games: bundled_games,
    configured_games: super::configured_games,
    catalog: bundled_catalog,
    inspectors: bundled_inspectors,
    #[cfg(feature = "foundry")]
    startup_example: Some(metatorio_foundry::LOADER_ID),
    #[cfg(not(feature = "foundry"))]
    startup_example: None,
};

fn bundled_inspectors() -> Result<App, String> {
    #[cfg(not(feature = "insights"))]
    return Ok(App::new());
    #[cfg(feature = "insights")]
    Ok(App::new()
        .add(metatorio_insights::equipment)
        .add(metatorio_insights::profile_trace)
        .add(metatorio_insights::space_exploration()?))
}

/// Install the portable reader with Metatorio's built-in washing example.
/// An embedded host without the example can use `loaders::install` instead.
pub fn bundled_catalog(app: &mut App) {
    app.provide::<Loaders>(Node::new(
        loaders::DEFAULT_ID,
        Loader::catalog().with_example(
            "矿石洗选示例",
            include_str!("../../../example/extensions/ore-washing/washing.json"),
        ),
    ));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn single_catalog_commands_keep_the_bundled_registration() {
        let bundled = BUNDLED.install().unwrap().into_loaders();
        let one = BUNDLED.for_loader(loaders::DEFAULT_ID).unwrap();
        let descriptor =
            |ls: &Loaders| ls.descriptors().into_iter().find(|d| d.is_default).unwrap();
        assert_eq!(descriptor(&one), descriptor(&bundled));
        assert!(descriptor(&one).example.is_some());
        assert!(descriptor(&Loaders::portable()).example.is_none());
    }
}
