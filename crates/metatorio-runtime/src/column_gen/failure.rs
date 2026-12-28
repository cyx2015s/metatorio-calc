use metatorio_production::FailureReason;
use metatorio_solver::Error;

/// A callback that failed or made an invalid proposal must never be
/// silently replaced by the budget verification fallback.
#[derive(Debug)]
pub(crate) enum Failure<I> {
    Pricing(String),
    Model {
        reason: FailureReason,
        description: String,
        no_provider: Vec<I>,
        no_consumer: Vec<I>,
    },
}

impl<I> Failure<I> {
    pub(super) fn model(reason: FailureReason, description: impl Into<String>) -> Self {
        Self::Model {
            reason,
            description: description.into(),
            no_provider: Vec::new(),
            no_consumer: Vec::new(),
        }
    }

    pub(super) fn backend(error: impl std::fmt::Display) -> Self {
        Self::model(FailureReason::Backend, error.to_string())
    }

    pub(super) fn invalid(error: impl std::fmt::Display) -> Self {
        Self::model(FailureReason::InvalidModel, error.to_string())
    }

    pub(super) fn unsupported(error: String) -> Self {
        Self::model(FailureReason::UnsupportedModel, error)
    }

    pub(super) fn master(context: &str, error: Error) -> Self {
        Self::model((&error).into(), format!("{context}: {error}"))
    }
}
