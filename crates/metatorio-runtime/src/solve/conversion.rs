//! A site's conversion graph depends on distinct ports and on the
//! existence of a heat producer. It does not depend on the number of
//! columns mentioning a port. Compute the same closure for both scopes.
use super::{
    ExpandedVarId, MechanicId, MechanicSolution, ResourceBalance, RuntimeError, SolveDiagnostics,
    SolveResult, SolveStatus, stocks::StockBook,
};
use crate::flow::{FlowKey as Key, FlowView};
use metatorio_core::dual_var::role as port;
use metatorio_core::{DualVar, Flow, FlowId, Location, Temperature};
use metatorio_data::{
    FluidComponent,
    store::{PrototypeGroup, PrototypeId, PrototypeStore},
};
use metatorio_production::{BalanceModel, FlowSpec, ProductionSolution};
use metatorio_solver::{AIndexMap, Sparse};
use std::collections::{BTreeMap, HashMap};

pub use metatorio_factorio_output::ResourceTransfer;
use metatorio_factorio_output::{BalanceTransfer, FlowChannel};

/// A real transfer always has a column at both ends, even when the
/// intermediate grade nets to zero. Use those observed grades to check
/// adjacency without enumerating the quadratic graph of interval pairs.
pub(crate) fn bind_transfers<K: Key>(
    prototype: &PrototypeStore,
    flows: &[ResourceBalance],
    transfers: &[ResourceTransfer],
    observed: impl Fn(&K) -> bool,
) -> Result<Vec<BalanceTransfer<K>>, String> {
    let mut grades = SiteGrades::new();
    for edge in transfers {
        if let Some(port::Fluid { name, .. }) = edge.from.flow.get() {
            grades.entry((edge.from.domain(), name)).or_default();
        }
    }
    if !grades.is_empty() {
        for row in flows {
            if let Some(port::Fluid {
                name,
                temperature: [a, b],
            }) = row.resource.flow.get()
                && a == b
                && let Some(points) = grades.get_mut(&(row.resource.domain(), name.as_str()))
            {
                points.push(*a);
            }
        }
        for points in grades.values_mut() {
            points.sort_unstable();
        }
    }
    transfers
        .iter()
        .map(|edge| {
            let invalid = || format!("工厂的资源转换无效 {edge:?}");
            let from = K::from_port(&edge.from).ok_or_else(invalid)?;
            let to = K::from_port(&edge.to).ok_or_else(invalid)?;
            if !observed(&from) || !observed(&to) || !valid_at_site(edge, prototype, &grades) {
                return Err(invalid());
            }
            let heat = edge
                .heat
                .as_ref()
                .map(|(flow, watts)| K::from_port(flow).map(|k| (k, *watts)).ok_or_else(invalid))
                .transpose()?;
            if heat.as_ref().is_some_and(|(port, _)| !observed(port)) {
                return Err(invalid());
            }
            Ok(BalanceTransfer {
                from_channel: edge.from_channel,
                to_channel: edge.to_channel,
                from,
                to,
                amount: edge.amount,
                heat,
            })
        })
        .collect()
}

type Domain<'a> = (
    Option<&'a Location>,
    &'a metatorio_core::dimensions::Dimensions,
);
type SiteGrades<'a> = HashMap<(Domain<'a>, &'a str), Vec<Temperature>>;

