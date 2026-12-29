//! Immutable, solved requirements for a Factorio installation.
//!
//! The solver's continuous activity is not necessarily a machine count.
//! Preserve the original row, gross ports and balances before a planner
//! chooses devices, shared pipes, lot sizes, or an off-site boundary.

use std::collections::{HashMap, HashSet};

use metatorio_core::{
    AIndexMap, Context, DualVar, GameState, expand::PhysicalFlows, mechanic::MechanicComponents,
};
use metatorio_data::store::PrototypeStore;
use metatorio_runtime::{
    FactoryId, MechanicId,
    boundary::{BoundaryExchange, FactoryBoundary},
    solve::{
        FactoryFrame, FlowBalance, MechanicSolution, ResourceTransfer, SolveResult, SolveSnapshot,
        SolveStatus,
    },
};
use metatorio_solver::CompensatedSum;
use serde::Serialize;

use crate::{
    ExtractError, FluidPortRegistry,
    extract::{check_profile_recipes, expanded_rows, physical_rows},
};

/// Physical fuel proposed for a receiver. A source ID names an active
/// conversion row; None means an abstract external fuel purchase for which
/// the resolver selected a real, compatible, non-spent item.
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct FuelAssignment {
    pub source: Option<MechanicId>,
    pub consumer: MechanicId,
    /// Item with quality or fluid with its exact temperature interval.
    pub fuel: DualVar,
    pub watts: f64,
    pub rate: f64,
}

/// Identifies the equipment interface before a layout is chosen. The
/// sign distinguishes an inlet from a return on either interface.
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, serde::Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum PortRole {
    #[default]
    Operation,
    Fuel,
}

/// A row of the solved document, with material fuel allocated to its consumer.
/// Access the stable identity and *unscaled* activity through `sol`.
#[derive(Debug)]
pub struct ProductionRow<'a> {
    pub sol: &'a MechanicSolution,
    /// Borrow the solved roles, including provider identity. A present
    /// `None` fuel slot still represents an automatic physical inlet.
    pub mechanic: MechanicComponents<'a>,
    pub(crate) flows: PhysicalFlows,
    pub(crate) remaining: f64,
    pub(crate) supplemental: Vec<(DualVar, f64)>,
}

impl ProductionRow<'_> {
    /// Signed rates per second, positive out. Preserve gross returns, even
    /// when an ingredient and a product have exactly the same identity.
    /// Abstract item fuel has already been matched to physical inputs.
    /// An unallocated part of a fuel source keeps its own item port.
    pub fn ports(&self) -> impl Iterator<Item = (&DualVar, f64)> {
        self.connections().map(|(_, flow, rate)| (flow, rate))
    }

    /// A single LP trade can feed multiple physical ports. Preserve the
    /// interface even for equal grades and equal signed rates.
    pub fn connections(&self) -> impl Iterator<Item = (PortRole, &DualVar, f64)> {
        self.flows
            .working
            .iter()
            .flatten()
            .filter(|(flow, rate)| !(matches!(flow, DualVar::ItemFuel { .. }) && **rate < 0.))
            .map(|(flow, rate)| (PortRole::Operation, flow, rate * self.remaining))
            .chain(
                self.flows
                    .fuel
                    .iter()
                    .map(|(flow, rate)| (PortRole::Fuel, flow, rate * self.remaining)),
            )
            .chain(
                self.supplemental
                    .iter()
                    .map(|(flow, rate)| (PortRole::Operation, flow, *rate)),
            )
            .filter(|(_, _, rate)| *rate != 0.)
    }

    /// A conversion row is still available for attribution, but its physical
    /// fuel has already been included in the consuming production rows.
    pub fn allocated(&self) -> bool {
        self.remaining == 0.
    }

    /// Original activity less any part attributed to equipment already.
    /// Only conversion rows can have a smaller remaining obligation.
    pub fn remaining(&self) -> f64 {
        self.remaining
    }

    fn finish(&mut self) -> Result<(), ExtractError> {
        // Draw corrections are totals, including a pollutant whose nominal
        // net rate vanished. Never scale the fixed electric part again.
        if let Some(draws) = &self.sol.fuel_draws {
            let mut sums = std::collections::BTreeMap::<&str, CompensatedSum>::new();
            for (name, delta) in draws.iter().flat_map(|draw| &draw.emission_delta) {
                sums.entry(name).or_default().add(*delta);
            }
            for (name, delta) in sums {
                let key = DualVar::Pollution { name: name.into() };
                let mut rate = CompensatedSum::default();
                for flow in &mut self.flows.working {
                    if let Some(nominal) = flow.shift_remove(&key) {
                        rate.add(nominal * self.sol.amount);
                    }
                }
                rate.add(delta.value());
                self.supplemental.push((key, rate.value()));
            }
        }
        if self.ports().any(|(_, rate)| !rate.is_finite()) {
            return Err(ExtractError::Mechanic(format!(
                "机制 #{} 的物理速率无效",
                self.sol.mechanic.0
            )));
        }
        Ok(())
    }
}

