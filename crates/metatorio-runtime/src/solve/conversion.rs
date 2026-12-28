//! A site's conversion graph depends on distinct ports and on the
//! existence of a heat producer. It does not depend on the number of
//! columns mentioning a port. Compute the same closure for both scopes.
use super::{ExpandedVarId, SolveDiagnostics};
use crate::flow::FlowKey as Key;
use metatorio_core::{DualVar, Flow, Location};
use metatorio_data::{
    FluidComponent,
    store::{PrototypeGroup, PrototypeStore},
};
use metatorio_solver::{AIndexMap, IndexKey, Sparse};
use std::collections::{BTreeMap, HashMap};

/// A nonzero transfer of one resource into another at the same site.
/// Amounts use the native per-second balance units, independent of the
/// scaling chosen for LP columns. Cooling can additionally release heat.
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct ResourceTransfer {
    pub location: Option<Location>,
    pub from: DualVar,
    pub to: DualVar,
    pub amount: f64,
    pub released_heat_watts: f64,
}

/// Metadata for decoding a fixed solve or a later change of target amounts.
/// Analysis, quoting and delayed pricing build no such display tables.
#[derive(Debug)]
pub(crate) struct Origins<V, O> {
    pub machines: HashMap<V, O>,
    pub transfers: Vec<(V, ResourceTransfer)>,
}

impl<V, O> Default for Origins<V, O> {
    fn default() -> Self {
        Self {
            machines: HashMap::new(),
            transfers: Vec::new(),
        }
    }
}

impl<V: IndexKey, O> Origins<V, O> {
    pub fn diagnostics<K: Key>(
        &self,
        report: metatorio_solver::SolveReport,
        point: &Sparse<V>,
        purchases: Vec<metatorio_production::Trade<K>>,
        disposals: Vec<metatorio_production::Trade<K>>,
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
        diagnostics.transfers = self
            .transfers
            .iter()
            .filter_map(|(id, unit)| {
                let &amount = point.get(id)?;
                if amount == 0. {
                    return None;
                }
                Some(ResourceTransfer {
                    amount: unit.amount * amount,
                    released_heat_watts: unit.released_heat_watts * amount,
                    ..unit.clone()
                })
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
    append(flows, prototype, target, sources, None, || {
        ExpandedVarId::Conversion(next.next().unwrap())
    });
}

pub(crate) fn append<K: Key, R: IndexKey>(
    flows: &mut AIndexMap<R, (Sparse<K>, f64)>,
    prototype: &PrototypeStore,
    target: &Sparse<K>,
    sources: &Sparse<K>,
    mut record: Option<&mut Vec<(R, ResourceTransfer)>>,
    mut allocate: impl FnMut() -> R,
) {
    let mut sites = BTreeMap::<Option<&Location>, (&K, Ports)>::new();
    for key in target.keys() {
        observe(&mut sites, key, Origin::Target);
    }
    for key in sources.keys() {
        observe(&mut sites, key, Origin::Source);
    }
    for (flow, _) in flows.values() {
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
            if let Some(entries) = record.as_deref_mut() {
                entries.push((
                    id.clone(),
                    ResourceTransfer {
                        location: site.location().cloned(),
                        from: from.clone(),
                        to: to.clone(),
                        amount,
                        released_heat_watts: heat.map_or(0., |(_, q)| q),
                    },
                ));
            }
            let mut flow = Sparse::with_capacity_and_hasher(
                2 + usize::from(heat.is_some()),
                Default::default(),
            );
            flow.insert(site.at_site(from), -amount);
            flow.insert(site.at_site(to), amount);
            if let Some((filter, value)) = heat {
                flow.insert(
                    site.at_site(DualVar::FluidHeat {
                        filter: filter.to_owned(),
                    }),
                    value,
                );
            }
            columns.push((id, flow));
        });
    }
    flows.reserve(columns.len());
    for (id, flow) in columns {
        let previous = flows.insert(id, (flow, 0.));
        assert!(previous.is_none(), "conversion column ID reused");
    }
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
    keys: AIndexMap<&'a DualVar, bool>,
    external_heat: bool,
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
        let can_supply = match origin {
            Origin::Target | Origin::Source => true,
            Origin::Column(value) => value > 0.,
        };
        *ports.keys.entry(flow).or_default() |= can_supply;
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
        let mut fluids = BTreeMap::<&str, Vec<[metatorio_core::Temperature; 2]>>::new();
        let mut demands = Vec::new();
        let mut supplies = Vec::new();
        let mut wildcard = false;
        for (&key, &can_supply) in &self.keys {
            match key {
                DualVar::HeatAt { temperature } => grades.push((temperature.0, key, can_supply)),
                DualVar::Heat => grades.push((f64::NEG_INFINITY, key, can_supply)),
                DualVar::Fluid { name, temperature } => {
                    fluids.entry(name).or_default().push(*temperature)
                }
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
        for (name, temps) in fluids {
            let fluid = |temperature| DualVar::Fluid {
                name: name.into(),
                temperature,
            };
            // A narrow port satisfies a broader one, never the reverse.
            // Only ranges can accept a distinct valid interval. A set of
            // n point temperatures needs no quadratic containment scan.
            let ranges = temps
                .iter()
                .copied()
                .filter(|p| p[0] < p[1])
                .collect::<Vec<_>>();
            for &narrow in &temps {
                for &broad in &ranges {
                    if narrow != broad && narrow[0] >= broad[0] && narrow[1] <= broad[1] {
                        transfer(fluid(narrow), fluid(broad), 1., None);
                    }
                }
            }
            let mut fixed = temps
                .into_iter()
                .filter_map(|[a, b]| (a == b).then_some(a))
                .collect::<Vec<_>>();
            if fixed.len() < 2 {
                continue;
            }
            let capacity = prototype
                .get(PrototypeGroup::Fluid, name)
                .and_then(|r| r.component::<FluidComponent>())
                .map(|f| f.heat_capacity().amount)
                .unwrap_or_default();

            // A single observed point can discharge to any lower point.
            // Adjacent, unbounded, zero-cost steps have exactly the same
            // projection: intermediate quantities cancel and c*(a-b) +
            // c*(b-d) = c*(a-d). No unobserved temperature is introduced.
            // A scalar heat balance cannot justify a reverse heating step.
            fixed.sort_unstable_by(|a, b| b.cmp(a));
            for pair in fixed.windows(2) {
                let [a, b] = [pair[0], pair[1]];
                let heat = capacity * (f64::from(a) - f64::from(b));
                transfer(fluid([a; 2]), fluid([b; 2]), 1., Some((name, heat)));
            }
            // Cooling may be the only producer of this named heat.
            // Forward to an existing wildcard without creating a new outlet.
            if capacity > 0. && wildcard {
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
