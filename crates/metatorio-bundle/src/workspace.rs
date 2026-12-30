//! Optional Factorio workspace services. Detached games do not use them.
use super::bundled_games;
use metatorio_extensions::{Distribution, WorkspaceScripts};

pub const BUNDLED: Distribution = Distribution {
    games: bundled_games,
    configured_games: super::configured_games,
    catalog: super::CATALOG,
    #[cfg(feature = "lua")]
    scripts: WorkspaceScripts::LUA,
    #[cfg(not(feature = "lua"))]
    scripts: WorkspaceScripts::DISABLED,
    #[cfg(feature = "insights")]
    inspectors: metatorio_factorio::inspectors,
    #[cfg(not(feature = "insights"))]
    inspectors: || Ok(ecs_app::App::new()),
};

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
