//! Explicit game and provider selection for product binaries. A host that
//! only needs detached documents has no workspace or Factorio dependency.
use ecs_app::App;
use metatorio_games::Games;

#[cfg(feature = "workspace")]
mod workspace;
#[cfg(feature = "workspace")]
pub use workspace::{BUNDLED, bundled_catalog};

/// All standalone shells use the same game installer, including preferences.
pub fn configured_games() -> Result<Games, String> {
    metatorio_games::finish(App::new().add(bundled_games), Games::assemble)?.with_provider_env()
}

pub fn bundled_games(app: &mut App) {
    let _ = &app;
    #[cfg(feature = "factorio")]
    metatorio_runtime::factorio::install(app);
    #[cfg(feature = "network")]
    metatorio_network::install(app);
    #[cfg(feature = "browser")]
    metatorio_browser::install(app);
    #[cfg(feature = "recommend")]
    metatorio_recommend::install(app);
    #[cfg(feature = "insights")]
    metatorio_insights::review::install(app);
    #[cfg(feature = "blueprint")]
    metatorio_blueprint::plugin::install(app);
    #[cfg(feature = "foundry")]
    metatorio_foundry::install(app);
    #[cfg(feature = "foundry-layout")]
    metatorio_foundry_layout::install(app);
    #[cfg(feature = "dsp")]
    metatorio_dsp::install(app);
    #[cfg(feature = "dsp-logistics")]
    metatorio_dsp_logistics::install(app);
}
