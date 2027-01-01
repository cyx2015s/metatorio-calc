//! Explicit game and provider selection for product binaries. A host that
//! only needs detached documents has no workspace or Factorio dependency.
use ecs_app::App;
use metatorio_games::Games;

#[cfg(feature = "sessions")]
mod sessions;
#[cfg(feature = "sessions")]
pub use sessions::Services;

#[cfg(feature = "factorio-extensions")]
mod workspace;
#[cfg(feature = "factorio-extensions")]
pub use workspace::{BUNDLED, app_data_dir};
#[cfg(feature = "catalog")]
mod catalog;
#[cfg(feature = "catalog")]
pub use catalog::{CATALOG, bundled_catalog};

#[cfg(feature = "factorio")]
mod factorio;
#[cfg(feature = "factorio")]
pub use factorio::{LUA_PROCESSES, with_processes};

/// Register local providers before selecting any of them. Every product
/// entry point uses the same installer, with or without a workspace.
pub fn configured_games() -> Result<Games, String> {
    #[cfg(feature = "catalog")]
    {
        CATALOG.configured_games()
    }
    #[cfg(not(feature = "catalog"))]
    {
        selected_games()
    }
}

fn selected_games() -> Result<Games, String> {
    let app = App::new().add(bundled_games);
    let games = metatorio_games::finish(app, Games::assemble)?;
    #[cfg(feature = "factorio")]
    let games = factorio::configured_processes(games)?;
    #[cfg(feature = "catalog")]
    let games = catalog::configured_readers(games)?;
    games.with_provider_env()
}

pub fn bundled_games(app: &mut App) {
    let _ = &app;
    #[cfg(feature = "factorio")]
    factorio::install(app);
    #[cfg(feature = "foundry")]
    {
        use metatorio_foundry::game;
        game::install_base(app);
        #[cfg(feature = "highs")]
        game::install_pricing(app);
        game::install_parameters(app);
        game::install_export(app);
        #[cfg(feature = "marginals")]
        game::prices::install(app);
    }
    #[cfg(feature = "foundry-layout")]
    metatorio_foundry_layout::install(app);
    #[cfg(feature = "dsp")]
    {
        metatorio_dsp::install_base(app);
        #[cfg(feature = "highs")]
        metatorio_dsp::install_pricing(app);
        #[cfg(feature = "dsp-editors")]
        metatorio_dsp::tools::install_editors(app);
        #[cfg(any(feature = "dsp-tools", feature = "browser"))]
        metatorio_dsp::tools::browser::install(app);
        #[cfg(any(feature = "dsp-tools", feature = "network"))]
        metatorio_dsp::tools::network::install(app);
        #[cfg(any(feature = "dsp-tools", feature = "marginals"))]
        metatorio_dsp::tools::prices::install(app);
    }
    #[cfg(feature = "dsp-logistics")]
    metatorio_dsp_logistics::install(app);
    #[cfg(feature = "catalog")]
    {
        use metatorio_activity_io::game;
        game::install_core(app, Some(catalog::WASHING));
        game::install_preview(app);
        game::install_parameters(app);
        #[cfg(feature = "marginals")]
        game::prices::install(app);
    }
}