/// Check one activated column without rebuilding the site's entire
/// graph. A mixture of endpoints must carry two independent receipts.
fn valid_at_site(
    edge: &ResourceTransfer,
    prototype: &PrototypeStore,
    grades: &SiteGrades<'_>,
) -> bool {
    // Only a physical activity may move a balance across domains. The
    // inferred conversions conserve *all* independent coordinates.
    if edge.from.domain() != edge.to.domain()
        || edge
            .heat
            .as_ref()
            .is_some_and(|(key, _)| key.domain() != edge.from.domain())
    {
        return false;
    }
    if !edge.amount.is_finite() || edge.amount <= 0. {
        return false;
    }
    if edge.from_channel != FlowChannel::Shared || edge.to_channel != FlowChannel::Shared {
        // An allocation is not a new resource conversion. Only metered
        // supply can simultaneously cross a compatibility bridge.
        return edge.heat.is_none()
            && edge.from_channel != edge.to_channel
            && (edge.from == edge.to || edge.from.flow.supplies_burner(&edge.to.flow));
    }
    if edge.from == edge.to {
        return false;
    }
    if let Some(port::Fluid {
        name,
        temperature: a,
    }) = edge.from.flow.get()
    {
        let Some(port::Fluid {
            name: other,
            temperature: b,
        }) = edge.to.flow.get()
        else {
            return false;
        };
        let watts = match &edge.heat {
            None => 0.,
            Some((heat, watts))
                if watts.is_finite()
                    && *watts > 0.
                    && heat
                        .flow
                        .get::<port::FluidHeat>()
                        .is_some_and(|h| h.filter == *name) =>
            {
                *watts
            }
            _ => return false,
        };
        if name != other || a[0] > a[1] || b[0] > b[1] {
            return false;
        }
        if watts == 0. && b[0] <= a[0] && a[1] <= b[1] {
            return true;
        }
        if a[0] != a[1] {
            return false;
        }
        let Some(fluid) = prototype
            .get(PrototypeGroup::Fluid, name)
            .and_then(|r| r.component::<FluidComponent>())
        else {
            return false;
        };
        let capacity = fluid.heat_capacity().amount;
        let fixed = &grades[&(edge.from.domain(), name.as_str())];
        // Origins::diagnostics multiplies this same native yield by
        // the same unscaled activity. No feasibility tolerance or
        // division by a tiny rate belongs in this identity.
        let matches = |delta: f64| capacity * delta * edge.amount == watts;
        return if b[0] == b[1] {
            let index = fixed.partition_point(|&t| t <= b[0]);
            fixed.get(index) == Some(&a[0]) && matches(a[0].degrees() - b[0].degrees())
        } else {
            cooling_steps(fixed, |t| t, *b, Some(fluid), capacity)
                .into_iter()
                .flatten()
                .any(|(point, delta)| point == a[0] && matches(delta))
        };
    }
    if edge.heat.is_some() {
        return false;
    }
    if edge.from.flow.is::<port::HeatSupply>() {
        return edge.to.flow.is_heat();
    }
    if let Some(from) = edge.from.flow.get::<port::HeatAt>() {
        return edge.to.flow.is::<port::Heat>()
            || edge
                .to
                .flow
                .get::<port::HeatAt>()
                .is_some_and(|to| from.temperature.0 > to.temperature.0);
    }
    edge.from.flow.supplies_burner(&edge.to.flow)
        || unfiltered(&edge.from.flow) == Some(&edge.to.flow)
}

/// A named fuel or heat stream may discharge into its own wildcard only.
fn unfiltered(key: &DualVar) -> Option<&'static DualVar> {
    use std::sync::LazyLock;
    static HEAT: LazyLock<DualVar> = LazyLock::new(|| DualVar::fluid_heat(String::new()));
    static FUEL: LazyLock<DualVar> = LazyLock::new(|| DualVar::fluid_fuel(String::new()));
    key.fluid_filter()?;
    Some(if key.is::<port::FluidHeat>() {
        &HEAT
    } else {
        &FUEL
    })
}

/// Sparse physical qualifications recorded only when publishing a fixed
/// solve. A quote or pricing iteration needs the equations alone.
#[derive(Debug, Default)]
pub(crate) struct Connections {
    pub(super) transfers: Vec<(ExpandedVarId, ResourceTransfer)>,
    pub(super) channels: HashMap<MechanicId, Vec<(DualVar, FlowChannel)>>,
}

/// Metadata for decoding a fixed solve or a later change of target amounts.
/// Analysis, quoting and delayed pricing build no such display tables.
#[derive(Debug)]
pub(crate) struct Origins<Site> {
    pub machines: HashMap<MechanicId, (Site, f64)>,
    pub connections: Connections,
}

impl<Site> Default for Origins<Site> {
    fn default() -> Self {
        Self {
            machines: HashMap::new(),
            connections: Connections::default(),
        }
    }
}

