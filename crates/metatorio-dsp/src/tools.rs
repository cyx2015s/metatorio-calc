//! Optional stock services. A host can install a subset or combine any
//! service contract with its own providers instead of these defaults.
#[cfg(feature = "editors")]
pub mod adopt;
#[cfg(feature = "browser")]
pub mod browser;
#[cfg(feature = "network")]
pub mod network;
#[cfg(feature = "editors")]
pub mod parameters;
#[cfg(feature = "marginals")]
pub mod prices;
#[cfg(feature = "editors")]
pub mod trade;
#[cfg(feature = "editors")]
pub mod worksheet;

/// The editing workflow needs no catalog browser, graph or marginal analysis.
#[cfg(feature = "editors")]
pub fn install_editors(app: &mut ecs_app::App) {
    adopt::install(app);
    parameters::install(app);
    worksheet::install(app);
    trade::install(app);
}

pub fn install(app: &mut ecs_app::App) {
    #[cfg(feature = "editors")]
    install_editors(app);
    #[cfg(feature = "browser")]
    browser::install(app);
    #[cfg(feature = "network")]
    network::install(app);
    #[cfg(feature = "marginals")]
    prices::install(app);
}
