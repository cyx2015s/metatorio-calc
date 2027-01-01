//! Frozen Factorio factory inputs, physical choices and their consistency rules.
//! A candidate provider can price an independently constructed factory without a
//! document, edit history, persistence codec or LP backend.
#![forbid(unsafe_code)]

mod balance;
pub mod beacon_strategy;
pub mod budget;
mod diagnostic;
mod error;
pub mod frame;
pub mod id;
pub mod plan;
pub mod process_filters;
mod rows;
mod settings;
pub mod supply;
pub mod validate;

pub use balance::{ExternalInput, FlowTarget, TargetExpression, TargetTerm};
pub use diagnostic::Diagnostic;
pub use error::RuntimeError;
pub use frame::{FactoryEnvironment, FactoryFrame};
pub use id::{
    ExternalInputId, FactoryId, MechanicId, ProjectId, TargetExpressionId, TargetId, TargetTermId,
};
pub use rows::{FrozenRows, MechanicRows, ProductionEntry};
pub use settings::{AutoBeaconPlan, FactoryRules, OrbitalTransportCosts, PlanningPreferences};
pub use supply::ExternalPrice;

pub fn check_solve_cancelled() -> Result<(), RuntimeError> {
    metatorio_tasks::check_cancelled().map_err(|_| RuntimeError::SolveCancelled)
}
