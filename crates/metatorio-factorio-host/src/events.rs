//! Observer interfaces for the mounted editor. Borrow live results. Only IPC
//! encodes the captured workspace identity or projects the numerical point.
use crate::app::ContextList;
use metatorio_runtime::{
    Diagnostic, ProjectId, ScopedSolution,
    analysis::AnalysisScope,
    solve::{AutoPlanProgress, WorkspaceId},
};
use metatorio_workspace::Signal;
use serde::{Serialize, Serializer};

#[derive(Default)]
pub struct Events {
    pub solution: Signal<SolutionEvent>,
    pub solve_error: Signal<SolveError>,
    pub planning: Signal<AutoPlanProgressEvent>,
    pub analysis: Signal<AnalysisProgress>,
    pub contexts: Signal<ContextList>,
    pub context_error: Signal<String>,
    pub command_error: Signal<Vec<Diagnostic>>,
}

fn wire<S: Serializer>(session: &WorkspaceId, output: S) -> Result<S::Ok, S::Error> {
    output.serialize_str(&session.wire_session())
}

#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Clone, Serialize)]
pub struct SolutionEvent {
    #[serde(serialize_with = "wire")]
    #[cfg_attr(feature="specta",specta(type=String))]
    pub session: WorkspaceId,
    #[serde(flatten)]
    pub result: ScopedSolution,
}

#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Clone, Serialize)]
pub struct AutoPlanProgressEvent {
    #[serde(serialize_with = "wire")]
    #[cfg_attr(feature="specta",specta(type=String))]
    pub session: WorkspaceId,
    pub project: ProjectId,
    pub target: AnalysisScope,
    pub run_id: u64,
    pub running: bool,
    #[serde(flatten)]
    pub progress: AutoPlanProgress,
}

#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Clone, Serialize)]
pub struct SolveError {
    #[serde(serialize_with = "wire")]
    #[cfg_attr(feature="specta",specta(type=String))]
    pub session: WorkspaceId,
    pub project: ProjectId,
    pub target: AnalysisScope,
    pub revision: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub context_generation: Option<u64>,
    pub diagnostic: Diagnostic,
}

#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Clone, Serialize)]
pub struct AnalysisProgress {
    pub run_id: String,
    pub step: usize,
    pub budget: usize,
}

#[cfg(test)]
pub(crate) fn observe<T: Clone + Send + 'static>(
    source: &Signal<T>,
) -> (
    metatorio_workspace::Subscription,
    std::sync::mpsc::Receiver<T>,
) {
    let (sink, received) = std::sync::mpsc::channel();
    (
        source.listen(move |event| {
            let _ = sink.send(event.clone());
        }),
        received,
    )
}