impl<Site> Origins<Site> {
    /// Publish the signed physical solution once. Keep compact native keys
    /// through optimisation, consuming them here without cloning the catalog.
    pub fn result<K: Key>(
        &self,
        solution: ProductionSolution<K, ExpandedVarId>,
        boundary: crate::boundary::Boundary<'_, K>,
        address: (crate::ProjectId, crate::analysis::AnalysisScope),
        solver: metatorio_solver::LpSolver,
        mut receipts: super::combustion::Receipts,
        location: impl Fn(&Site) -> Option<Location>,
    ) -> SolveResult {
        let (status, report) = match solution {
            ProductionSolution::Solved {
                prim,
                sum,
                cost,
                report,
                purchases,
                disposals,
                open_inputs,
            } => {
                let boundary = boundary.read(&sum, &purchases, &disposals, &open_inputs);
                let report = self.diagnostics(report, &prim, purchases, disposals, boundary);
                let mechanics = prim
                    .into_iter()
                    .filter_map(|(id, amount)| {
                        let mechanic = id.mechanic()?;
                        let (site, cost) = &self.machines[&mechanic];
                        Some(MechanicSolution {
                            location: location(site),
                            mechanic,
                            amount,
                            cost: *cost,
                            channels: self
                                .connections
                                .channels
                                .get(&mechanic)
                                .cloned()
                                .unwrap_or_default(),
                            fuel_draws: receipts.remove(&mechanic),
                        })
                    })
                    .collect();
                let flows = sum
                    .into_iter()
                    .map(|(flow, amount)| ResourceBalance {
                        resource: flow.into(),
                        amount,
                    })
                    .collect();
                (
                    SolveStatus::Solved {
                        cost,
                        mechanics,
                        flows,
                    },
                    report,
                )
            }
            ProductionSolution::NotSolved {
                reason,
                description,
                no_provider,
                no_consumer,
            } => (
                SolveStatus::NotSolved {
                    reason,
                    description,
                    no_provider: no_provider.into_iter().map(Into::into).collect(),
                    no_consumer: no_consumer.into_iter().map(Into::into).collect(),
                },
                SolveDiagnostics {
                    solver,
                    ..Default::default()
                },
            ),
        };
        SolveResult {
            revision: 0,
            project: address.0,
            scope: address.1,
            status,
            report,
        }
    }

    fn diagnostics<K: Key>(
        &self,
        report: metatorio_solver::SolveReport,
        point: &Sparse<ExpandedVarId>,
        purchases: Vec<metatorio_production::Trade<K>>,
        disposals: Vec<metatorio_production::Trade<K>>,
        boundary: Vec<crate::boundary::BoundaryFlow>,
    ) -> SolveDiagnostics {
        let mut diagnostics = SolveDiagnostics::from_solver(report);
        let trades = |rows: Vec<metatorio_production::Trade<K>>,
                      resource: fn(&K) -> crate::analysis::Resource| {
            rows.into_iter()
                .map(|trade| crate::analysis::SupplyUsage {
                    resource: resource(&trade.resource),
                    amount: trade.amount,
                    cost: trade.cost,
                })
                .collect()
        };
        diagnostics.supplies = trades(purchases, K::supply_resource);
        diagnostics.disposals = trades(disposals, K::resource);
        diagnostics.boundary = boundary;
        diagnostics.transfers = self
            .connections
            .transfers
            .iter()
            .filter_map(|(id, unit)| {
                let &amount = point.get(id)?;
                if amount == 0. {
                    return None;
                }
                Some(unit.scaled(amount))
            })
            .collect();
        diagnostics
    }
}

/// Add zero-cost directional columns without using any physical row ID.
pub fn add_conversion_flows(
    flows: &mut AIndexMap<ExpandedVarId, (Flow, f64)>,
    prototype: &PrototypeStore,
    target: &Flow,
    sources: &Flow,
) -> Result<(), RuntimeError> {
    let mut next = flows
        .keys()
        .filter_map(|id| match id {
            ExpandedVarId::Conversion(index) => Some(index + 1),
            ExpandedVarId::Mechanic(_) => None,
        })
        .max()
        .unwrap_or(0)..;
    let columns = infer(
        &mut StockBook::new(prototype),
        target.keys(),
        sources,
        flows.values().map(|(flow, _)| flow),
        None,
        || ExpandedVarId::Conversion(next.next().unwrap()),
    )?;
    flows.extend(columns.into_iter().map(|(id, flow)| (id, (flow, 0.))));
    Ok(())
}

