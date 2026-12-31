//! A site's conversion graph depends on distinct ports and on the
//! existence of a heat producer. It does not depend on the number of
//! columns mentioning a port. Compute the same closure for both scopes.
use super::{
    ExpandedVarId, MechanicId, MechanicSolution, ResourceBalance, SolveDiagnostics, SolveResult,
    SolveStatus,
};
use crate::flow::FlowKey as Key;
use metatorio_core::{DualVar, Flow, Location, Temperature};
use metatorio_data::{
    FluidComponent,
    store::{PrototypeGroup, PrototypeStore},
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
        if let DualVar::Fluid { name, .. } = &edge.from {
            grades.entry((edge.location.as_ref(), name)).or_default();
        }
    }
    if !grades.is_empty() {
        for row in flows {
            if let DualVar::Fluid {
                name,
                temperature: [a, b],
            } = &row.resource.flow
                && a == b
                && let Some(points) =
                    grades.get_mut(&(row.resource.location.as_ref(), name.as_str()))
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
            let from = K::from_site(edge.location.as_ref(), &edge.from).ok_or_else(invalid)?;
            let to = from.at_site(edge.to.clone());
            if !observed(&from) || !observed(&to) || !valid_at_site(edge, prototype, &grades) {
                return Err(invalid());
            }
            let heat = edge
                .heat
                .as_ref()
                .map(|(flow, watts)| (from.at_site(flow.clone()), *watts));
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

type SiteGrades<'a> = HashMap<(Option<&'a Location>, &'a str), Vec<Temperature>>;

/// Check one activated column without rebuilding the site's entire
/// graph. A mixture of endpoints must carry two independent receipts.
fn valid_at_site(
    edge: &ResourceTransfer,
    prototype: &PrototypeStore,
    grades: &SiteGrades<'_>,
) -> bool {
    use DualVar::*;
    let watts = match (&edge.from, &edge.heat) {
        (_, None) => 0.,
        (Fluid { name, .. }, Some((FluidHeat { filter }, watts)))
            if name == filter && *watts > 0. =>
        {
            *watts
        }
        _ => return false,
    };
    if !edge.amount.is_finite() || edge.amount <= 0. || !watts.is_finite() || watts < 0. {
        return false;
    }
    if edge.from_channel != FlowChannel::Shared || edge.to_channel != FlowChannel::Shared {
        // An allocation is not a new resource conversion. Only metered
        // supply can simultaneously cross a compatibility bridge.
        return watts == 0.
            && edge.from_channel != edge.to_channel
            && (edge.from == edge.to || edge.from.supplies_burner(&edge.to));
    }
    if edge.from == edge.to {
        return false;
    }
    match (&edge.from, &edge.to) {
        (
            Fluid {
                name,
                temperature: a,
            },
            Fluid {
                name: other,
                temperature: b,
            },
        ) => {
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
            let fixed = &grades[&(edge.location.as_ref(), name.as_str())];
            // Origins::diagnostics multiplies this same native yield by
            // the same unscaled activity. No feasibility tolerance or
            // division by a tiny rate belongs in this identity.
            let matches = |delta: f64| capacity * delta * edge.amount == watts;
            if b[0] == b[1] {
                let index = fixed.partition_point(|&t| t <= b[0]);
                fixed.get(index) == Some(&a[0]) && matches(a[0].degrees() - b[0].degrees())
            } else {
                let mut found = false;
                cooling_steps(fixed, *b, Some(fluid), capacity, |point, delta| {
                    found |= point == a[0] && matches(delta);
                });
                found
            }
        }
        _ if watts != 0. => false,
        (HeatSupply, Heat | HeatAt { .. }) | (HeatAt { .. }, Heat) => true,
        (HeatAt { temperature: a }, HeatAt { temperature: b }) => a.0 > b.0,
        (FluidHeat { filter: a }, FluidHeat { filter: b })
        | (FluidFuel { filter: a }, FluidFuel { filter: b }) => !a.is_empty() && b.is_empty(),
        _ => edge.from.supplies_burner(&edge.to),
    }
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
) {
    let mut next = flows
        .keys()
        .filter_map(|id| match id {
            ExpandedVarId::Conversion(index) => Some(index + 1),
            ExpandedVarId::Mechanic(_) => None,
        })
        .max()
        .unwrap_or(0)..;
    let columns = infer(
        prototype,
        target.keys(),
        sources,
        flows.values().map(|(flow, _)| flow),
        None,
        || ExpandedVarId::Conversion(next.next().unwrap()),
    );
    flows.extend(columns.into_iter().map(|(id, flow)| (id, (flow, 0.))));
}

/// Production models already have a fresh ID allocator. Read the actual
/// equations, including zero RHS, without inventing a second target map.
pub(crate) fn append<K: Key>(
    model: &mut BalanceModel<K, ExpandedVarId>,
    prototype: &PrototypeStore,
    record: Option<&mut Vec<(ExpandedVarId, ResourceTransfer)>>,
    allocate: impl FnMut() -> ExpandedVarId,
) {
    let columns = infer(
        prototype,
        model.target.iter().flat_map(|row| row.coefficients.keys()),
        &model.sources,
        model.flows.values().map(|spec| &spec.coefficients),
        record,
        allocate,
    );
    model.flows.reserve(columns.len());
    for (id, flow) in columns {
        let previous = model.flows.insert(id, FlowSpec::variable(flow, 0.));
        assert!(previous.is_none(), "conversion column ID reused");
    }
}

fn infer<'a, K: Key + 'a>(
    prototype: &PrototypeStore,
    target: impl Iterator<Item = &'a K>,
    sources: &'a Sparse<K>,
    flows: impl Iterator<Item = &'a Sparse<K>>,
    mut record: Option<&mut Vec<(ExpandedVarId, ResourceTransfer)>>,
    mut allocate: impl FnMut() -> ExpandedVarId,
) -> Vec<(ExpandedVarId, Sparse<K>)> {
    let mut sites = BTreeMap::<Option<&Location>, (&K, Ports)>::new();
    for key in target {
        observe(&mut sites, key, Origin::Target);
    }
    for key in sources.keys() {
        observe(&mut sites, key, Origin::Source);
    }
    for flow in flows {
        for (key, &value) in flow {
            observe(&mut sites, key, Origin::Column(value));
        }
    }

    // The input keys are borrowed until the last graph has been built.
    // Never materialize a local copy of each universe column per location.
    let mut columns = Vec::new();
    for (site, ports) in sites.into_values() {
        ports.emit(prototype, |from, to, amount, heat| {
            let id = allocate();
            let heat = heat.map(|(name, value)| {
                (
                    DualVar::FluidHeat {
                        filter: name.to_owned(),
                    },
                    value,
                )
            });
            if let Some(entries) = record.as_deref_mut() {
                entries.push((
                    id,
                    ResourceTransfer {
                        location: site.location().cloned(),
                        transfer: BalanceTransfer {
                            from_channel: FlowChannel::Shared,
                            to_channel: FlowChannel::Shared,
                            from: from.clone(),
                            to: to.clone(),
                            amount,
                            heat: heat.clone().filter(|(_, watts)| *watts != 0.),
                        },
                    },
                ));
            }
            let mut flow = Sparse::with_capacity_and_hasher(
                2 + usize::from(heat.is_some()),
                Default::default(),
            );
            flow.insert(site.at_site(from), -amount);
            flow.insert(site.at_site(to), amount);
            if let Some((port, value)) = heat {
                flow.insert(site.at_site(port), value);
            }
            columns.push((id, flow));
        });
    }
    columns
}

enum Origin {
    Target,
    Source,
    Column(f64),
}

#[derive(Default)]
struct Ports<'a> {
    // True if a heat grade can start a downgrade path. Membership in a
    // target matters even at zero RHS since an edit can reverse its sign.
    keys: AIndexMap<&'a DualVar, Directions>,
    external_heat: bool,
}

#[derive(Default)]
struct Directions {
    supplies: bool,
    receives: bool,
}

fn observe<'a, K: Key>(
    sites: &mut BTreeMap<Option<&'a Location>, (&'a K, Ports<'a>)>,
    key: &'a K,
    origin: Origin,
) {
    let flow = key.flow();
    if !matches!(
        flow,
        DualVar::Fluid { .. }
            | DualVar::HeatSupply
            | DualVar::Heat
            | DualVar::HeatAt { .. }
            | DualVar::FluidHeat { .. }
            | DualVar::FluidFuel { .. }
            | DualVar::ItemFuel { .. }
            | DualVar::ItemFuelSupply { .. }
    ) {
        return;
    }
    let (_, ports) = sites
        .entry(key.location())
        .or_insert_with(|| (key, Ports::default()));
    if *flow == DualVar::HeatSupply {
        ports.external_heat |= matches!(origin, Origin::Source);
    } else {
        let roles = ports.keys.entry(flow).or_default();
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
}

impl Ports<'_> {
    fn emit(
        &self,
        prototype: &PrototypeStore,
        mut transfer: impl FnMut(DualVar, DualVar, f64, Option<(&str, f64)>),
    ) {
        let keys = || self.keys.keys().copied();
        let mut grades = Vec::new();
        let mut fluids = BTreeMap::<&str, FluidPorts>::new();
        let mut demands = Vec::new();
        let mut supplies = Vec::new();
        let mut wildcard = false;
        for (&key, roles) in &self.keys {
            match key {
                DualVar::HeatAt { temperature } => {
                    grades.push((temperature.0, key, roles.supplies))
                }
                DualVar::Heat => grades.push((f64::NEG_INFINITY, key, roles.supplies)),
                DualVar::Fluid { name, temperature } => fluids
                    .entry(name)
                    .or_default()
                    .push(*temperature, roles.receives),
                DualVar::ItemFuel { .. } => demands.push(key),
                DualVar::ItemFuelSupply { .. } => supplies.push(key),
                DualVar::FluidHeat { filter } if filter.is_empty() => wildcard = true,
                _ => {}
            }
        }

        // An unmet, untargeted high-grade input cannot supply lower grades,
        // even in an open model. An ungraded external supply is a separate
        // inlet. Use MW activity for the thermal network (coefficients in W).
        grades.sort_unstable_by(|a, b| b.0.total_cmp(&a.0));
        let mut higher = self.external_heat.then_some(&DualVar::HeatSupply);
        for (_, grade, can_supply) in grades {
            if let Some(from) = higher {
                transfer(from.clone(), grade.clone(), 1e6, None);
            } else if !can_supply {
                continue;
            }
            higher = Some(grade);
        }

        let mut extra_heat = Vec::new();
        for (name, ports) in fluids {
            let produced = ports.emit(name, prototype, &mut transfer);
            // Cooling may be the only producer of this named heat.
            if produced && wildcard {
                let key = DualVar::FluidHeat {
                    filter: name.into(),
                };
                if !self.keys.contains_key(&key) {
                    extra_heat.push(key);
                }
            }
        }

        for supply in supplies {
            for &demand in &demands {
                // Compatibility is directional and not transitive.
                if supply.supplies_burner(demand) {
                    transfer(supply.clone(), demand.clone(), 1., None);
                }
            }
        }
        for key in keys().chain(extra_heat.iter()) {
            let to = match key {
                DualVar::FluidHeat { filter } if !filter.is_empty() => DualVar::FluidHeat {
                    filter: String::new(),
                },
                DualVar::FluidFuel { filter } if !filter.is_empty() => DualVar::FluidFuel {
                    filter: String::new(),
                },
                _ => continue,
            };
            transfer(key.clone(), to, 1., None);
        }
    }
}

