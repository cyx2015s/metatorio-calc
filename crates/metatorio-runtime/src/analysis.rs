//! Factory-scoped LP analysis. Queries own a snapshot and never change the document.
//! Only an explicitly chosen vertex becomes a set of persisted budgets.

pub mod inspection;
mod publication;
pub use publication::AnalysisRun;
mod quotes;

use crate::Runtime;
use crate::solve::FactorySnapshot;
use metatorio_factorio_engine::analysis::{
    self, AnalysisQuery, AnalysisReport, AnalysisResult, PlanInspection, PlanPoint, SupplyUsage,
    exchange,
};
use metatorio_factorio_model::budget::{Budget, Indicator};

use metatorio_factorio_model::plan::PlanUsage;
use metatorio_factorio_model::{ProjectId, RuntimeError};
pub use quotes::RecipeQuotes;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use metatorio_factorio_model::FactoryId;

#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct AnalysisRequest {
    pub project: ProjectId,
    pub scope: FactoryId,
    /// Enumerate once, with the project's planning preferences and strict supply.
    pub candidates: bool,
    pub query: AnalysisQuery,
}

impl AnalysisRequest {
    /// Decode a standalone request without silently rounding tiny nonzero
    /// bounds to zero or dropping unrecognized constraints.
    pub fn parse(json: &str) -> Result<Self, RuntimeError> {
        metatorio_factorio_project::strict_input(json)
    }
}

impl FactorySnapshot {
    /// A read-only provider sees effective values from the same frozen scope
    /// as the candidate plan, never the mutable host or the project default alone.
    pub fn inspection_settings(&self) -> &metatorio_factorio_project::LocalSettings {
        &self.inputs().0.selected.extensions
    }

    /// A report may become stale even though the numerical plan can still
    /// be committed. Check its display inputs only when reading observations.
    pub fn inspections_current(&self, runtime: &Runtime) -> bool {
        self.inspections_match(&runtime.state().read_snapshot())
    }

    pub(crate) fn inspections_match(
        &self,
        view: &metatorio_factorio_project::state::read::ReadSnapshot,
    ) -> bool {
        let (input, scope) = self.inputs();
        view.inspections_match(input.project, scope, self.inspection_settings())
    }

    pub fn analyze(
        &self,
        candidates: bool,
        query: &AnalysisQuery,
        progress: impl FnMut(usize, usize),
    ) -> Result<AnalysisReport, RuntimeError> {
        analysis::evaluate(
            &self.factory_inputs(),
            self.revision,
            candidates,
            query,
            progress,
        )
    }
    pub fn exchange(
        &self,
        program: &metatorio_production::Program<String, String>,
        ports: &[exchange::Port],
    ) -> Result<exchange::Report, RuntimeError> {
        exchange::solve(&self.factory_inputs(), self.revision, program, ports)
    }
}
