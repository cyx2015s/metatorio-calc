//! Solved fluid energy constrains, but does not generally identify, the
//! liquid at each inlet. Keep shared transfer budgets until a site or an
//! independent planner chooses a physical allocation.
use super::{ActiveRow, Context, DualVar, ExtractError, FuelAssignment};
use metatorio_core::{
    Flow, Fuel,
    expand::{PhysicalFlows, physical_flows_components},
    mechanic::MechanicComponents,
};
use metatorio_factorio_output::{MechanicId, ResourceTransfer, Settlement};
use metatorio_solver::CompensatedSum;
use std::{
    collections::{BTreeMap, BTreeSet, HashMap, HashSet},
    sync::Arc,
};

pub(crate) type FluidDraws = BTreeMap<MechanicId, BTreeMap<MechanicId, f64>>;

mod allocation;

/// Conversions of the same exact liquid, grade and heat content can be
/// pooled. The lowest member ID names the pool. Receipts use actual IDs.
#[derive(Debug, Clone)]
pub struct FluidSupply {
    pub energy: DualVar,
    /// Actual liquid. If narrowed, transfer indexes the original solved
    /// point-to-range receipt. The conversion row retains its LP interval.
    pub liquid: DualVar,
    pub transfer: Option<usize>,
    pub joules: f64,
    /// Total liquid units per second, across both uses of this pool.
    pub rate: f64,
    /// Limits shared by *all* pools with this energy key, in watts.
    pub named_watts: f64,
    pub wildcard_watts: f64,
    rows: Vec<usize>,
}

/// A continuous load. Compatible sources may individually be too small
/// for a whole-row allocation. Their IDs index the group's supplies.
#[derive(Debug, Clone)]
pub struct FluidInlet {
    pub energy: DualVar,
    pub watts: f64,
    pub sources: Arc<[MechanicId]>,
    /// The account also has abstract imports or cooling. These do not
    /// count as additional material, or invalidate a separate real draw.
    pub has_abstract_supply: bool,
    incompatible: bool,
    pub(crate) row: usize,
}

/// A connected set of consumers sharing liquid or transfer capacity.
/// Mapping a whole group at once preserves reservations for off-site users.
#[derive(Debug, Clone)]
pub struct FluidFuelGroup {
    pub inlets: BTreeMap<MechanicId, FluidInlet>,
    pub supplies: BTreeMap<MechanicId, FluidSupply>,
}

fn energy(k: &DualVar) -> bool {
    matches!(k, DualVar::FluidHeat { .. } | DualVar::FluidFuel { .. })
}

fn accepts(demand: &DualVar, supply: &DualVar) -> bool {
    match (demand, supply) {
        (DualVar::FluidHeat { filter: a }, DualVar::FluidHeat { filter: b })
        | (DualVar::FluidFuel { filter: a }, DualVar::FluidFuel { filter: b }) => {
            a.is_empty() || a == b
        }
        _ => false,
    }
}

fn close(a: f64, b: f64) -> bool {
    a.is_finite() && b.is_finite() && (a - b).abs() <= 1e-8 * a.abs().max(b.abs())
}

fn same(a: &Flow, b: &Flow) -> bool {
    a.len() == b.len()
        && a.iter()
            .all(|(k, &v)| b.get(k).is_some_and(|&w| close(v, w)))
}

/// Compare cumulative allocations in their native units. A few ulps
/// cover the arithmetic of a physical debit, never a percentage of a
/// large budget that could hide a small but real additional consumer.
pub(crate) fn within(total: f64, limit: f64) -> bool {
    total.is_finite()
        && limit.is_finite()
        && (total <= limit || total - limit <= 8. * f64::EPSILON * total.abs().max(limit.abs()))
}

// The physical draw is bounded by both the liquid pool and the energy
// account at its destination. Abstract watts can satisfy an abstract
// target but cannot increase any pool's material capacity.
#[derive(Default)]
struct Shares {
    named: CompensatedSum,
    wildcard: CompensatedSum,
}