/// A range is a receiving contract, not a source of its endpoints.
/// Only points can release sensible heat. Keep intermediate grades out of
/// the published flows and the balance matrix unless actually observed.
#[derive(Default)]
struct FluidPorts {
    fixed: Vec<Temperature>,
    ranges: Vec<([Temperature; 2], bool)>,
}

/// A point S can enter [l,h] at any T in [l,min(S,h)]. Material and heat
/// are affine in T, so the two extreme yields span every feasible mixture.
/// LP construction and receipt validation use the very same sparse edges.
fn cooling_steps(
    fixed: &[Temperature],
    broad: [Temperature; 2],
    physical: Option<&FluidComponent>,
    capacity: f64,
    mut step: impl FnMut(Temperature, f64),
) {
    let [lo, hi] = broad.map(Temperature::degrees);
    let [lo, hi] = physical.map_or([lo, hi], |f| f.input_bounds(Some(lo), Some(hi)));
    if lo > hi {
        return;
    }
    // With zero capacity either endpoint suffices. Ordinary containment
    // already handles a point inside the range.
    if capacity == 0. {
        let first = fixed.partition_point(|t| *t < broad[0]);
        if let Some(&point) = fixed.get(first)
            && point > broad[1]
        {
            step(point, 0.);
        }
        return;
    }
    // Only connect the first grade >= each endpoint. Hotter grades can
    // reach it via the adjacent chain: c*(S-M) + c*(M-T) = c*(S-T).
    // For S == T there is a direct containment edge.
    for t in std::iter::once(lo).chain((hi > lo).then_some(hi)) {
        let index = fixed.partition_point(|point| point.degrees() < t);
        if let Some(&point) = fixed.get(index)
            && point.degrees() > t
        {
            step(point, point.degrees() - t);
        }
    }
}

