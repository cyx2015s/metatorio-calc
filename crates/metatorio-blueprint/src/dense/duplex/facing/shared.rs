//! Independent products can use a single common ingredient. Each product
//! keeps its own two-sided discharge. Only the shared input crosses rows.
use super::{
    Assembly, BeltSpec, Candidate, Demand, EPS, East, GridBuilder, Inlet, North, Parts, Pattern,
    SPACINGS, South, pattern,
};

pub(super) fn search(
    name: &str,
    demand: &Demand,
    parts: &Parts<'_>,
    consider: &mut impl FnMut(Result<Candidate, String>),
) {
    let n = demand.nodes.len();
    // With one private ingredient and one unique product per recipe
    // these counts exclude internal transfers and duplicate terminals.
    if n < 2
        || demand.inputs.len() != n + 1
        || demand.outputs.len() != n
        || demand.nodes.iter().any(|node| node.inputs.len() != 2)
        || demand
            .nodes
            .iter()
            .map(|node| node.machine_count)
            .sum::<usize>()
            > 1024
    {
        return;
    }
    let Some((common, rate)) = demand.inputs.iter().find(|(key, rate)| {
        *rate <= parts.speed + EPS
            && demand
                .nodes
                .iter()
                .all(|node| node.inputs.iter().any(|p| &p.0 == key))
    }) else {
        return;
    };
    let mut rows = Vec::with_capacity(n);
    for node in &demand.nodes {
        let Some(mut row) = pattern(node, parts) else {
            // With only short arms, put the two mixed feeds outside
            // and the common product belt between the machines.
            if parts.options.belt_stack_size == 1
                && parts.options.effective_belt_spec().max_underground_gap >= 3
            {
                for phase in 0..3 {
                    if let Some(result) = mirrored(name, demand, parts, common, *rate, phase) {
                        consider(result);
                    }
                }
            }
            return;
        };
        // The common ingredient need not be the smaller one in every recipe.
        row.runs.primary = usize::from(node.inputs[0].0 == *common);
        rows.push(row);
    }
    for spacing in SPACINGS {
        for row in &mut rows {
            row.spacing = spacing;
        }
        consider(build(name, demand, parts, &rows, common, *rate));
    }
}