fn shares(
    sources: &[FluidSupply],
    boundary: &Settlement,
    edges: &[ResourceTransfer],
) -> (HashMap<DualVar, Shares>, HashSet<DualVar>) {
    let mut power = HashMap::<DualVar, Shares>::new();
    for source in sources {
        power
            .entry(source.energy.clone())
            .or_default()
            .named
            .add(source.rate * source.joules);
    }
    let mut unknown = HashSet::new();
    let mut extra = |key: &DualVar, watts: f64| {
        if watts > 0. {
            unknown.insert(key.clone());
            if let Some(share) = power.get_mut(key) {
                share.named.add(watts);
            }
        }
    };
    for (key, port) in boundary.ports().filter(|(k, _)| energy(k)) {
        extra(key, -port.goal.unwrap_or_default());
        if let Some(e) = port.exchange {
            extra(key, e.open_input);
            extra(key, e.purchase);
        }
    }
    for edge in edges {
        if let DualVar::Fluid { name, .. } = &edge.from
            && edge.released_heat_watts > 0.
        {
            extra(
                &DualVar::FluidHeat {
                    filter: name.clone(),
                },
                edge.released_heat_watts,
            );
        }
    }
    for edge in edges.iter().filter(|e| energy(&e.from)) {
        if unknown.contains(&edge.from) || !power.contains_key(&edge.from) {
            unknown.insert(edge.to.clone());
        }
        if let Some(available) = power.get_mut(&edge.from) {
            available.named.add(-edge.amount);
            available.wildcard.add(edge.amount);
        }
    }
    (power, unknown)
}

/// Recover one actual grade only when a single activated, heat-neutral
/// edge can deliver the whole pool. Never guess a point from overlapping
/// intervals or combine quantities with different temperatures.
fn pin_grade(source: &mut FluidSupply, edges: &[ResourceTransfer]) {
    if !matches!(source.energy, DualVar::FluidFuel { .. })
        || !matches!(&source.liquid, DualVar::Fluid { temperature:[a,b], .. } if a < b)
    {
        return;
    }
    let mut entering = edges
        .iter()
        .enumerate()
        .filter(|(_, edge)| edge.to == source.liquid);
    if let Some((index, edge)) = entering.next()
        && entering.next().is_none()
        && edge.released_heat_watts == 0.
        && matches!(&edge.from, DualVar::Fluid { temperature:[a,b], .. } if a == b)
        && within(source.rate, edge.amount)
    {
        source.liquid = edge.from.clone();
        source.transfer = Some(index);
    }
}

/// A unit converter has no device, auxiliary fuel or by-products. Use
/// its physical ports both to assign a supply and to retire a transfer.
/// A boiler or a script that also consumes energy cannot be absorbed.
fn unit_converter<'a>(row: &'a ActiveRow<'_>) -> Option<(&'a DualVar, &'a DualVar, f64)> {
    if row.mechanic.machine.is_some() {
        return None;
    }
    let flows = &row.flows;
    let [take, make] = &flows.working;
    if !flows.fuel.is_empty() || take.len() != 1 || make.len() != 1 {
        return None;
    }
    let (liquid @ DualVar::Fluid { name, .. }, &quantity) = take.first()? else {
        return None;
    };
    let (key, &joules) = make.first()?;
    let (DualVar::FluidHeat { filter } | DualVar::FluidFuel { filter }) = key else {
        return None;
    };
    (name == filter && quantity == -1. && joules > 0. && joules.is_finite())
        .then_some((liquid, key, joules))
}

/// Physical fuel ports can now consume the exact point instead of the
/// solver's receiving interval. Recover the consumed part from the actual
/// conversion receipts, never from a rounded remaining row quantity.
pub(crate) fn absorbed_transfers<'a>(
    rows: &'a [ActiveRow<'_>],
    assignments: &'a [FuelAssignment],
) -> HashMap<(&'a DualVar, &'a DualVar), CompensatedSum> {
    let mut absorbed = HashMap::<_, CompensatedSum>::new();
    if !assignments
        .iter()
        .any(|a| matches!(a.fuel, DualVar::Fluid { .. }))
    {
        return absorbed;
    }
    let inputs: HashMap<_, _> = rows
        .iter()
        .filter_map(|r| {
            let (input, DualVar::FluidFuel { .. }, _) = unit_converter(r)? else {
                return None;
            };
            Some((r.sol.mechanic, input))
        })
        .collect();
    for draw in assignments {
        if let Some(source) = draw.source
            && let Some(&original) = inputs.get(&source)
            && original != &draw.fuel
        {
            absorbed
                .entry((&draw.fuel, original))
                .or_default()
                .add(draw.rate);
        }
    }
    absorbed
}