/// Production models already have a fresh ID allocator. Read the actual
/// equations, including zero RHS, without inventing a second target map.
pub(crate) fn append<K: Key>(
    model: &mut BalanceModel<K, ExpandedVarId>,
    stocks: &mut StockBook,
    record: Option<&mut Vec<(ExpandedVarId, ResourceTransfer)>>,
    allocate: impl FnMut() -> ExpandedVarId,
) -> Result<(), RuntimeError> {
    let columns = infer(
        stocks,
        model.target.iter().flat_map(|row| row.coefficients.keys()),
        &model.sources,
        model.flows.values().map(|spec| &spec.coefficients),
        record,
        allocate,
    )?;
    model.flows.reserve(columns.len());
    for (id, flow) in columns {
        let previous = model.flows.insert(id, FlowSpec::variable(flow, 0.));
        assert!(previous.is_none(), "conversion column ID reused");
    }
    Ok(())
}

fn infer<'a, K: Key + 'a>(
    stocks: &mut StockBook,
    target: impl Iterator<Item = &'a K>,
    sources: &'a Sparse<K>,
    flows: impl Iterator<Item = &'a Sparse<K>>,
    mut record: Option<&mut Vec<(ExpandedVarId, ResourceTransfer)>>,
    mut allocate: impl FnMut() -> ExpandedVarId,
) -> Result<Vec<(ExpandedVarId, Sparse<K>)>, RuntimeError> {
    let mut sites = BTreeMap::<Domain<'_>, (&K, Ports)>::new();
    for key in target {
        observe(stocks, &mut sites, key, Origin::Target)?;
    }
    for key in sources.keys() {
        observe(stocks, &mut sites, key, Origin::Source)?;
    }
    for flow in flows {
        for (key, &value) in flow {
            observe(stocks, &mut sites, key, Origin::Column(value))?;
        }
    }

    // The input keys are borrowed until the last graph has been built.
    // Never materialize a local copy of each universe column per location.
    let mut columns = Vec::new();
    for (site, ports) in sites.into_values() {
        ports.emit(stocks, |stocks, from, to, amount, heat| {
            let id = allocate();
            let from = site.at_site(stocks.key(from).clone());
            let to = site.at_site(stocks.key(to).clone());
            let heat = heat.map(|(port, value)| (site.at_site(stocks.key(port).clone()), value));
            if let Some(entries) = record.as_deref_mut() {
                entries.push((
                    id,
                    ResourceTransfer {
                        from_channel: FlowChannel::Shared,
                        to_channel: FlowChannel::Shared,
                        from: from.resource(),
                        to: to.resource(),
                        amount,
                        heat: heat.as_ref().map(|(key, v)| (key.resource(), *v)),
                    },
                ));
            }
            let mut flow = Sparse::with_capacity_and_hasher(
                2 + usize::from(heat.is_some()),
                Default::default(),
            );
            flow.insert(from, -amount);
            flow.insert(to, amount);
            if let Some((port, value)) = heat {
                flow.insert(port, value);
            }
            columns.push((id, flow));
        })?;
    }
    Ok(columns)
}

enum Origin {
    Target,
    Source,
    Column(f64),
}

#[derive(Default)]
struct Ports {
    // True if a heat grade can start a downgrade path. Membership in a
    // target matters even at zero RHS since an edit can reverse its sign.
    keys: AIndexMap<FlowId, Directions>,
    external_heat: Option<FlowId>,
}

#[derive(Default)]
struct Directions {
    supplies: bool,
    receives: bool,
}

fn observe<'a, K: Key>(
    stocks: &mut StockBook,
    sites: &mut BTreeMap<Domain<'a>, (&'a K, Ports)>,
    key: &'a K,
    origin: Origin,
) -> Result<(), RuntimeError> {
    let flow = key.flow();
    if !flow.is::<port::Fluid>() && (!flow.is_energy() || flow.is::<port::Electricity>()) {
        return Ok(());
    }
    let id = stocks.bind(flow)?;
    let (_, ports) = sites
        .entry(key.domain())
        .or_insert_with(|| (key, Ports::default()));
    if flow.is::<port::HeatSupply>() {
        if matches!(origin, Origin::Source) {
            ports.external_heat = Some(id);
        }
    } else {
        let roles = ports.keys.entry(id).or_default();
        match origin {
            Origin::Target => {
                roles.supplies = true;
                roles.receives = true;
            }
            Origin::Source => roles.supplies = true,
            Origin::Column(value) => {
                roles.supplies |= value > 0.;
                roles.receives |= value < 0.;
            }
        }
    }
    Ok(())
}