fn build(
    name: &str,
    demand: &Demand,
    parts: &Parts<'_>,
    rows: &[Pattern<'_>],
    common: &str,
    rate: f64,
) -> Result<Candidate, String> {
    let mut a = Assembly::new(name, demand);
    let (mut width, mut height) = (0, 0);
    for (i, row) in rows.iter().enumerate() {
        let (w, h) = row.place(&mut a, Inlet::Shared, height, i + 1 < rows.len())?;
        width = width.max(w);
        height += h;
    }
    finish(a, demand, parts, width, height, common, rate)
}

fn finish(
    mut a: Assembly,
    demand: &Demand,
    parts: &Parts<'_>,
    width: i32,
    height: i32,
    common: &str,
    rate: f64,
) -> Result<Candidate, String> {
    let s = parts.options.effective_belt_spec();
    for port in &mut a.report.item_ports {
        if port.output {
            // Extend only the final two-lane outlet of each shorter bank.
            for x in port.x + 1..width {
                a.grid
                    .place_belt_spec(&s, x, port.y, East)
                    .map_err(|e| e.to_string())?;
            }
            port.x = width - 1;
        } else if port.resource == common {
            port.rate = rate;
        }
    }
    a.finish(demand, parts, width, height)
}

fn mirrored(
    name: &str,
    demand: &Demand,
    parts: &Parts<'_>,
    common: &str,
    rate: f64,
    phase: i32,
) -> Option<Result<Candidate, String>> {
    use super::super::{Style, build, pickup};
    let s = parts.options.effective_belt_spec();
    let mut a = Assembly::new(name, demand);
    let (mut width, mut top) = (0, 0);
    for (i, node) in demand.nodes.iter().enumerate() {
        let n = node.machine_count;
        if n < 2
            || node.footprint.0 < 2
            || node.footprint.1 < 2
            || node.is_direct_drop
            || node.has_return()
            || !node.fluid_inputs.is_empty()
            || node.perishable(parts.ports)
            || node
                .inputs
                .iter()
                .chain(&node.outputs)
                .any(|p| p.1 * n.div_ceil(2) as f64 > 0.5 * parts.speed * n as f64 + EPS)
        {
            return None;
        }
        let [(item, output)] = node.outputs.as_slice() else {
            return None;
        };
        let input = pickup(node, 1. / n as f64, parts)?;
        let (unload, 1) = parts.hands(1, true, item, output / n as f64)? else {
            return None;
        };
        let mut bank = Assembly::new(name, demand);
        let (w, h) = build(
            &mut bank,
            node,
            parts,
            Style::Mirror,
            [input, unload],
            phase,
        )
        .ok()?;
        let shift = a.grid.stamp(&bank.grid, 2, top).ok()?;
        a.machines.extend(
            bank.machines
                .into_iter()
                .map(|(id, w, h)| (id + shift, w, h)),
        );
        for (mut b, mut r) in bank
            .plan
            .branches
            .into_iter()
            .zip(bank.report.branch_layouts)
        {
            b.index = a.plan.branches.len();
            r.x_start += 2;
            r.x_end += 2;
            r.machine_rows = r.machine_rows.map(|(lo, hi)| (lo + top, hi + top));
            a.plan.branches.push(b);
            a.report.branch_layouts.push(r);
        }
        width = width.max(w + 2);
        let (private, bulk) = &node.inputs[usize::from(node.inputs[0].0 == common)];
        a.terminal(private, *bulk, false, w + 2, top + 2);
        a.terminal(item, *output, true, w + 2, top + h / 2);
        // Both recipes can read either side of the local mixed feed.
        // Cross the first input in the spare two columns of the header.
        for x in 0..2 {
            a.grid.place_belt_spec(&s, x, top + 2, East).ok()?;
        }
        if i == 0 {
            a.terminal(common, rate, false, w + 2, top + 4);
            a.grid.place_belt_spec(&s, 0, top + 4, East).ok()?;
            a.grid.place_belt_spec(&s, 1, top + 4, South).ok()?;
        } else {
            a.grid.place_belt_spec(&s, 0, top, South).ok()?;
            for (k, kind) in [(1, "input"), (3, "output")] {
                a.grid
                    .place_underground_spec(&s, 0, top + k, South, kind)
                    .ok()?;
            }
            a.grid.place_belt_spec(&s, 0, top + 4, South).ok()?;
        }
        let more = i + 1 < demand.nodes.len();
        let col = i32::from(i == 0);
        for y in top + 5..top + h - 4 {
            a.grid.place_belt_spec(&s, col, y, South).ok()?;
        }
        if more {
            a.grid
                .place_rect(&s.splitter_name, 0, top + h - 4, 2, 1, Some(South), |_| {})
                .ok()?;
            for y in top + h - 3..top + h {
                a.grid.place_belt_spec(&s, 0, y, South).ok()?;
            }
        } else {
            a.grid.place_belt_spec(&s, 0, top + h - 4, South).ok()?;
            a.grid.place_belt_spec(&s, 0, top + h - 3, East).ok()?;
        }
        a.grid.place_belt_spec(&s, 1, top + h - 3, East).ok()?;
        top += h;
    }
    Some(finish(a, demand, parts, width, top, common, rate))
}

/// Take one branch before the private input, then pass the rest under it.
/// The splitter preserves both lanes. The opposed side-loads put the two
/// ingredients on distinct lanes of the local pickup belt.
pub(super) fn single_header(
    grid: &mut GridBuilder,
    s: &BeltSpec,
    top: i32,
    height: i32,
    feed: i32,
    more: bool,
) -> Result<(), String> {
    let mut belt = |x, y, d| {
        grid.place_belt_spec(s, x, top + y, d)
            .map(|_| ())
            .map_err(|e| e.to_string())
    };
    if top == 0 {
        belt(0, feed - 3, East)?;
        belt(1, feed - 3, South)?;
    } else {
        let turn = if more { feed - 2 } else { feed - 1 };
        for y in 0..turn {
            belt(0, y, South)?;
        }
        if !more {
            belt(0, turn, East)?;
        }
    }
    belt(1, feed - 1, South)?;
    belt(1, feed, East)?;
    belt(0, feed + 1, East)?;
    belt(1, feed + 1, North)?;
    if more {
        belt(0, feed - 1, South)?;
        for y in feed + 3..height {
            belt(0, y, South)?;
        }
        grid.place_rect(
            &s.splitter_name,
            0,
            top + feed - 2,
            2,
            1,
            Some(South),
            |_| {},
        )
        .map_err(|e| e.to_string())?;
        for (y, kind) in [(feed, "input"), (feed + 2, "output")] {
            grid.place_underground_spec(s, 0, top + y, South, kind)
                .map_err(|e| e.to_string())?;
        }
    }
    Ok(())
}
