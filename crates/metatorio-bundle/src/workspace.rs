//! Optional Factorio workspace services. Detached games do not use them.
use super::bundled_games;
use metatorio_extensions::{Distribution, WorkspaceScripts};

/// Use the same product directory as the packaged desktop. No editor
/// library depends on the user's home directory or a product identifier.
pub fn app_data_dir() -> Result<std::path::PathBuf, String> {
    // The preview builder supplies the desktop's identifier at compile time.
    // A user's environment at startup cannot redirect the workspace.
    let id = option_env!("METATORIO_PREVIEW_ID").unwrap_or("com.mirac.metatorio-app");
    app_data_dir_for(id)
}

pub fn app_data_dir_for(id: &str) -> Result<std::path::PathBuf, String> {
    dirs::data_dir()
        .map(|base| base.join(id))
        .ok_or_else(|| "无法定位应用数据目录".to_owned())
}

pub const BUNDLED: Distribution = Distribution {
    games: bundled_games,
    configured_games: super::configured_games,
    #[cfg(feature = "lua")]
    scripts: WorkspaceScripts::LUA,
    #[cfg(not(feature = "lua"))]
    scripts: WorkspaceScripts::DISABLED,
    #[cfg(feature = "insights")]
    inspectors: metatorio_factorio::inspectors,
    #[cfg(not(feature = "insights"))]
    inspectors: || Ok(ecs_app::App::new()),
};
