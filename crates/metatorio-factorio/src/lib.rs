//! Compiling an SDK feature makes the corresponding installer available.
//! Only the host selects tools and local manifests. Another consumer's
//! Cargo features cannot opt the current application into a plugin.
#[cfg(any(feature = "network", feature = "insights", feature = "recommend"))]
use ecs_app::App;

#[cfg(feature = "browser")]
pub use metatorio_factorio_browser::install as install_browser;
pub use metatorio_factorio_catalog::processes::extend as extend_processes;
#[cfg(feature = "marginals")]
pub use metatorio_factorio_insights::prices::install as install_marginals;
#[cfg(feature = "lua")]
pub use metatorio_factorio_lua::install_processes;
#[cfg(feature = "recommend")]
pub fn install_recommend(app: &mut App) {
    use metatorio_runtime::suggestion::{Recommendations, install_service};
    install_service(app);
    metatorio_factorio_recommend::install_provider::<Recommendations>(app);
}
#[cfg(not(feature = "highs"))]
pub use metatorio_runtime::factorio::install_base as install_core;
pub use metatorio_runtime::factorio::install_base;
#[cfg(feature = "highs")]
pub use metatorio_runtime::factorio::{install as install_core, install_pricing};

#[cfg(feature = "network")]
pub fn install_network(app: &mut App) {
    use metatorio_runtime::factorio::network::{Network, install_service};
    install_service(app);
    metatorio_factorio_network::install_providers::<Network>(app);
}

#[cfg(feature = "insights")]
pub fn install_insights(app: &mut App) {
    metatorio_factorio_insights::review::install(app);
    metatorio_factorio_insights::startup::install(app);
}

/// The project workspace can also request read-only point inspectors.
/// Detached documents do not start the inspection service.
#[cfg(feature = "insights")]
pub fn inspectors() -> Result<App, String> {
    Ok(App::new()
        .add(metatorio_factorio_insights::equipment)
        .add(metatorio_factorio_insights::profile_trace)
        .add(metatorio_factorio_insights::space_exploration()?))
}
