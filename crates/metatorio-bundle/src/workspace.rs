//! Optional Factorio workspace services. Detached games do not use them.
use super::bundled_games;
use metatorio_extensions::{Distribution, WorkspaceScripts};

/// Use the same product directory as the packaged desktop. No editor
/// library depends on the user's home directory or a product identifier.
pub fn app_data_dir() -> Result<std::path::PathBuf, String> {
    // The preview builder supplies the desktop's identifier at compile time.
    // A user's environment at startup cannot redirect the workspace.
    let id = option_env!("METATORIO_PREVIEW_ID").unwrap_or("com.mirac.metatorio-app");
    dirs::data_dir()
        .map(|base| base.join(id))
        .ok_or_else(|| "无法定位应用数据目录".to_owned())
}

pub const BUNDLED: Distribution = Distribution {
    games: bundled_games,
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
        let one = BUNDLED.catalog.for_loader(loaders::DEFAULT_ID).unwrap();
        let descriptor =
            |ls: &Loaders| ls.descriptors().into_iter().find(|d| d.is_default).unwrap();
        assert_eq!(descriptor(&one), descriptor(&bundled));
        assert!(descriptor(&one).example.is_some());
        assert!(descriptor(&Loaders::portable()).example.is_none());
    }
}