impl Ports {
    fn emit(
        self,
        stocks: &mut StockBook,
        mut transfer: impl FnMut(&StockBook, FlowId, FlowId, f64, Option<(FlowId, f64)>),
    ) -> Result<(), RuntimeError> {
        let world = stocks.world();
        let mut grades = Vec::new();
        let mut fluids = AIndexMap::<PrototypeId, FluidPorts>::default();
        let mut demands = Vec::new();
        let mut supplies = Vec::new();
        let wildcard = world
            .port::<port::FluidHeat>(world.services(), &())
            .is_some_and(|id| self.keys.contains_key(&id));
        for (&id, roles) in &self.keys {
            if let Some(&temperature) = world.state::<port::Fluid>(id) {
                let subject = world.subject(id).expect("bound fluid");
                fluids
                    .entry(subject)
                    .or_default()
                    .push(id, temperature, roles.receives);
            } else if let Some(heat) = world.state::<port::HeatAt>(id) {
                grades.push((heat.0, id, roles.supplies));
            } else if world.state::<port::Heat>(id).is_some() {
                grades.push((f64::NEG_INFINITY, id, roles.supplies));
            } else if world.state::<port::ItemFuel>(id).is_some() {
                demands.push(id);
            } else if world.state::<port::ItemFuelSupply>(id).is_some() {
                supplies.push(id);
            }
        }

        // An unmet, untargeted high-grade input cannot supply lower grades,
        // even in an open model. An ungraded external supply is a separate
        // inlet. Use MW activity for the thermal network (coefficients in W).
        grades.sort_unstable_by(|a, b| b.0.total_cmp(&a.0));
        let mut higher = self.external_heat;
        for (_, grade, can_supply) in grades {
            if let Some(from) = higher {
                transfer(stocks, from, grade, 1e6, None);
            } else if !can_supply {
                continue;
            }
            higher = Some(grade);
        }

        // Retain the portable column order even when different catalogs
        // assign different entities to the same fluid declarations.
        let name = |&subject: &PrototypeId| world.prototype_ref(subject).expect("bound fluid").1;
        fluids.sort_unstable_by(|a, _, b, _| name(a).cmp(name(b)));
        let mut extra_heat = Vec::new();
        for (subject, ports) in fluids {
            // Cooling may be the only producer of this named heat.
            if let Some(id) = ports.emit(subject, stocks, &mut transfer)?
                && wildcard
                && !self.keys.contains_key(&id)
            {
                extra_heat.push(id);
            }
        }

        let world = stocks.world();
        for supply in supplies {
            let feed = world.state::<port::ItemFuelSupply>(supply).unwrap();
            for &demand in &demands {
                // Compatibility is directional and not transitive.
                if feed.supplies(world.state::<port::ItemFuel>(demand).unwrap()) {
                    transfer(stocks, supply, demand, 1., None);
                }
            }
        }
        for from in self.keys.into_keys().chain(extra_heat) {
            if let Some(wildcard) = unfiltered(stocks.key(from)) {
                let to = stocks.bind(wildcard)?;
                transfer(stocks, from, to, 1., None);
            }
        }
        Ok(())
    }
}

/// A range is a receiving contract, not a source of its endpoints.
/// Only points can release sensible heat. Keep intermediate grades out of
/// the published flows and the balance matrix unless actually observed.
#[derive(Default)]
struct FluidPorts {
    fixed: Vec<(Temperature, FlowId)>,
    ranges: Vec<([Temperature; 2], FlowId, bool)>,
}

