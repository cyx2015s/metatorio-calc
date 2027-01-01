//! Factorio planning, analysis and game sessions over immutable project snapshots.
pub mod analysis;
pub mod auto_plan;
mod boundary;
#[cfg(feature = "highs")]
pub mod column_gen;
mod delivery;
pub mod factorio;
pub mod solve;
pub mod suggestion;
#[cfg(test)]
#[path = "../../../tests/support/factorio.rs"]
mod test_dumps;
pub mod universe;

pub use solve::{
    CommandEffect, EditGuard, ExpandedVarId, FactorySnapshot, InputVersion, MachineReview,
    MachineReviewSnapshot, MechanicSolution, ProductivityView, ProjectSnapshot,
    RecipeProductivityView, ResourceBalance, Runtime, ScopedSolution, SolveResult, SolveStatus,
    ordered_milestones, productivity_view,
};
