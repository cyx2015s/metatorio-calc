//! Factorio editor services. The containing workspace owns document
//! reservations, cancellation, exit guards and MCP transport.
pub use metatorio_activity_io as activities;
pub mod app;
mod auto_plan_progress;
pub use metatorio_extensions as extensions;
pub mod host;
#[cfg(feature = "mcp")]
pub mod mcp;
pub mod network_png;
pub use metatorio_extensions::profiles;
pub mod solve_jobs;
#[cfg(test)]
mod universe_tests;

pub use host::FactorioHost;

pub mod events;
