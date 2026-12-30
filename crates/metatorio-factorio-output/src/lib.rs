//! The physical operating point of a Factorio factory. Consumers borrow the
//! original activities and solution, including zero-duty suppliers, without
//! opening a document, choosing an LP backend, or interpreting budget policy.
mod rows;
use metatorio_core::{AIndexMap, DualVar, GameState, IdWithQuality, LocalActivity};
use metatorio_data::store::PrototypeStore;
pub use rows::*;
use std::collections::HashSet;

/// Physical inputs of an ordinary factory. File-only legacy preferences
/// are neither ECS environment data nor part of a numerical cache key.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct FactoryEnvironment {
    pub planet: Option<String>,
    pub surface: Option<String>,
}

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
    /// Absent only for an explicitly incomplete, status-only witness.
    pub exchange: Option<BoundaryExchange>,
}

/// Whole-factory balances, before selecting sites or pairing flows.
#[derive(Debug, Default)]
pub struct Settlement(AIndexMap<DualVar, BoundaryPort>);

impl Settlement {
    pub fn from_ports(ports: AIndexMap<DualVar, BoundaryPort>) -> Self {
        Self(ports)
    }

    pub fn ports(&self) -> impl Iterator<Item = (&DualVar, &BoundaryPort)> {
        self.0.iter()
    }

    pub fn get(&self, flow: &DualVar) -> Option<&BoundaryPort> {
        self.0.get(flow)
    }

    pub fn goals(&self) -> impl Iterator<Item = (&DualVar, f64)> {
        self.ports().filter_map(|(k, p)| Some((k, p.goal?)))
    }
}

/// Difference of continuous machine equivalents at the same recipe throughput.
/// A negative amount denotes a reduction in required machine time.
pub struct EquipmentDelta {
    pub machine: IdWithQuality,
    pub recipe: IdWithQuality,
    pub amount: f64,
}

/// A proposed installation may change machine duty and purchases without
/// changing material throughput. The producer owns the budget equations.
pub trait LoadCheck: Send + Sync {
    fn check(
        &self,
        changes: &[EquipmentDelta],
        imported: &mut dyn FnMut(&DualVar) -> Option<f64>,
    ) -> Result<(), String>;
}

/// Physical context shared by a solution's consumers. All IDs are local to
/// the factory. The enabled lookup includes idle alternatives, not just rows
/// that happen to carry a positive load at this operating point.
pub struct Factory<'a> {
    pub id: FactoryId,
    pub environment: &'a FactoryEnvironment,
    pub activities: Activities<'a>,
    pub strict_source: bool,
    pub strict_sink: bool,
    /// True if changing electrical duty requires a new balance or budget check.
    pub grid_matters: bool,
    pub targets: HashSet<&'a DualVar>,
    /// Material and price, in configured order including zero-priced offers.
    pub sources: Vec<(&'a DualVar, f64)>,
    pub loads: Box<dyn LoadCheck + 'a>,
}

/// Borrow a complete answer. Conversion edges are independent of net
/// balances, e.g. cooling through an intermediate grade with zero net flow.
pub struct Solution<'a> {
    pub label: &'a str,
    pub store: &'a PrototypeStore,
    pub game: &'a GameState,
    pub factory: Factory<'a>,
    pub balances: &'a [FlowBalance],
    pub transfers: &'a [ResourceTransfer],
    pub settlement: Settlement,
}

impl<'a> Solution<'a> {
    pub fn mechanics(&self) -> &'a [MechanicSolution] {
        self.factory.activities.mechanics()
    }

    /// Iterate in solution order. Keep any explicit zero loads in the
    /// result; consumers can skip them without losing the enabled lookup.
    pub fn activities(
        &self,
    ) -> impl ExactSizeIterator<Item = (&'a MechanicSolution, &'a LocalActivity)> + '_ {
        self.factory.activities.iter()
    }
}
