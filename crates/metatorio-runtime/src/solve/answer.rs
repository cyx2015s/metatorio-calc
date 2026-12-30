//! A live handoff and its serializable projection have different lifetimes.
//! The compact input version is kept beside the immutable point, never on
//! its (independently cloneable and pageable) diagnostics.
use super::{AutoPlanReport, InputVersion, SolveDiagnostics, SolveResult};
use crate::ProjectId;
use serde::{Deserialize, Serialize};

/// A read-only point from one calculation. Serialization and `into_result`
/// give the caller the ordinary, editable DTO, without the ability to bind it
/// to World entities. Cloning the point preserves the original calculation.
///
/// ```compile_fail,E0594
/// fn graft(mut point: metatorio_runtime::Published<metatorio_runtime::SolveResult>,
///          edited: metatorio_runtime::SolveResult) {
///     point.status = edited.status;
/// }
/// ```
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Published<T> {
    body: T,
    #[serde(skip)]
    source: Option<InputVersion>,
}

impl<T> Published<T> {
    pub(super) fn calculated(body: T, source: InputVersion) -> Self {
        Self {
            body,
            source: Some(source),
        }
    }

    /// A display-only result such as a received event or a paginated reply.
    pub fn detached(body: T) -> Self {
        Self { body, source: None }
    }

    pub fn into_result(self) -> T {
        self.body
    }

    pub(crate) fn belongs_to(&self, input: InputVersion) -> bool {
        self.source == Some(input)
    }
}

impl<T> std::ops::Deref for Published<T> {
    type Target = T;

    fn deref(&self) -> &T {
        &self.body
    }
}

#[cfg(feature = "specta")]
impl<T: specta::Type> specta::Type for Published<T> {
    fn definition(types: &mut specta::Types) -> specta::datatype::DataType {
        T::definition(types)
    }
}

/// The result carries its table kind even if both tables use the same ID.
/// Preserve each model's native flow keys and row details.
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "scope", content = "result", rename_all = "snake_case")]
pub enum ScopedSolution {
    Factory(Published<SolveResult>),
    Universe(Published<crate::UniverseSolveResult>),
}

impl ScopedSolution {
    pub fn scope_key(&self) -> (ProjectId, crate::analysis::AnalysisScope) {
        match self {
            Self::Factory(r) => (r.project, r.factory.into()),
            Self::Universe(r) => (r.project, r.universe.into()),
        }
    }

    pub fn report(&self) -> &SolveDiagnostics {
        match self {
            Self::Factory(r) => &r.report,
            Self::Universe(r) => &r.report,
        }
    }

    pub fn revision(&self) -> u64 {
        match self {
            Self::Factory(r) => r.revision,
            Self::Universe(r) => r.revision,
        }
    }

    /// Search annotations belong to the publication, separate from measured
    /// quantities. No caller can swap trades, loads or resource transfers.
    pub fn attach_plan(&mut self, report: AutoPlanReport) {
        self.report_mut().attach_plan(report);
    }

    pub fn push_notice(&mut self, notice: String) {
        self.report_mut().planning_notices.push(notice);
    }

    pub fn record_witnesses(&mut self, count: usize) {
        self.report_mut().conversion_witnesses = Some(count);
    }

    fn report_mut(&mut self) -> &mut SolveDiagnostics {
        match self {
            Self::Factory(r) => &mut r.body.report,
            Self::Universe(r) => &mut r.body.report,
        }
    }

    /// A cache hit may be validated at a more recent document revision.
    /// Never transfer the catalog or accessibility stamp to another model.
    pub fn at_revision(mut self, revision: u64) -> Self {
        if self.revision() != revision {
            match &mut self {
                Self::Factory(r) => {
                    r.source = None;
                    r.body.revision = revision;
                }
                Self::Universe(r) => {
                    r.source = None;
                    r.body.revision = revision;
                }
            }
        }
        self
    }

    pub(super) fn into_factory(self) -> SolveResult {
        let Self::Factory(result) = self else {
            unreachable!("factory scope")
        };
        result.into_result()
    }

    pub(super) fn into_universe(self) -> crate::UniverseSolveResult {
        let Self::Universe(result) = self else {
            unreachable!("universe scope")
        };
        result.into_result()
    }
}
