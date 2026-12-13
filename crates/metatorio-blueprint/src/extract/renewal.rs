//! A renewable ingredient may be its own input and spoil into a unit.
//! Sharing one return network between several high-throughput columns
//! can strand eggs while their downstream machines run out of fuel.
//! Size the supporting rows for the rounded catalyst machines, isolate
//! overloaded inputs, then restore the exact LP work on each line.
use super::{
    BranchSpec, BusPlan, FluidPortRegistry, balance, cold_start, lines, optimize_branch_order,
    recycling, scaled_branch, split_high_throughput_branches,
};
use crate::LayoutOptions;
use metatorio_data::store::PrototypeStore;
use std::collections::BTreeMap;

pub(super) fn reserve(
    split_branches: &mut [BranchSpec],
    raw_dem: &BTreeMap<String, f64>,
    proto_meta: &FluidPortRegistry,
) {
    // Near-saturated fresh intermediates cannot replenish a spoiled batch
    // before a downstream burner runs dry. Only add capacity in networks
    // actually using a perishable item as their own input and product.
    if split_branches.iter().any(|b| {
        b.item_outputs.iter().any(|(k, _)| {
            proto_meta.spoil_result(k).is_some() && b.item_inputs.iter().any(|(i, _)| i == k)
        })
    }) {
        for b in split_branches {
            if b.item_outputs
                .iter()
                .any(|(k, _)| proto_meta.spoil_result(k).is_some() && raw_dem.contains_key(k))
                && !b.is_spoil_buffer
                && !b.is_direct_drop
                && b.beacon.is_none()
                && b.item_inputs.len() <= 4
            {
                b.machine_count = b
                    .machine_count
                    .max((b.exact_machines / 0.9 - 1e-9).ceil() as usize);
            }
        }
    }
}

pub(crate) fn refresh_seeds(plan: &mut BusPlan, store: &PrototypeStore) {
    for component in &mut plan.cold_start_loops {
        component.seeds.clear();
        cold_start::plan_seeds(component, &plan.branches, store);
    }
}

pub(crate) fn isolate(
    raw: &[BranchSpec],
    plan: &BusPlan,
    ports: &FluidPortRegistry,
    options: &LayoutOptions,
) -> Option<(BusPlan, usize)> {
    if plan.cold_start_loops.is_empty()
        || plan.cold_start_loops.iter().any(|c| c.seeds.is_empty())
        || !plan.overflow_items.is_empty()
        || !plan.overflow_fluids.is_empty()
        || !plan.terrain_demand_fluids.is_empty()
        || plan
            .target_outputs
            .iter()
            .any(|(k, _)| k.starts_with("fluid:"))
        || options.belt_stack_size > 1
        || raw.iter().any(|b| b.is_spoil_buffer || b.beacon.is_some())
    {
        return None;
    }
    let mut candidates = raw.iter().filter(|b| {
        b.item_outputs.iter().any(|(k, out)| {
            ports.spoils_without_item(k)
                && b.item_inputs
                    .iter()
                    .any(|(i, r)| i == k && *out >= 2. * r - 1e-8)
        })
    });
    let catalyst = candidates.next()?;
    if candidates.next().is_some() || catalyst.exact_machines <= 0. {
        return None;
    }
    let speed = options.effective_belt_spec().items_per_sec;
    // Leave pickup gaps on the working lane. A copy gets a separate
    // return only when that inlet no longer fits on a single lane.
    let capacity = 0.95 * crate::belt_lanes::lane_capacity(speed);
    let load = catalyst
        .item_inputs
        .iter()
        .map(|(_, d)| *d)
        .fold(0., f64::max);
    if load <= 0. || capacity <= 0. {
        return None;
    }
    let copies = (load / capacity - 1e-9).ceil().max(1.) as usize;
    if copies > lines::MAX_LINES || copies > 1 && (options.single_bus || options.keep_bus_straight)
    {
        return None;
    }
    let exact = catalyst.exact_machines / copies as f64;
    let headroom = ((exact - 1e-9).ceil().max(1.) / exact).min(capacity * copies as f64 / load);
    if headroom > 2.0 + 1e-8 {
        return None;
    }
    let share = headroom / copies as f64;
    let mut line = plan.clone();
    for (_, r) in line
        .external_items
        .iter_mut()
        .chain(&mut line.external_fluids)
        .chain(&mut line.bus_items)
        .chain(&mut line.bus_fluids)
        .chain(&mut line.target_outputs)
        .chain(&mut line.terrain_demand_items)
    {
        *r /= copies as f64;
        if *r <= 1e-6 {
            return None;
        }
    }
    // Imported fruit and water can stand in for planting and pumping.
    // Seed exports go back to those farms. Each isolated copy owes its
    // share; the joined plan keeps the undivided farm totals.
    for source in &mut line.converted_terrain_mechanics {
        source.amount /= copies as f64;
        for (_, rate) in source
            .converted_outputs
            .iter_mut()
            .chain(&mut source.converted_inputs)
        {
            *rate /= copies as f64;
        }
    }
    let support: Vec<_> = raw
        .iter()
        .map(|b| {
            let count = (b.exact_machines * share - 1e-9).ceil().max(1.) as usize;
            scaled_branch(b, share, count)
        })
        .collect();
    let demand = support
        .iter()
        .flat_map(|b| b.item_inputs.iter().cloned())
        .collect();
    let ext: Vec<_> = line.external_items.iter().map(|(k, _)| k.clone()).collect();
    let mut parts = split_high_throughput_branches(support, &ext, ports, speed, options);
    reserve(&mut parts, &demand, ports);
    let input = line.external_items.iter().cloned().collect();
    let mut exit: BTreeMap<_, _> = line.target_outputs.iter().cloned().collect();
    for (key, rate) in &line.terrain_demand_items {
        *exit.entry(key.clone()).or_default() += rate;
    }
    let (order, initial_cost, _) = optimize_branch_order(&parts, &input, &exit, ports, speed);
    let order = recycling::upstream_first(&parts, order);
    line.branches = order
        .into_iter()
        .enumerate()
        .map(|(idx, i)| {
            let b = &parts[i];
            let mut local = scaled_branch(b, headroom.recip(), b.machine_count);
            local.index = idx;
            local
        })
        .collect();
    line.bus_opt.initial_cost = initial_cost;
    // The supporting rows still produce at their installed rate on
    // startup. Express the same lane budget in nominal units. Restoring
    // the LP quantities without this step can collapse two required
    // nutrient lanes into one just below the channel boundary.
    balance::rebuild(
        &mut line,
        ports,
        speed,
        crate::bus_opt::Allocation::Reserve(headroom),
    );
    Some((line, copies))
}
