//! Backends and pricing workers share the caller's cancellation scope.
//! A cancelled computation is never an infeasibility certificate.
pub use metatorio_tasks::{CancellationToken, check_cancelled, current_token};

#[cfg(feature = "highs")]
mod native;
#[cfg(feature = "highs")]
pub(crate) use native::run_highs;
