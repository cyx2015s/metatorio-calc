//! The Factorio application plugin. The host chooses which services and
//! providers to install alongside this game's document and manual modeling.
use ecs_app::App;
use metatorio_games::{Game, Games};

use metatorio_factorio_catalog::{ID, processes};
mod loader;
pub use loader::ProjectLoader;
pub mod browse;
pub mod labels;
pub mod network;
mod parameters;
mod plan;
pub use parameters::{Parameter, Parameters};
mod project;
pub use project::{Answer, Project, ScopeDraft, ScopePath, Selection};

pub fn install_game(app: &mut App) {
    app.provide::<Game>(Game::writable::<Project>(
        "Factorio",
        "Factorio production, research and interplanetary logistics",
    ));
}

fn base_services(app: &mut App) {
    parameters::install_service(app);
    processes::install_service(app);
    metatorio_factorio_candidates::install_services(app);
    plan::install_service(app);
}

fn base_providers(app: &mut App) {
    parameters::install_provider(app);
    processes::install_providers(app);
    metatorio_factorio_candidates::install_providers(app);
    metatorio_factorio_engine::planning::install_providers(app);
}

/// Register the typed contracts without requiring the bundled algorithms.
pub fn install_services(app: &mut App) {
    base_services(app);
    #[cfg(feature = "highs")]
    metatorio_factorio_engine::column_gen::install_pricing_service(app);
}

pub fn install_providers(app: &mut App) {
    base_providers(app);
    #[cfg(feature = "highs")]
    metatorio_factorio_engine::column_gen::install_pricing_providers(app);
}

/// The game and its planning algorithms, without column pricing.
pub fn install_base(app: &mut App) {
    install_game(app);
    base_services(app);
    base_providers(app);
}

#[cfg(feature = "highs")]
pub fn install_pricing(app: &mut App) {
    metatorio_factorio_engine::column_gen::install_pricing_service(app);
    metatorio_factorio_engine::column_gen::install_pricing_providers(app);
}

pub fn install(app: &mut App) {
    install_base(app);
    #[cfg(feature = "highs")]
    install_pricing(app);
}

pub fn bundled() -> Games {
    App::new()
        .add(install)
        .try_finish(Games::assemble)
        .expect("invalid built-in Factorio capabilities")
}
