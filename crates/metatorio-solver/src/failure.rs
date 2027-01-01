use crate::Error;

/// Machine-readable status, independent of translated diagnostic text.
/// Only `Infeasible` reports a conflict in the assembled constraints.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[serde(rename_all = "kebab-case")]
pub enum FailureReason {
    #[default]
    NotRun,
    Infeasible,
    Unbounded,
    InvalidModel,
    UnsupportedModel,
    /// A bounded search exhausted its declared iteration or coverage limit.
    Incomplete,
    /// No terminal mathematical status was established. This includes
    /// cancellation, a failed numerical check or a failed result projection.
    Backend,
}

impl From<&Error> for FailureReason {
    fn from(error: &Error) -> Self {
        match error {
            Error::Infeasible => Self::Infeasible,
            Error::Unbounded => Self::Unbounded,
            Error::UnsupportedModel(_) => Self::UnsupportedModel,
            Error::IncompletePricing { .. } => Self::Incomplete,
            Error::Other(_) | Error::Str(_) => Self::Backend,
        }
    }
}

impl FailureReason {
    /// Classify a failure before the LP has been handed to any backend.
    /// Cancellation cannot establish that the input model is invalid.
    pub fn during_assembly(error: &Error) -> Self {
        match Self::from(error) {
            Self::Backend if metatorio_tasks::check_cancelled().is_ok() => Self::InvalidModel,
            reason => reason,
        }
    }
}
