//! Backends and pricing workers share the caller's cancellation scope.
//! A cancelled computation is never an infeasibility certificate.
#[cfg(any(test, feature = "highs"))]
pub(crate) use metatorio_tasks::CancellationToken;
pub(crate) use metatorio_tasks::check_cancelled;
#[cfg(feature = "highs")]
pub(crate) use metatorio_tasks::current_token;

#[cfg(feature = "highs")]
mod native;
#[cfg(feature = "highs")]
pub(crate) use native::run_highs;
