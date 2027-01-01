//! Factorio planning, analysis and game sessions over immutable project snapshots.
pub mod analysis;
mod delivery;
pub mod factorio;
pub mod solve;
pub mod suggestion;
#[cfg(test)]
#[path = "../../../tests/support/factorio.rs"]
mod test_dumps;
pub mod universe;

pub use solve::{
    CommandEffect, EditGuard, FactorySnapshot, InputVersion, MachineReview, MachineReviewSnapshot,
    ProductivityView, ProjectSnapshot, RecipeProductivityView, Runtime, ScopedSolution,
    ordered_milestones, productivity_view,
};