/// A point S can enter [l,h] at any T in [l,min(S,h)]. Material and heat
/// are affine in T, so the two extreme yields span every feasible mixture.
/// LP construction and receipt validation use the very same sparse edges.
fn cooling_steps<T: Copy>(
    fixed: &[T],
    temperature: impl Fn(T) -> Temperature,
    broad: [Temperature; 2],
    physical: Option<&FluidComponent>,
    capacity: f64,
) -> [Option<(T, f64)>; 2] {
    let [lo, hi] = broad.map(Temperature::degrees);
    let [lo, hi] = physical.map_or([lo, hi], |f| f.input_bounds(Some(lo), Some(hi)));
    if lo > hi {
        return [None, None];
    }
    // With zero capacity either endpoint suffices. Ordinary containment
    // already handles a point inside the range.
    if capacity == 0. {
        let first = fixed.partition_point(|&p| temperature(p) < broad[0]);
        let cold = fixed
            .get(first)
            .copied()
            .filter(|&p| temperature(p) > broad[1]);
        return [cold.map(|p| (p, 0.)), None];
    }
    // Only connect the first grade >= each endpoint. Hotter grades can
    // reach it via the adjacent chain: c*(S-M) + c*(M-T) = c*(S-T).
    // For S == T there is a direct containment edge.
    let endpoint = |t| {
        let index = fixed.partition_point(|&p| temperature(p).degrees() < t);
        let point = *fixed.get(index)?;
        let from = temperature(point).degrees();
        (from > t).then_some((point, from - t))
    };
    [endpoint(lo), if hi > lo { endpoint(hi) } else { None }]
}

impl FluidPorts {
    fn push(&mut self, id: FlowId, interval: [Temperature; 2], receives: bool) {
        if interval[0] == interval[1] {
            self.fixed.push((interval[0], id));
        } else if interval[0] < interval[1] {
            self.ranges.push((interval, id, receives));
        }
    }

    fn emit(
        mut self,
        subject: PrototypeId,
        stocks: &mut StockBook,
        transfer: &mut impl FnMut(&StockBook, FlowId, FlowId, f64, Option<(FlowId, f64)>),
    ) -> Result<Option<FlowId>, RuntimeError> {
        self.fixed.sort_unstable_by_key(|&(t, _)| t);
        let capacity = stocks
            .world()
            .world()
            .get::<FluidComponent>(subject)
            .map_or(0., |f| f.heat_capacity().amount);
        let mut heat = None;
        let mut step = |stocks: &mut StockBook, from, to, delta: f64| -> Result<(), RuntimeError> {
            let watts = capacity * delta;
            // Most fluids never cool. Only a real heat yield requires a
            // third port. Reuse it across all grades and sites in this solve.
            if watts != 0. && heat.is_none() {
                let world = stocks.world();
                heat = Some(match world.port::<port::FluidHeat>(subject, &()) {
                    Some(id) => id,
                    None => {
                        let name = world.prototype_ref(subject).expect("bound fluid").1;
                        stocks.bind(&DualVar::fluid_heat(name.to_owned()))?
                    }
                });
            }
            transfer(
                stocks,
                from,
                to,
                1.,
                heat.filter(|_| watts != 0.).map(|id| (id, watts)),
            );
            Ok(())
        };
        for &(broad, to, receives) in &self.ranges {
            // An uncertain supply only satisfies a contract containing
            // the entire interval. Its enthalpy is not known.
            for &(narrow, from, _) in &self.ranges {
                if from != to && narrow[0] >= broad[0] && narrow[1] <= broad[1] {
                    step(stocks, from, to, 0.)?;
                }
            }
            let first = self.fixed.partition_point(|&(t, _)| t < broad[0]);
            let end = self.fixed.partition_point(|&(t, _)| t <= broad[1]);
            for &(_, from) in &self.fixed[first..end] {
                step(stocks, from, to, 0.)?;
            }
            if receives && first != self.fixed.len() {
                let physical = stocks.world().world().get::<FluidComponent>(subject);
                let steps = cooling_steps(&self.fixed, |(t, _)| t, broad, physical, capacity);
                for ((_, from), delta) in steps.into_iter().flatten() {
                    step(stocks, from, to, delta)?;
                }
            }
        }
        for pair in self.fixed.windows(2).rev() {
            let [(cold, to), (hot, from)] = [pair[0], pair[1]];
            step(stocks, from, to, hot.degrees() - cold.degrees())?;
        }
        Ok(heat.filter(|_| capacity > 0.))
    }
}
