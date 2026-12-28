//! Sparse continuous optimization. Coordinates are local to one model.
//!
//! - [matrix] accepts explicit signed costs, offsets and row/column intervals.
//! - [study] evaluates metrics, prices, disjunctions and objective frontiers.
//! - `master` supports incremental restricted optimization and pricing (HiGHS).
//! - [activities] specializes to finite catalogues of nonnegative columns.
//!
//! No resource balance, missing import, preferred machine or application
//! diagnostic is inferred by the mathematical kernel.

pub mod activities;
mod concept;
pub mod control;
pub mod lp;
pub mod lp_model;
mod lp_solver;
#[cfg(feature = "highs")]
pub mod master;
pub mod matrix;
mod numerics;
#[cfg(feature = "soplex")]
mod soplex_backend;
pub mod study;

pub use concept::*;
pub use lp::*;
pub use lp_model::ResolutionError as Error;
pub use lp_solver::LpSolver;
pub use numerics::Sum as CompensatedSum;
