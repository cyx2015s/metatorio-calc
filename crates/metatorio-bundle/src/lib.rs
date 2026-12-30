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
pub use metatorio_factorio::LUA_PROCESSES;

/// Register local providers before selecting any of them. Every product
/// entry point uses the same installer, with or without a workspace.
pub fn configured_games() -> Result<Games, String> {
    let app = App::new().add(bundled_games);
    let games = metatorio_games::finish(app, Games::assemble)?;
    #[cfg(feature = "factorio")]
    let games = metatorio_factorio::with_local_providers(games)?;
    #[cfg(feature = "catalog")]
    let games = catalog::configured_readers(games)?;
    games.with_provider_env()
}

pub fn bundled_games(app: &mut App) {
    let _ = &app;
    #[cfg(feature = "factorio")]
    metatorio_factorio::install(app);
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