/// Borrow the same solve, prototypes and surface throughout planning.
/// No belt, machine rounding, storage or shared-network decisions here.
pub struct ProductionDemand<'a> {
    label: &'a str,
    pub(crate) factory: &'a FactoryFrame,
    pub(crate) status: &'a SolveStatus,
    pub(crate) store: &'a PrototypeStore,
    pub(crate) registry: &'a FluidPortRegistry,
    pub(crate) game: &'a GameState,
    pub(crate) balances: &'a [FlowBalance],
    transfers: Option<&'a [ResourceTransfer]>,
    settlement: FactoryBoundary,
    rows: Vec<ProductionRow<'a>>,
    pub(crate) inferred_fuels: Vec<(String, f64)>,
    fuel_assignments: Vec<FuelAssignment>,
    pub(crate) unplaced_heat: Option<f64>,
}

/// A cut through the solved process, before choosing any logistics. The
/// gross rates are always at the requested operating point. In particular,
/// this is neither a list of purchased goods nor the capacity of a belt.
/// Separate IDs make a hand-off auditable even for identical activities.
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ProductionBoundary {
    pub factory: FactoryId,
    pub planet: Option<String>,
    pub surface: Option<String>,
    pub onsite: Vec<MechanicId>,
    pub offsite: Vec<MechanicId>,
    /// Conversion witnesses whose physical contribution was attributed to
    /// their consumers. They must not need another machine or material port.
    pub allocated: Vec<MechanicId>,
    pub fuel_assignments: Vec<FuelAssignment>,
    /// Activated LP edges of the whole solved plant, separate from
    /// physical ports and per-machine fuel assignments. None means the
    /// caller supplied only a status, not an empty set of transfers.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub transfers: Option<Vec<ResourceTransfer>>,
    pub flows: Vec<BoundaryFlow>,
}

/// Exact grade/temperature identities. Rates are positive magnitudes for
/// in/out, signed net production for offsite, goal and solved. The last may
/// include e.g. a widening of a temperature interval that is not a pipe.
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct BoundaryFlow {
    pub flow: DualVar,
    pub input: f64,
    pub output: f64,
    pub offsite: f64,
    pub goal: Option<f64>,
    pub solved: Option<f64>,
    /// Whole-factory transactions and uncontracted input/surplus, independent
    /// of the on-site cut. None means the caller provided no trade witness.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub exchange: Option<BoundaryExchange>,
}

