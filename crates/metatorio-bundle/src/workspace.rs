//! Optional Factorio workspace services. Detached games do not use them.
use super::bundled_games;
use ecs_app::App;
use metatorio_extensions::Distribution;

pub const BUNDLED: Distribution = Distribution {
    games: bundled_games,
    configured_games: super::configured_games,
    catalog: super::CATALOG,
    inspectors: bundled_inspectors,
};

fn bundled_inspectors() -> Result<App, String> {
    #[cfg(not(feature = "insights"))]
    return Ok(App::new());
    #[cfg(feature = "insights")]
    Ok(App::new()
        .add(metatorio_factorio_insights::equipment)
        .add(metatorio_factorio_insights::profile_trace)
        .add(metatorio_factorio_insights::space_exploration()?))
}

#[cfg(test)]
mod tests {
    use super::*;
    use metatorio_activity_io::loaders::{self, Loaders};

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
