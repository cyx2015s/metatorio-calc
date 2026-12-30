//! Explicit game and provider selection for product binaries. A host that
//! only needs detached documents has no workspace or Factorio dependency.
use ecs_app::App;
use metatorio_games::Games;

#[cfg(feature = "workspace")]
mod workspace;
#[cfg(feature = "workspace")]
pub use workspace::BUNDLED;
#[cfg(feature = "catalog")]
mod catalog;
#[cfg(feature = "catalog")]
pub use catalog::{CATALOG, bundled_catalog, configured_loaders};

/// The executable owner explicitly lists trusted manifests. Opening a file
/// never installs code, and a host without Factorio ignores Factorio settings.
#[cfg(feature = "factorio")]
pub const LUA_PROCESSES: &str = "METATORIO_LUA_PROCESSES";

/// Register local providers before selecting any of them. Every product
/// entry point uses the same installer, with or without a workspace.
pub fn configured_games() -> Result<Games, String> {
    let app = App::new().add(bundled_games);
    #[cfg(feature = "factorio")]
    let app = with_local_providers(app)?;
    let games = metatorio_games::finish(app, Games::assemble)?;
    #[cfg(feature = "catalog")]
    let games = catalog::configured_readers(games)?;
    games.with_provider_env()
}

#[cfg(feature = "factorio")]
fn with_local_providers(app: App) -> Result<App, String> {
    let Some(paths) = std::env::var_os(LUA_PROCESSES).filter(|v| !v.is_empty()) else {
        return Ok(app);
    };
    #[cfg(feature = "factorio-lua")]
    {
        let mut app = app;
        metatorio_factorio_lua::install_processes(&mut app, std::env::split_paths(&paths))?;
        Ok(app)
    }
    #[cfg(not(feature = "factorio-lua"))]
    {
        let _ = paths;
        Err(format!(
            "当前构建未启用 factorio-lua，无法加载 {LUA_PROCESSES}"
        ))
    }
}

pub fn bundled_games(app: &mut App) {
    let _ = &app;
    #[cfg(feature = "factorio")]
    metatorio_runtime::factorio::install(app);
    #[cfg(feature = "network")]
    metatorio_factorio_network::install(app);
    #[cfg(feature = "browser")]
    metatorio_factorio_browser::install(app);
    #[cfg(feature = "recommend")]
    metatorio_recommend::install(app);
    #[cfg(feature = "insights")]
    metatorio_factorio_insights::review::install(app);
    #[cfg(feature = "factorio-marginals")]
    metatorio_factorio_insights::prices::install(app);
    #[cfg(feature = "blueprint")]
    metatorio_blueprint_plugin::install(app);
    #[cfg(feature = "foundry")]
    metatorio_foundry::install(app);
    #[cfg(feature = "foundry-layout")]
    metatorio_foundry_layout::install(app);
    #[cfg(feature = "dsp")]
    metatorio_dsp::install(app);
    #[cfg(feature = "dsp-logistics")]
    metatorio_dsp_logistics::install(app);
    #[cfg(feature = "catalog")]
    metatorio_activity_io::game::install(app, Some(catalog::WASHING));
}
