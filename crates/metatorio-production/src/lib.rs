//! Native-unit production models for games and planning tools.
//!
//! [ActivityTable] accepts explicit activity rows. [BalanceModel] adds settlement
//! policies for resource ports, targets, trades and diagnostics. Neither
//! requires a specific game's keys or interpreter.

mod program;
pub use program::*;

pub mod analysis;
mod balance;
#[cfg(feature = "highs")]
pub mod column_gen;
mod delivery;
mod ports;

pub use balance::*;
pub use delivery::{Delivery, Settlement};

/// Game-defined activity and resource identities. A table may borrow its
/// keys from the current installation. Solver matrices only receive indices.
pub trait IndexKey: std::fmt::Debug + Clone + Eq + std::hash::Hash + Send + Sync {}
impl<T> IndexKey for T where T: std::fmt::Debug + Clone + Eq + std::hash::Hash + Send + Sync {}
