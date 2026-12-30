//! Optional calculation and detail provider for the Factorio catalog.
//! A custom browser needs only metatorio_runtime::factorio::browse.

pub mod catalog;
mod details;
mod prototype_calculation;
pub use details::details;

pub fn install(app: &mut ecs_app::App) {
    details::install(app);
    catalog::install(app);
}
pub use prototype_calculation::calculation_detail;
