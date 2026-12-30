//! The physical operating point of a Factorio factory. Consumers borrow the
//! original activities and solution, including zero-duty suppliers, without
//! opening a document, choosing an LP backend, or interpreting budget policy.
mod channel;
pub mod flow;
pub mod network;
pub use channel::{FlowChannel, Port};
mod rows;
use metatorio_core::{AIndexMap, DualVar, GameState, LocatedDualVar, LocatedMechanic};
use metatorio_data::store::PrototypeStore;
pub use rows::*;

use metatorio_core::planet::FactoryEnvironment;

/// Four distinct nonnegative magnitudes at the boundary of the *whole*
/// factory. Surplus carries no disposal contract. An open input is not a
/// purchase, even a free one. A negative order is a separate source.
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Clone, Copy, Default, PartialEq, serde::Serialize)]
pub struct BoundaryExchange {
    pub purchase: f64,
    pub disposal: f64,
    pub open_input: f64,
    pub surplus: f64,
}

#[derive(Debug, Default)]
pub struct BoundaryPort {
    /// Physical production minus consumption, including activated
    /// conversions. No physical column need exist for a trade-only port.
    pub solved: Option<f64>,
    /// Signed direct order, or one realized amount for a member of any
    /// number of target equations. Some(0) is still a constrained port.
    pub goal: Option<f64>,
    pub exchange: BoundaryExchange,
}

/// A site-specific physical movement. Heat released by cooling is an
/// additional output at the same site, with its own resource identity.
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct BalanceTransfer<K> {
    #[serde(default, skip_serializing_if = "FlowChannel::is_shared")]
    pub from_channel: FlowChannel,
    #[serde(default, skip_serializing_if = "FlowChannel::is_shared")]
    pub to_channel: FlowChannel,
    pub from: K,
    pub to: K,
    pub amount: f64,
    /// Heat goes to this precise flow. It is a co-product of the same
    /// transfer and never a second withdrawal of the hot fluid.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub heat: Option<(K, f64)>,
}

impl<K: Eq> BalanceTransfer<K> {
    /// Internal allocations leave the public quantity unchanged.
    pub fn ports(&self) -> impl Iterator<Item = (&K, f64)> {
        [(&self.from, -self.amount), (&self.to, self.amount)]
            .into_iter()
            .filter(|_| self.from != self.to)
            .chain(self.heat.iter().map(|(k, w)| (k, *w)))
    }
}

/// Whole-factory balances, before selecting sites or pairing flows.
#[derive(Debug)]
pub struct Settlement<K = DualVar> {
    ports: AIndexMap<K, BoundaryPort>,
    pub transfers: Vec<BalanceTransfer<K>>,
}

impl<K: Eq + std::hash::Hash> Settlement<K> {
    pub fn new(ports: AIndexMap<K, BoundaryPort>, transfers: Vec<BalanceTransfer<K>>) -> Self {
        Self { ports, transfers }
    }

    pub fn ports(&self) -> impl Iterator<Item = (&K, &BoundaryPort)> {
        self.ports.iter()
    }

    pub fn get(&self, flow: &K) -> Option<&BoundaryPort> {
        self.ports.get(flow)
    }

    pub fn goals(&self) -> impl Iterator<Item = (&K, f64)> {
        self.ports().filter_map(|(k, p)| Some((k, p.goal?)))
    }
}

/// One accepted production point. The game and activities belong to the
/// same immutable scope. A consumer can inspect both the realized transfers
/// and the original ports (including material returned to the same machine).
pub struct Solution<'a> {
    pub factory: FactoryId,
    pub label: &'a str,
    pub environment: &'a FactoryEnvironment,
    pub store: &'a PrototypeStore,
    pub game: GameState,
    pub activities: Vec<SolvedActivity<'a>>,
    pub enabled: std::collections::HashMap<MechanicId, &'a metatorio_core::LocalActivity>,
    pub settlement: Settlement,
}

/// Physical delivery from one universe. The location attached to a row
/// identifies its owner. Each port has its own location, including cargo
/// received from or dispatched into space.
pub struct UniverseSolution<'a> {
    pub universe: UniverseId,
    pub label: &'a str,
    pub store: &'a PrototypeStore,
    pub activities: Vec<SolvedActivity<'a, LocatedMechanic, LocatedDualVar>>,
    pub enabled: std::collections::HashMap<MechanicId, &'a LocatedMechanic>,
    pub settlement: Settlement<LocatedDualVar>,
}
