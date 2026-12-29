//! Optional calculation and detail provider for the Factorio catalog.
//! A custom browser needs only metatorio_runtime::factorio::browse.

mod details;
mod prototype_calculation;
pub use details::{details, install};
pub use prototype_calculation::calculation_detail;
