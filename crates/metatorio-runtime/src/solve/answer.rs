//! A live handoff and its serializable projection have different lifetimes.
//! The compact input version is kept beside the immutable point, never on
//! its (independently cloneable and pageable) diagnostics.
use super::{AutoPlanReport, InputVersion, SolveResult};
use metatorio_factorio_model::ProjectId;
use serde::{Deserialize, Serialize};

/// A read-only point from one calculation. Serialization and `into_result`
/// give the caller the ordinary, editable DTO, without the ability to bind it
/// to World entities. Cloning the point preserves the original calculation.
///
/// ```compile_fail,E0594
/// fn graft(mut point: metatorio_runtime::ScopedSolution,
///          edited: metatorio_factorio_engine::SolveResult) {
///     point.status = edited.status;
/// }
/// ```
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct ScopedSolution {
    body: SolveResult,
    #[serde(skip)]
    source: Option<InputVersion>,
}

impl ScopedSolution {
    pub(super) fn calculated(body: SolveResult, source: InputVersion) -> Self {
        Self {
            body,
            source: Some(source),
        }
    }

    /// A display-only result such as a received event or a paginated reply.
    pub fn detached(body: SolveResult) -> Self {
        Self { body, source: None }
    }

    pub fn into_result(self) -> SolveResult {
        self.body
    }

    pub(crate) fn belongs_to(&self, input: InputVersion) -> bool {
        self.source == Some(input)
    }
}

impl std::ops::Deref for ScopedSolution {
    type Target = SolveResult;

    fn deref(&self) -> &SolveResult {
        &self.body
    }
}

#[cfg(feature = "specta")]
impl specta::Type for ScopedSolution {
    fn definition(types: &mut specta::Types) -> specta::datatype::DataType {
        SolveResult::definition(types)
    }
}

impl ScopedSolution {
    pub fn scope_key(&self) -> (ProjectId, metatorio_factorio_model::FactoryId) {
        (self.project, self.scope)
    }

    /// Search annotations belong to the publication, separate from measured
    /// quantities. No caller can swap trades, loads or resource transfers.
    pub fn attach_plan(&mut self, report: AutoPlanReport) {
        self.body.report.attach_plan(report);
    }

    pub fn push_notice(&mut self, notice: String) {
        self.body.report.planning_notices.push(notice);
    }

    pub fn record_witnesses(&mut self, count: usize) {
        self.body.report.conversion_witnesses = Some(count);
    }

    /// A cache hit may be validated at a more recent document revision.
    /// Never transfer the catalog or accessibility stamp to another model.
    pub fn at_revision(mut self, revision: u64) -> Self {
        if self.revision != revision {
            self.source = None;
            self.body.revision = revision;
        }
        self
    }
}