impl<'a> ProductionDemand<'a> {
    /// Keep installed prototypes, the immutable input frame and the game label
    /// together. The label belongs to the snapshot, outside the numeric model.
    pub fn from_snapshot(
        snapshot: &'a SolveSnapshot,
        result: &'a SolveResult,
        registry: &'a FluidPortRegistry,
        game: &'a GameState,
    ) -> Result<Self, ExtractError> {
        if result.project != snapshot.project
            || result.revision != snapshot.revision
            || result.report.context_generation != Some(snapshot.context_generation)
            || result.report.accessibility_epoch != snapshot.accessibility_epoch
        {
            return Err(ExtractError::TargetBalance(
                "求解结果与工厂快照的项目、版本或数据目录不符。".into(),
            ));
        }
        let mut demand =
            Self::from_result(snapshot.frame(), result, &snapshot.store, registry, game)?;
        demand.label = snapshot.name();
        Ok(demand)
    }

    /// For a standalone numerical frame, keep the exact transfer witness for
    /// every candidate site, including steps with zero net intermediate flow.
    pub fn from_result(
        factory: &'a FactoryFrame,
        result: &'a SolveResult,
        store: &'a PrototypeStore,
        registry: &'a FluidPortRegistry,
        game: &'a GameState,
    ) -> Result<Self, ExtractError> {
        Self::read(factory, &result.status, Some(result), store, registry, game)
    }

    /// Only for hand-written test fixtures, which lack a solve report.
    #[cfg(test)]
    pub(crate) fn extract(
        factory: &'a FactoryFrame,
        status: &'a SolveStatus,
        store: &'a PrototypeStore,
        registry: &'a FluidPortRegistry,
        game: &'a GameState,
    ) -> Result<Self, ExtractError> {
        Self::read(factory, status, None, store, registry, game)
    }

    fn read(
        factory: &'a FactoryFrame,
        status: &'a SolveStatus,
        result: Option<&'a SolveResult>,
        store: &'a PrototypeStore,
        registry: &'a FluidPortRegistry,
        game: &'a GameState,
    ) -> Result<Self, ExtractError> {
        check_profile_recipes(factory, store, registry)?;
        let SolveStatus::Solved {
            mechanics, flows, ..
        } = status
        else {
            return Err(ExtractError::NotSolved(format!("{status:?}")));
        };
        let settlement = result
            .map(|solved| FactoryBoundary::from_result(factory, solved, store))
            .transpose()
            .map_err(ExtractError::TargetBalance)?;
        let transfers = result.map(|r| r.report.transfers.as_slice());
        let ctx = Context::new(store, game);
        let rows = expanded_rows(factory, mechanics, &ctx)?;
        let unplaced_heat = Self::cooling_watts(&rows, flows, transfers)?;
        let mut active = physical_rows(
            rows,
            factory,
            flows,
            settlement.as_ref().zip(transfers),
            &ctx,
        )?;
        for row in &mut active.rows {
            row.finish()?;
        }
        let settlement = if let Some(complete) = settlement {
            complete
        } else {
            // A hand-written witness may omit the physical balance of an
            // expression member. Never substitute a port for a missing trade.
            let mut net = HashMap::<&DualVar, CompensatedSum>::new();
            if !factory.target_expressions.is_empty() {
                for row in active.rows.iter().filter(|row| !row.allocated()) {
                    for (flow, rate) in row.ports() {
                        net.entry(flow).or_default().add(rate);
                    }
                }
            }
            FactoryBoundary::from_status(factory, flows, |flow| net.get(flow).map(|s| s.value()))
                .map_err(ExtractError::TargetBalance)?
        };
        let demand = Self {
            label: "Unnamed factory",
            factory,
            status,
            store,
            registry,
            game,
            balances: flows,
            transfers,
            settlement,
            rows: active.rows,
            inferred_fuels: active.inferred_fuels,
            fuel_assignments: active.fuel_assignments,
            unplaced_heat,
        };
        demand.reconcile()?;
        Ok(demand)
    }

    /// Include allocated conversion witnesses for provenance.
    pub fn rows(&self) -> &[ProductionRow<'a>] {
        &self.rows
    }

