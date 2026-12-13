//! The third ingredient normally crosses the output belt on long arms.
//! A fast beaconed row can outgrow that feed long before the belt fills.
//! Bring the ingredient one tile closer at each pickup, with the output
//! crossing underneath in the opposite direction.
use super::{BeltSpec, BranchSpec, Direction, GridBuilder, LayoutError, LayoutOptions};
use crate::FluidPortRegistry;

fn fast_hand<'a>(ports: &'a FluidPortRegistry, opt: &'a LayoutOptions) -> Option<&'a str> {
    let bulk = ports
        .arm(1, "bulk-inserter")
        .or_else(|| ports.arm(1, &opt.inserter_name))?;
    let stack = opt
        .output_inserter_name
        .as_deref()
        .filter(|s| opt.belt_stack_size > 1 && ports.inserter_reach(s) == Some(1));
    Some(
        stack
            .filter(|s| {
                ports.arm_rate(s, opt.tech_bonuses) > ports.arm_rate(bulk, opt.tech_bonuses)
            })
            .unwrap_or(bulk),
    )
}

/// Match the side reservations used at placement, including recipe-specific
/// fluid boxes. A fluid port takes a tile even if it carries little flow.
pub(super) fn west_pipes(branch: &BranchSpec, fluid_ports: &FluidPortRegistry) -> Vec<i32> {
    let (mw, mh) = branch.footprint;
    branch
        .fluid_inputs
        .iter()
        .enumerate()
        .filter_map(|(fi, (fnm, _))| {
            fluid_ports.input_port_for_recipe(&branch.machine, &branch.recipe, fnm, fi)
        })
        .chain(
            branch
                .fluid_outputs
                .iter()
                .enumerate()
                .filter_map(|(fi, (fnm, _))| {
                    fluid_ports.output_port_for_recipe(&branch.machine, &branch.recipe, fnm, fi)
                }),
        )
        .filter(|p| p.direction == Direction::West)
        .map(|p| {
            crate::fluid_ports::external_pipe_tile(0, 0, mw, mh, Direction::North, p)
                .0
                .1
        })
        .collect()
}

fn regular(b: &BranchSpec, ports: &FluidPortRegistry) -> bool {
    b.beacon.is_some()
        && b.footprint.1 >= 3
        && !b.is_direct_drop
        && !b.is_spoil_buffer
        && b.catalyst_items.is_empty()
        && b.item_outputs.len() <= 1
        && (!b.item_outputs.is_empty() || !b.item_inputs.is_empty())
        && b.item_inputs.len() <= 4
        && !b
            .item_inputs
            .iter()
            .chain(&b.item_outputs)
            .any(|(k, _)| ports.spoil_ticks(k).is_some())
        && ports
            .recipe_output_stats(&b.recipe)
            .is_none_or(|s| s.var_per_craft <= 1e-9)
}

pub(super) fn pickup<'a>(
    b: &BranchSpec,
    ports: &'a FluidPortRegistry,
    opt: &'a LayoutOptions,
) -> Option<&'a str> {
    if b.item_inputs.len() != 3
        || b.item_outputs.len() != 1
        || !regular(b, ports)
        || !b.fluid_inputs.is_empty()
        || !b.fluid_outputs.is_empty()
        || opt.effective_belt_spec().max_underground_span() < 2
    {
        return None;
    }
    let long = ports.arm(2, &opt.long_inserter_name)?;
    let short = fast_hand(ports, opt)?;
    let demand = b.item_inputs[2].1 / b.machine_count.max(1) as f64;
    let old = ports.arm_rate(long, opt.tech_bonuses);
    (demand > old + 1e-6 && ports.arm_rate(short, opt.tech_bonuses) > old).then_some(short)
}

/// Distribute a column's original solved rates over enough actual machines.
/// The east side has to support both infeed and output. Only the integer
/// placement count can change here, never the recipe or material balance.
pub(crate) fn size_row(b: &mut BranchSpec, ports: &FluidPortRegistry, opt: &LayoutOptions) {
    if !regular(b, ports) {
        return;
    }
    let Some(arm) = fast_hand(ports, opt) else {
        return;
    };
    let short = ports.arm_rate(arm, opt.tech_bonuses);
    if short <= 0. {
        return;
    }
    let west: f64 = b.item_inputs.iter().take(2).map(|(_, r)| r).sum();
    let far: f64 = b.item_inputs.iter().skip(2).map(|(_, r)| r).sum();
    let out = b.item_outputs.first().map_or(0., |p| p.1);
    let height = b.footprint.1 as usize;
    // At least one slot must remain available to the power grid in
    // dense rows. A gapped machine can use its entire side.
    let dense = b
        .beacon
        .as_ref()
        .and_then(|t| t.geometry)
        .is_some_and(|g| g.machine_pitch == b.footprint.1);
    let slots = height - usize::from(dense);
    let required = |rate: f64, cap: f64| (rate / cap - 1e-9).ceil().max(1.) as usize;
    let mut unavailable = west_pipes(b, ports);
    unavailable.sort_unstable();
    unavailable.dedup();
    let west_slots = slots.saturating_sub(unavailable.len()).max(1);
    let mut n = b
        .machine_count
        .max(required(west, short * west_slots as f64));
    // For skewed two-lane deliveries a filtered arm is dedicated to
    // the minority ingredient. It cannot count toward the other lane.
    if west_slots >= 3 && b.item_inputs.len() >= 2 && ports.can_filter(arm) {
        let (major, minor) = (b.item_inputs[0].1, b.item_inputs[1].1);
        if major > minor && minor > 0. {
            n = n.max(required(major, short * (west_slots - 1) as f64));
        }
    }
    if far <= 0. {
        n = n.max(required(out, short * slots as f64));
    } else if pickup(b, ports, opt).is_some() {
        n = n
            .max(required(far, short))
            .max(required(out, short * (slots - 1) as f64));
    } else if let Some(extended) = ports.arm(2, &opt.long_inserter_name) {
        let long = ports.arm_rate(extended, opt.tech_bonuses);
        if long > 0. {
            let pairs = (1..slots).map(|inputs| {
                required(far, long * inputs as f64)
                    .max(required(out, short * (slots - inputs) as f64))
            });
            if let Some(best) = pairs.min() {
                n = n.max(best);
            }
        }
    }
    b.machine_count = n;
}

/// Coordinates run down the machine column. The inside half of the
/// southbound splitter is a pickup pocket. The other half feeds the
/// next machine. A northbound tunnel carries the finished product past
/// both halves without crossing the ingredient.
pub(super) fn place(
    grid: &mut GridBuilder,
    spec: &BeltSpec,
    x: i32,
    entry: i32,
    end: i32,
    starts: impl Iterator<Item = i32>,
) -> Result<(), LayoutError> {
    use Direction::{North, South};
    let mut y = entry;
    for top in starts {
        while y < top {
            grid.place_belt_spec(spec, x, y, North)?;
            grid.place_belt_spec(spec, x + 1, y, South)?;
            y += 1;
        }
        grid.place_underground_spec(spec, x, top, North, "output")?;
        grid.place_belt_spec(spec, x + 1, top, South)?;
        grid.place_rect(&spec.splitter_name, x, top + 1, 2, 1, Some(South), |_| {})?;
        grid.place_underground_spec(spec, x, top + 2, North, "input")?;
        y = top + 3;
        if y < end {
            grid.place_belt_spec(spec, x + 1, y - 1, South)?;
        }
    }
    for row in y..end {
        grid.place_belt_spec(spec, x, row, North)?;
    }
    Ok(())
}