impl FluidPorts {
    fn push(&mut self, interval: [Temperature; 2], receives: bool) {
        if interval[0] == interval[1] {
            self.fixed.push(interval[0]);
        } else if interval[0] < interval[1] {
            self.ranges.push((interval, receives));
        }
    }

    fn emit(
        mut self,
        name: &str,
        prototype: &PrototypeStore,
        transfer: &mut impl FnMut(DualVar, DualVar, f64, Option<(&str, f64)>),
    ) -> bool {
        let fluid = |temperature| DualVar::Fluid {
            name: name.into(),
            temperature,
        };
        self.fixed.sort_unstable();
        let physical = prototype
            .get(PrototypeGroup::Fluid, name)
            .and_then(|r| r.component::<FluidComponent>());
        let capacity = physical.map_or(0., |f| f.heat_capacity().amount);
        let mut heat_output = false;
        let mut step = |from, to, delta: f64| {
            let watts = capacity * delta;
            heat_output |= watts > 0.;
            transfer(
                fluid(from),
                fluid(to),
                1.,
                (watts != 0.).then_some((name, watts)),
            );
        };
        for &(broad, receives) in &self.ranges {
            // An uncertain supply only satisfies a contract containing
            // the entire interval. Its enthalpy is not known.
            for &(narrow, _) in &self.ranges {
                if narrow != broad && narrow[0] >= broad[0] && narrow[1] <= broad[1] {
                    step(narrow, broad, 0.);
                }
            }
            let first = self.fixed.partition_point(|t| *t < broad[0]);
            let end = self.fixed.partition_point(|t| *t <= broad[1]);
            for &point in &self.fixed[first..end] {
                step(point.point(), broad, 0.);
            }
            if receives && first != self.fixed.len() {
                cooling_steps(&self.fixed, broad, physical, capacity, |point, delta| {
                    step(point.point(), broad, delta);
                });
            }
        }
        for pair in self.fixed.windows(2).rev() {
            let [a, b] = [pair[1], pair[0]];
            step(a.point(), b.point(), a.degrees() - b.degrees());
        }
        heat_output
    }
}
