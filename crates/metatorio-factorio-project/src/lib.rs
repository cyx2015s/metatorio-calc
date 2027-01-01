//! The authoritative Factorio project World. This layer resolves defaults,
//! handles edits and history, and reads and writes project files.
//! Frozen factory inputs are defined by `metatorio-factorio-model`.
pub mod document;
pub mod editor;
mod files;
pub mod message;
pub mod migrate;
pub mod settings;
pub mod state;
pub mod validate;

pub use document::{
    AppDocument, FactoryDocument, FactorySettings, InfiniteTechLevel, Milestone, ProjectDocument,
    ProjectSettings, RecipeProductivity, TimeScale,
};
pub use files::{
    ProjectImport, parse_document_file, stage_document_file, strict_input, write_document_file,
};
pub use message::*;
pub use settings::{LocalSettings, ResolvedSettings, SettingKey, SettingValue};
pub use state::{
    DispatchResult, DocumentSync, DocumentUpdate, HistoryActions, HistoryFocus, HistoryStatus,
    MachineIssue, RuntimeState,
};