    /// Iterate once per installation obligation without charging twice for fuel.
    pub fn activities(&self) -> impl Iterator<Item = &ProductionRow<'a>> {
        self.rows.iter().filter(|row| !row.allocated())
    }

    /// Signed physical rates, including non-material targets and the net
    /// values selected for expression terms, in document order.
    pub fn goals(&self) -> impl Iterator<Item = (&DualVar, f64)> {
        self.settlement.goals()
    }

    pub fn settlement(&self) -> &FactoryBoundary {
        &self.settlement
    }

    pub fn fuel_assignments(&self) -> &[FuelAssignment] {
        &self.fuel_assignments
    }

    pub fn transfers(&self) -> Option<&[ResourceTransfer]> {
        self.transfers
    }

    pub fn balances(&self) -> &[FlowBalance] {
        self.balances
    }

    pub fn label(&self) -> &str {
        self.label
    }

    pub fn factory(&self) -> &FactoryFrame {
        self.factory
    }

    pub fn context(&self) -> Context<'a> {
        Context::new(self.store, self.game)
    }

    pub fn prototypes(&self) -> &FluidPortRegistry {
        self.registry
    }

    /// Partition by stable source ID, not by name, machine or recipe.
    /// A planner can try several cuts without expanding the factory again.
    pub fn boundary(
        &self,
        onsite: impl IntoIterator<Item = MechanicId>,
    ) -> Result<ProductionBoundary, ExtractError> {
        let mut selected = HashSet::new();
        for id in onsite {
            if !selected.insert(id) {
                return Err(ExtractError::Mechanic(format!("重复布置机制 #{}", id.0)));
            }
        }
        let mut cut = ProductionBoundary {
            factory: self.factory.id,
            planet: self.factory.environment.planet.clone(),
            surface: self.factory.environment.surface.clone(),
            onsite: Vec::new(),
            offsite: Vec::new(),
            allocated: Vec::new(),
            fuel_assignments: self.fuel_assignments.clone(),
            transfers: self.transfers.map(<[_]>::to_vec),
            flows: Vec::new(),
        };
        #[derive(Default)]
        struct Totals {
            input: CompensatedSum,
            output: CompensatedSum,
            offsite: CompensatedSum,
        }
        let mut rates = AIndexMap::<&DualVar, Totals>::default();
        for row in &self.rows {
            let id = row.sol.mechanic;
            if row.allocated() {
                cut.allocated.push(id);
                continue;
            }
            let local = selected.remove(&id);
            if local {
                cut.onsite.push(id);
            } else {
                cut.offsite.push(id);
            }
            for (flow, rate) in row.ports() {
                let total = rates.entry(flow).or_default();
                if !local {
                    total.offsite.add(rate);
                } else if rate < 0. {
                    total.input.add(-rate);
                } else {
                    total.output.add(rate);
                }
            }
        }
        if let Some(id) = selected.iter().min() {
            return Err(ExtractError::Mechanic(format!(
                "机制 #{} 不属于可布置的有效负载",
                id.0
            )));
        }
        for (flow, port) in self.settlement.ports() {
            // Include pure purchases, disposals and conversion-only ports
            // even when there is no corresponding physical machine.
            if port.goal.is_some()
                || port.solved.unwrap_or_default() != 0.
                || port
                    .exchange
                    .is_some_and(|e| e != BoundaryExchange::default())
            {
                rates.entry(flow).or_default();
            }
        }
        for (flow, t) in rates {
            let (input, output, offsite) = (t.input.value(), t.output.value(), t.offsite.value());
            if !input.is_finite() || !output.is_finite() || !offsite.is_finite() {
                return Err(ExtractError::TargetBalance(format!(
                    "物理边界速率溢出 {flow:?}"
                )));
            }
            let port = self.settlement.get(flow);
            cut.flows.push(BoundaryFlow {
                flow: flow.clone(),
                input,
                output,
                offsite,
                goal: port.and_then(|p| p.goal),
                solved: port.and_then(|p| p.solved),
                exchange: self
                    .transfers
                    .map(|_| port.and_then(|p| p.exchange).unwrap_or_default()),
            });
        }
        Ok(cut)
    }
}

