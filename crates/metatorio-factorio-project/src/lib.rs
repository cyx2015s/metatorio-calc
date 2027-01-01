//! Factorio's authoritative project World. Transactions, undo history,
//! file import and consistent read snapshots need no planner or live session.
//! Frozen inputs and plan proposals cross the optimization boundary as data.
pub mod beacon_strategy;
pub mod budget;
pub mod diagnostic;
pub mod document;
pub mod editor;
pub mod frame;
pub mod id;
pub mod message;
pub mod migrate;
pub mod plan;
pub mod settings;
pub mod state;
pub mod supply;
pub mod validate;

mod files;
pub use diagnostic::Diagnostic;
pub use document::{
    AppDocument, AutoBeaconPlan, BeaconLayoutStrategy, ExternalInput, FactoryDocument,
    FactorySettings, FlowTarget, InfiniteTechLevel, MechanicEntry, MechanicKind, MechanicRows,
    Milestone, PlanningPreferences, ProductionEntry, ProjectDocument, ProjectSettings,
    RecipeProductivity, TargetExpression, TargetTerm, TimeScale,
};
pub use files::{
    ProjectImport, parse_document_file, stage_document_file, strict_input, write_document_file,
};
pub use frame::{FactoryEnvironment, FactoryFrame};
pub use id::{
    ExternalInputId, FactoryId, MechanicId, ProjectId, TargetExpressionId, TargetId, TargetTermId,
};
pub use message::*;
pub use metatorio_solver::LpSolver;
pub use settings::{LocalSettings, ResolvedSettings, SettingKey, SettingValue};
pub use state::MachineIssue;
pub use state::{
    DispatchResult, DocumentSync, DocumentUpdate, HistoryActions, HistoryFocus, HistoryStatus,
    RuntimeError, RuntimeState,
};

pub fn check_solve_cancelled() -> Result<(), RuntimeError> {
    metatorio_tasks::check_cancelled().map_err(|_| RuntimeError::SolveCancelled)
}
