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

pub fn install(app: &mut ecs_app::App) {
    #[cfg(feature = "editors")]
    {
        adopt::install(app);
        parameters::install(app);
        worksheet::install(app);
    }
    #[cfg(feature = "browser")]
    browser::install(app);
    #[cfg(feature = "network")]
    network::install(app);
    #[cfg(feature = "marginals")]
    prices::install(app);
    #[cfg(feature = "editors")]
    trade::install(app);
}
