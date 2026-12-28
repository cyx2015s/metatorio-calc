//! The Factorio application plugin. The host chooses which services and
//! providers to install alongside this game's document and manual modeling.
use ecs_app::App;
use metatorio_games::{Game, Games};

mod catalog;
pub use catalog::{CatalogPass, CatalogPasses};
mod loader;
pub use loader::ProjectLoader;
mod parameters;
pub use parameters::{Parameter, Parameters};
mod project;
pub use project::{Answer, Project, ScopeDraft, Selection};

pub const ID: &str = "factorio";

pub fn install_game(app: &mut App) {
    app.provide::<Game>(Game::writable::<Project>(
        "Factorio",
        "Factorio production, research and interplanetary logistics",
    ));
}

/// Register the typed contracts without requiring the bundled algorithms.
pub fn install_services(app: &mut App) {
    parameters::install_service(app);
    crate::auto_plan::install_services(app);
    crate::suggestion::install_services(app);
    crate::solve::planning::install_service(app);
    crate::cluster::install_services(app);
}

pub fn install_providers(app: &mut App) {
    parameters::install_provider(app);
    crate::auto_plan::install_providers(app);
    crate::suggestion::install_providers(app);
    crate::solve::planning::install_providers(app);
    crate::cluster::install_providers(app);
}

pub fn install(app: &mut App) {
    install_game(app);
    install_services(app);
    install_providers(app);
}

pub fn bundled() -> Games {
    App::new()
        .add(install)
        .try_finish(Games::assemble)
        .expect("invalid built-in Factorio capabilities")
}
