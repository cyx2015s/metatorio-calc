//! Factorio editor services. The containing workspace owns document
//! reservations, cancellation, exit guards and MCP transport.
pub mod app;
mod auto_plan_progress;
pub mod network_png;
pub mod solve_jobs;
#[cfg(test)]
mod universe_tests;

pub use app::FactorioEditor;

pub mod events;
