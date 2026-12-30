//! Optional Factorio frontier inspectors and review editor.
//! Hosts can install individual plugins against the runtime's
//! [inspection contracts](metatorio_runtime::analysis::inspection).

mod equipment;
#[cfg(feature = "marginals")]
pub mod prices;
mod profile;
pub mod review;
mod supply;
#[cfg(test)]
mod tests;

pub use equipment::equipment;
pub use profile::profile_trace;
pub use supply::{SupplyBreakdown, space_exploration};
