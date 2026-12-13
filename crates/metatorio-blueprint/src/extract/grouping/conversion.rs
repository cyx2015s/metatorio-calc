//! Keep different fluid routes to one intermediate independent. For
//! example, solid fuel from gas and from light oil can each supply a
//! fraction of the final assemblers. When they instead compete at a
//! priority merge, one blocked outlet can stop the entire refinery.
use super::{
    Allocation, BranchSpec, BusPlan, EPS, FluidPortRegistry, LayoutOptions, balance, same_process,
    scaled_branch, split_high_throughput_branches,
};

pub(super) fn paired(
    plan: &BusPlan,
    ports: &FluidPortRegistry,
    options: &LayoutOptions,
) -> Option<BusPlan> {
    // A closed conversion chain has exactly one solid intermediate.
    // All of its sources have independent fluid inputs and no other
    // products. Leave mixed input factories and feedback loops alone.
    if !plan.external_items.is_empty()
        || !plan.terrain_demand_items.is_empty()
        || !plan.overflow_items.is_empty()
        || !plan.overflow_fluids.is_empty()
        || !plan.cold_start_loops.is_empty()
        || options.belt_stack_size != 1
    {
        return None;
    }
    let sink = plan.branches.iter().find(|b| !b.item_inputs.is_empty())?;
    let [(key, per_column)] = sink.item_inputs.as_slice() else {
        return None;
    };
    let target = |item: &str| plan.target_outputs.iter().any(|(k, _)| k == item);
    if *per_column <= EPS
        || sink.fluid_inputs.is_empty()
        || !sink.fluid_outputs.is_empty()
        || sink.item_outputs.len() != 1
        || !target(&sink.item_outputs[0].0)
        || target(key)
    {
        return None;
    }

    let mut other = Vec::new();
    let mut supply = Vec::new();
    let mut fluid_rows = Vec::new();
    let mut demand = 0.;
    for b in &plan.branches {
        if b.beacon.is_some()
            || b.is_direct_drop
            || b.is_spoil_buffer
            || !b.catalyst_items.is_empty()
            || b.item_outputs
                .iter()
                .any(|(k, _)| ports.spoil_ticks(k).is_some())
        {
            return None;
        }
        if !b.item_inputs.is_empty() {
            if !same_process(sink, b) {
                return None;
            }
            demand += b.item_inputs[0].1;
        } else if b.item_outputs.is_empty() {
            fluid_rows.push(b.clone());
        } else {
            let [(out, rate)] = b.item_outputs.as_slice() else {
                return None;
            };
            if !b.fluid_outputs.is_empty() || b.fluid_inputs.is_empty() || *rate <= EPS {
                return None;
            }
            if out == key {
                supply.push(b);
            } else if target(out) {
                other.push(b.clone());
            } else {
                return None;
            }
        }
    }
    let first = supply.first()?;
    if !supply.iter().any(|b| b.recipe != first.recipe)
        || (supply.iter().map(|b| b.item_outputs[0].1).sum::<f64>() - demand).abs() > EPS
        || !super::super::height::can_change_columns(plan, ports)
    {
        return None;
    }

    // Draw independent exports on the other side of the fluid sources
    // so their pipes don't have to traverse the whole conversion line.
    // Serve rows that don't draw the sink's own fluid first.
    let shared = |b: &&BranchSpec| {
        b.fluid_inputs
            .iter()
            .any(|(fluid, _)| sink.fluid_inputs.iter().any(|(k, _)| k == fluid))
    };
    supply.sort_by_key(shared);
    let speed = options.effective_belt_spec().items_per_sec;
    let mut rows = other;
    rows.extend(fluid_rows);
    for b in supply {
        let share = b.item_outputs[0].1 / per_column;
        let n = (sink.exact_machines * share - 1e-9).ceil().max(1.) as usize;
        let batch = scaled_branch(sink, share, n);
        rows.push(b.clone());
        rows.extend(split_high_throughput_branches(
            vec![batch],
            &[],
            ports,
            speed,
            options,
        ));
    }
    for (i, b) in rows.iter_mut().enumerate() {
        b.index = i;
    }
    let mut paired = plan.clone();
    paired.branches = rows;
    balance::rebuild(&mut paired, ports, speed, Allocation::Local);
    Some(paired)
}