#[derive(Default)]
struct PortBalance {
    net: CompensatedSum,
    gross: f64,
    solved: Option<f64>,
}

impl PortBalance {
    fn add(&mut self, rate: f64) {
        self.net.add(rate);
        self.gross += rate.abs();
    }

    // Scale roundoff by actual throughput. A floor in absolute units
    // would silently discard small but completely missing shipments.
    fn agrees(&self, actual: f64, expected: f64) -> bool {
        (actual - expected).abs() <= 1e-8 * self.gross.max(expected.abs())
    }
}

impl ProductionDemand<'_> {
    // Rebinding a wildcard energy inlet to a named fluid removes *both*
    // energy ports. Check them before that substitution, while each signed
    // machine contribution and each named-to-wildcard edge is observable.
    fn cooling_watts(
        rows: &[ProductionRow<'_>],
        balances: &[FlowBalance],
        transfers: Option<&[ResourceTransfer]>,
    ) -> Result<Option<f64>, ExtractError> {
        use ExtractError::TargetBalance as invalid;
        let mut energy = AIndexMap::<DualVar, PortBalance>::default();
        // Status-only geometry fixtures lack transfer receipts. Only the
        // heat residual is used there, as an estimate of unplaced cooling.
        let tracked = |key: &DualVar| {
            matches!(key, DualVar::FluidHeat { .. })
                || transfers.is_some() && matches!(key, DualVar::FluidFuel { .. })
        };
        for balance in balances {
            if tracked(&balance.flow) {
                energy.entry(balance.flow.clone()).or_default().solved = Some(balance.amount);
            }
        }
        for (flow, rate) in rows.iter().flat_map(ProductionRow::ports) {
            if tracked(flow) {
                energy.entry(flow.clone()).or_default().add(rate);
            }
        }
        let mut cooling = CompensatedSum::default();
        for edge in transfers.unwrap_or_default() {
            // FactoryBoundary has verified direction and the native yield
            // of each column. Never coalesce two endpoint columns first.
            match (&edge.from, &edge.to) {
                (DualVar::Fluid { name, .. }, _) if edge.released_heat_watts > 0. => {
                    energy
                        .entry(DualVar::FluidHeat {
                            filter: name.clone(),
                        })
                        .or_default()
                        .add(edge.released_heat_watts);
                    cooling.add(edge.released_heat_watts);
                }
                (a, b) if tracked(a) && tracked(b) => {
                    energy.entry(a.clone()).or_default().add(-edge.amount);
                    energy.entry(b.clone()).or_default().add(edge.amount);
                }
                _ => {}
            }
        }
        #[cfg(test)]
        let mut scale = 0.;
        for (key, port) in energy {
            let q = port.net.value();
            if !q.is_finite() || !port.gross.is_finite() {
                return Err(invalid(format!("流体供能 {key:?} 的功率汇总溢出")));
            }
            #[cfg(test)]
            if transfers.is_none() {
                // Hand-written geometry fixtures have no transfer ledger.
                if let Some(solved) = port.solved {
                    cooling.add(solved);
                    cooling.add(-q);
                    scale += port.gross + solved.abs();
                }
                continue;
            }
            let solved = port.solved.unwrap_or_default();
            if !port.agrees(q, solved) {
                let origin = if matches!(key, DualVar::FluidHeat { .. }) {
                    "换热与降温"
                } else {
                    "燃烧与燃料转换"
                };
                return Err(invalid(format!(
                    "流体供能 {key:?} 的{origin}合计 {q} W，与求解记录 {solved} W 不符。"
                )));
            }
        }
        let watts = cooling.value();
        if !watts.is_finite() {
            return Err(invalid("流体降温热量汇总溢出".into()));
        }
        #[cfg(test)]
        if transfers.is_none() {
            return Ok((watts.abs() > 1e-10 * scale.max(1.)).then_some(watts));
        }
        Ok((watts > 0.).then_some(watts))
    }

    /// A stale solve must not invent a missing purchase or cover changed equipment.
    /// Compare temperature and heat grades individually only when the
    /// exact transfers are known. Never count them as machine ports.
    fn reconcile(&self) -> Result<(), ExtractError> {
        use ExtractError::TargetBalance as invalid;
        let mut rates = AIndexMap::<&DualVar, PortBalance>::default();
        for (flow, port) in self.settlement.ports() {
            rates.entry(flow).or_default().solved = port.solved;
        }
        for (flow, rate) in self.activities().flat_map(ProductionRow::ports) {
            rates.entry(flow).or_default().add(rate);
        }
        // A separately purchased abstract watt has no LP item column.
        // Undo exactly that physical substitution for this comparison.
        for a in self.fuel_assignments.iter().filter(|a| a.source.is_none()) {
            rates.entry(&a.fuel).or_default().net.add(a.rate);
        }

        // Reconstruct the LP side of thermal transfers. Not every transfer
        // describes a temperature drop: a narrow range can simply discharge
        // to a broad inlet. Burner classes are handled by the separate
        // allocation witness; matching fuel units to machines is not unique.
        let thermal = |f: &DualVar| {
            matches!(
                f,
                DualVar::Fluid { .. }
                    | DualVar::HeatSupply
                    | DualVar::HeatAt { .. }
                    | DualVar::Heat
            )
        };
        for edge in self.transfers.unwrap_or_default() {
            if thermal(&edge.from) || thermal(&edge.to) {
                for (flow, value) in [(&edge.from, -edge.amount), (&edge.to, edge.amount)] {
                    rates.entry(flow).or_default().add(value);
                }
            }
        }

        #[cfg(test)]
        let mut sources = None;
        for (flow, b) in rates {
            let physical = b.net.value();
            if !physical.is_finite() || !b.gross.is_finite() {
                return Err(invalid(format!("物理总流量溢出 {flow:?}")));
            }
            match flow {
                DualVar::Item(_) | DualVar::Electricity => {}
                _ if self.transfers.is_some() && thermal(flow) => {}
                _ => continue,
            }
            // Full results already settled the signed order against the
            // actual purchases and disposals. Here only verify that the
            // proposed physical ports reproduce the solver's machine net.
            if let Some(solved) = b.solved.or(self.transfers.map(|_| 0.))
                && !b.agrees(physical, solved)
            {
                return Err(invalid(format!(
                    "物理展开与资源转换合计 {flow:?} 的净流量 {physical} 与求解记录 {solved} 不符，请重新求解。"
                )));
            }
            #[cfg(test)]
            if self.transfers.is_none() {
                // Geometry-only fixtures can state a purchase price but
                // lack a receipt. Never use this inference in production.
                let f = self.factory;
                let goal = self.settlement.get(flow).and_then(|p| p.goal);
                let direct = goal.is_some() && f.targets.iter().any(|t| &t.flow == flow);
                if b.solved.is_none() && !direct {
                    continue;
                }
                let target = goal.unwrap_or_default();
                let shortfall = target - physical;
                let eps = 1e-8 * target.abs().max(physical.abs()).max(1.);
                if direct && shortfall < -eps {
                    return Err(invalid(format!(
                        "直接目标 {flow:?} 要求 {target}，物理净产出 {physical} 已超出，无法仅靠外供配平。"
                    )));
                }
                if shortfall > eps && (direct || f.strict_source && goal.is_none()) {
                    let prices = sources
                        .get_or_insert_with(|| {
                            metatorio_runtime::solve::factory_source_prices(self.store, f)
                        })
                        .as_ref()
                        .map_err(|e| invalid(e.to_string()))?;
                    if !prices.contains_key(flow) {
                        return Err(invalid(format!(
                            "流量 {flow:?} 仍缺少 {shortfall}，没有对应的外供来源。请重新求解。"
                        )));
                    }
                }
            }
        }
        Ok(())
    }
}
