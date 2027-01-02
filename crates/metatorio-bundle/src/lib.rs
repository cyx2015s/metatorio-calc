//! Explicit game and provider selection for product binaries. A host that
//! only needs detached documents has no workspace or Factorio dependency.
use ecs_app::App;
use metatorio_games::Games;

#[cfg(feature = "sessions")]
mod sessions;
#[cfg(feature = "sessions")]
pub use sessions::Services;

#[cfg(feature = "factorio-extensions")]
pub mod plugins;
#[cfg(feature = "factorio-extensions")]
mod workspace;
#[cfg(feature = "factorio-extensions")]
pub use workspace::{BUNDLED, app_data_dir, app_data_dir_for};
#[cfg(feature = "factorio")]
mod factorio;
#[cfg(feature = "factorio")]
pub use factorio::{LUA_PROCESSES, NATIVE, with_processes};

/// Register local providers before selecting any of them. Every product
/// entry point uses the same installer, with or without a workspace.
pub fn configured_games() -> Result<Games, String> {
    #[cfg(feature = "factorio-extensions")]
    return plugins::games(&metatorio_extensions::selection::Selection::configured()?);
    #[cfg(not(feature = "factorio-extensions"))]
    {
        let app = App::new().add(bundled_games);
        let games = metatorio_games::finish(app, Games::assemble)?;
        #[cfg(feature = "factorio")]
        let games = factorio::configured_processes(games)?;
        games.with_provider_env()
    }
}

pub fn bundled_games(app: &mut App) {
    let _ = &app;
    #[cfg(feature = "factorio")]
    factorio::install(app, |_| true);
}