fn replay(
    row: &ActiveRow<'_>,
    ctx: &Context<'_>,
    key: &DualVar,
    power: f64,
    source: &FluidSupply,
) -> Option<PhysicalFlows> {
    let DualVar::Fluid { name, temperature } = &source.liquid else {
        return None;
    };
    let fuel = Some(Fuel::Fluid {
        fluid: name.clone(),
        temperature: (temperature[0] == temperature[1]).then_some(temperature[0]),
    });
    let direct = MechanicComponents {
        fuel: Some(&fuel),
        ..row.mechanic
    };
    let actual = physical_flows_components(direct, ctx)?;
    let [input, output] = &row.flows.working;
    let mut expected = input.clone();
    expected.shift_remove(key);
    // A large ingredient rate must not hide a discrepancy at the much
    // smaller energy inlet. A spent output must be modelled too.
    (matches!(actual.fuel.as_slice(), [(liquid, rate)] if *liquid == source.liquid && close(*rate, power / source.joules))
        && same(&expected, &actual.working[0])
        && same(output, &actual.working[1]))
        .then_some(actual)
}

fn supplies(rows: &[ActiveRow<'_>]) -> Result<Vec<FluidSupply>, ExtractError> {
    let mut sources: Vec<FluidSupply> = Vec::new();
    for (idx, row) in rows.iter().enumerate() {
        let Some((liquid, key, joules)) = unit_converter(row) else {
            continue;
        };
        let index = sources
            .iter()
            .position(|s| s.energy == *key && s.liquid == *liquid && s.joules == joules)
            .unwrap_or_else(|| {
                sources.push(FluidSupply {
                    energy: key.clone(),
                    liquid: liquid.clone(),
                    transfer: None,
                    joules,
                    rate: 0.,
                    named_watts: 0.,
                    wildcard_watts: 0.,
                    rows: Vec::new(),
                });
                sources.len() - 1
            });
        sources[index].rows.push(idx);
    }
    for source in &mut sources {
        source.rows.sort_by_key(|&i| rows[i].sol.mechanic);
        let mut sum = CompensatedSum::default();
        for &i in &source.rows {
            sum.add(rows[i].remaining);
        }
        source.rate = sum.value();
        if !(source.rate > 0. && (source.rate * source.joules).is_finite()) {
            return Err(ExtractError::Fuel("流体供能转换量无效".into()));
        }
    }
    Ok(sources)
}

pub(crate) fn restore_fluid_inputs(
    rows: &mut [ActiveRow<'_>],
    witness: Option<(&Settlement, &[ResourceTransfer])>,
    ctx: &Context<'_>,
    assignments: &mut Vec<FuelAssignment>,
) -> Result<Vec<FluidFuelGroup>, ExtractError> {
    let mut pools = supplies(rows)?;
    let mut unknown = HashSet::new();
    if let Some((boundary, edges)) = witness {
        let (available, missing) = shares(&pools, boundary, edges);
        unknown = missing;
        for pool in &mut pools {
            pin_grade(pool, edges);
            let share = &available[&pool.energy];
            pool.named_watts = share.named.value();
            pool.wildcard_watts = share.wildcard.value();
        }
    } else {
        // Status-only geometry fixtures have no receipts. Never infer a
        // dedicated-vs-wildcard split from such a fixture.
        for pool in &mut pools {
            pool.named_watts = pool.rate * pool.joules;
            pool.wildcard_watts = pool.named_watts;
        }
    }
    let mut pools: BTreeMap<_, _> = pools
        .into_iter()
        .map(|s| (rows[s.rows[0]].sol.mechanic, s))
        .collect();

    // Identical controls, including temperature, fuel and module roles,
    // have identical per-unit compatibility. Keep separate solved loads
    // while reusing the tested candidates and graph adjacency.
    let mut pending = BTreeMap::<MechanicId, Vec<(MechanicId, FluidInlet)>>::new();
    let mut by_energy = HashMap::<DualVar, Vec<MechanicId>>::new();
    let mut by_device = HashMap::new();
    for (index, row) in rows.iter().enumerate() {
        let (Some(None), Some(machine)) = (row.mechanic.fuel, row.mechanic.machine) else {
            continue;
        };
        let Some((key, &power)) = row.flows.working[0]
            .iter()
            .find(|(k, v)| energy(k) && **v < 0.)
        else {
            continue;
        };
        let watts = -power * row.sol.amount;
        if !(watts > 0. && watts.is_finite()) {
            return Err(ExtractError::Fuel(format!(
                "机制 #{} 的流体供能转换量无效",
                row.sol.mechanic.0
            )));
        }
        if let Some(&(previous, representative)) = by_device.get(machine)
            && previous == row.mechanic
        {
            let batch = pending.get_mut(&representative).unwrap();
            let mut inlet = batch[0].1.clone();
            inlet.watts = watts;
            inlet.row = index;
            batch.push((row.sol.mechanic, inlet));
            continue;
        }
        by_device.insert(machine, (row.mechanic, row.sol.mechanic));
        let mut candidates = vec![];
        let mut incompatible = false;
        for (&id, pool) in &pools {
            if !accepts(key, &pool.energy) || pool.share(key) <= 0. {
                continue;
            }
            if replay(row, ctx, key, power, pool).is_none() {
                incompatible = true;
                continue;
            }
            candidates.push(id);
            by_energy
                .entry(pool.energy.clone())
                .or_default()
                .push(row.sol.mechanic);
        }
        let inlet = FluidInlet {
            energy: key.clone(),
            watts,
            row: index,
            sources: candidates.into(),
            has_abstract_supply: unknown.contains(key),
            incompatible,
        };
        pending.insert(row.sol.mechanic, vec![(row.sol.mechanic, inlet)]);
    }

    let mut groups = vec![];
    while let Some(&id) = pending.keys().next() {
        let mut inlets = BTreeMap::new();
        let mut members = BTreeSet::new();
        let mut todo = vec![id];
        while let Some(id) = todo.pop() {
            let Some(batch) = pending.remove(&id) else {
                continue;
            };
            for &source in batch[0].1.sources.iter() {
                members.insert(source);
                if let Some(others) = by_energy.remove(&pools[&source].energy) {
                    todo.extend(others);
                }
            }
            inlets.extend(batch);
        }
        let supplies = members
            .into_iter()
            .map(|id| (id, pools.remove(&id).unwrap()))
            .collect();
        let group = FluidFuelGroup { inlets, supplies };
        // Only a sole compatible grade is a fact of the demand. The
        // assumption that a row cannot be split is a layout policy.
        if group
            .inlets
            .values()
            .all(|i| i.sources.len() == 1 && !i.has_abstract_supply)
        {
            match group.whole_rows() {
                Ok(draws) => {
                    group.apply(rows, ctx, &draws, assignments)?;
                    continue;
                }
                Err(error) if witness.is_none() => return Err(error),
                Err(_) => {}
            }
        }
        groups.push(group);
    }
    Ok(groups)
}

#[test]
fn fluid_energy_filters_are_directional_and_fuel_is_not_heat() {
    let heat = |name: &str| DualVar::FluidHeat {
        filter: name.into(),
    };
    let fuel = |name: &str| DualVar::FluidFuel {
        filter: name.into(),
    };
    assert!(accepts(&heat(""), &heat("steam")));
    assert!(accepts(&fuel("oil"), &fuel("oil")));
    assert!(!accepts(&heat("steam"), &heat("")));
    assert!(!accepts(&fuel("oil"), &fuel("water")));
    assert!(!accepts(&fuel(""), &heat("steam")));
    assert!(!accepts(&heat("oil"), &fuel("oil")));
}
