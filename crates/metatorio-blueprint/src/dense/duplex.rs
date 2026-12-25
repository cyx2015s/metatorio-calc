//! Two ingredients on opposite lanes, picked by the same hand. Keep
//! both inlets, the internal transfers and all exports inside the bounds.
//! A one-ingredient consumer can continue along the collection belt.
use super::*;
use Direction::{East, North, South, West};

pub(super) mod facing;
mod handoff;
mod parallel;

const EPS: f64 = 1e-8;
type Inlets = [((i32, i32), Direction); 2];

#[derive(Clone, Copy, PartialEq)]
enum Style {
    // Feed one row from a compact side-load at its first receiver.
    Single,
    // Bring the two halves of a single row to opposite sides of one outlet.
    Converge,
    // Share one inlet belt down the middle, merge the outside drops at the end.
    Fold,
    // Split both raw materials inside the boundary. Each row unloads on
    // its own side of the central belt, up to a full belt of product.
    Mirror,
    // Reserve a whole producer row for an independent export. Its load
    // and that of the internal row need not be equal.
    Divided(f64),
}

fn pickup<'a>(node: &demand::Node, share: f64, parts: &Parts<'a>) -> Option<&'a str> {
    let [(a, ra), (b, rb)] = node.inputs.as_slice() else {
        return None;
    };
    let name = parts.options.inserter_name.as_str();
    parts
        .can_share(name, [(a, ra * share), (b, rb * share)], 1.)
        .then_some(name)
}

pub(super) fn search(
    name: &str,
    demand: &Demand,
    parts: &Parts<'_>,
    consider: &mut impl FnMut(Result<Candidate, String>),
) {
    let [node, rest @ ..] = demand.nodes.as_slice() else {
        return;
    };
    let [(a, ra), (b, rb)] = node.inputs.as_slice() else {
        return;
    };
    let [(product, output)] = node.outputs.as_slice() else {
        return;
    };
    let n = node.machine_count;
    if n == 0
        || n > 512
        || node.is_direct_drop
        || node.has_return()
        || !node.fluid_inputs.is_empty()
        || !demand.surplus.is_empty()
        || node.footprint.0 < 2
        || node.footprint.1 < 2
        || parts.options.belt_stack_size != 1
        || parts.ports.spoil_ticks(a).is_some()
        || parts.ports.spoil_ticks(b).is_some()
    {
        return;
    }
    if demand.outputs.len() >= 2 {
        parallel::search(name, demand, parts, consider);
    }
    if let [next] = rest {
        handoff::search(name, demand, [node, next], parts, consider);
    }
    let half = parts.speed / 2.;
    let mut styles = vec![Style::Single, Style::Fold, Style::Mirror];
    if rest.is_empty() && n >= 2 {
        styles.insert(0, Style::Converge);
    }
    let downstream = match rest {
        [] => None,
        [next]
            if !next.is_direct_drop
                && !next.has_return()
                && next.machine_count > 0
                && next.machine_count <= 512
                && next.outputs.len() == 1
                && next.outputs[0].1 <= half + EPS =>
        {
            let [(key, used)] = next.inputs.as_slice() else {
                return;
            };
            if key != product || *used <= EPS || *used > output + EPS {
                return;
            }
            let export = output - used;
            if export > EPS {
                styles = vec![Style::Divided(export / output)];
            }
            Some(next)
        }
        _ => return,
    };
    for style in styles {
        if !matches!(style, Style::Single | Style::Converge) && n < 3
            || style == Style::Fold && downstream.is_some()
        {
            continue;
        }
        let larger = n.div_ceil(2) as f64 / n as f64;
        let peak = ra.max(*rb).max(*output);
        let lane_load = match style {
            Style::Divided(r) => peak * r.max(1. - r),
            Style::Mirror => peak * larger,
            Style::Fold | Style::Converge => ra.max(*rb).max(*output * larger),
            Style::Single => peak,
        };
        if lane_load > half + EPS
            || matches!(style, Style::Mirror | Style::Divided(_))
                && parts.options.effective_belt_spec().max_underground_gap < 3
        {
            continue;
        }
        // Size the hand for both ingredients, including the busier row
        // after an export has been separated from internal consumption.
        let per_machine = match style {
            Style::Divided(r) => [r, 1. - r]
                .into_iter()
                .map(|v| v / count(node, v) as f64)
                .fold(0.0, f64::max),
            _ => 1. / n as f64,
        };
        let Some(hand) = pickup(node, per_machine, parts) else {
            continue;
        };
        let Some((unload, 1)) = parts.hands(1, true, product, output * per_machine) else {
            continue;
        };
        for offset in 0..3 {
            let mut assembly = Assembly::new(name, demand);
            let (w, h) = match build(&mut assembly, node, parts, style, [hand, unload], offset) {
                Ok(size) => size,
                Err(e) => {
                    consider(Err(e));
                    continue;
                }
            };
            let y = node.footprint.1 + 3;
            if let Some(next) = downstream {
                let split = matches!(style, Style::Divided(_));
                let Some(n) = row_size(next, parts) else {
                    continue;
                };
                for rows in 1..=2.min(n) {
                    if split && rows > 1 {
                        continue;
                    }
                    let mut trial = assembly.clone();
                    let route = continue_row(
                        &mut trial,
                        next,
                        parts,
                        (w, y + i32::from(split)),
                        n,
                        rows,
                        split,
                    )
                    .and_then(|end| trial.finish(demand, parts, end, h));
                    consider(route);
                }
            } else {
                if style != Style::Converge {
                    let outlet = if style == Style::Fold { 2 * y } else { y };
                    assembly.terminal(product, *output, true, w, outlet);
                }
                consider(assembly.finish(demand, parts, w, h));
            }
        }
    }
}

fn count(node: &demand::Node, share: f64) -> usize {
    (node.exact_machines * share - EPS).ceil().max(1.) as usize
}

/// A slow pickup may require more hands than one side of the
/// consumer can fit. Round up to the first sufficient machine count
/// before trying to pair every producer with a dedicated consumer.
fn row_size(node: &demand::Node, parts: &Parts<'_>) -> Option<usize> {
    let mut n = node.machine_count;
    let w = usize::try_from(node.footprint.0).ok().filter(|&w| w > 0)?;
    for (out, (key, rate)) in [(false, &node.inputs[0]), (true, &node.outputs[0])] {
        let (_, hands) = parts.hands(1, out, key, *rate)?;
        n = n.max((hands as usize).div_ceil(w));
    }
    (n <= 512).then_some(n)
}

/// Attach the next operation to the actual discharge. A full belt can
/// feed both banks. Their product collects around the far end into a
/// single exit. When the other upstream row has a dedicated customer
/// outside the factory, leave the opposite face for its own outlet.
fn continue_row(
    assembly: &mut Assembly,
    node: &demand::Node,
    parts: &Parts<'_>,
    (start, y): (i32, i32),
    n: usize,
    rows: usize,
    separate: bool,
) -> Result<i32, String> {
    let (w, h) = node.footprint;
    let hands = [false, true].map(|out| {
        let (item, rate) = if out {
            &node.outputs[0]
        } else {
            &node.inputs[0]
        };
        parts
            .hands(1, out, item, rate / n as f64)
            .filter(|&(_, m)| m <= w)
    });
    let [Some(pick), Some(drop)] = hands else {
        return Err("下道工序机械臂容量不足".into());
    };
    let spec = parts.options.effective_belt_spec();
    let span = n.div_ceil(rows);
    let gap = i32::from(pick.1.max(drop.1) == w);
    let end = start + span as i32 * (w + gap) - gap;
    for (i, m) in [span, n - span].into_iter().take(rows).enumerate() {
        let dy = if i == 0 && !separate { -1 } else { 1 };
        let row = pack::Row {
            node,
            share: m as f64 / n as f64,
            x: (0..m).map(|j| start + j as i32 * (w + gap)).collect(),
            y: if dy < 0 { y - h - 1 } else { y + 2 },
        };
        assembly.group(&row, 0, None, false)?;
        for x in row.x {
            for ((arm, num), level) in [(pick, 1), (drop, h + 2)] {
                for k in 0..num {
                    assembly
                        .grid
                        .place_rect(
                            arm,
                            x + w - 1 - k,
                            y + dy * level,
                            1,
                            1,
                            Some(if dy < 0 { South } else { North }),
                            |_| {},
                        )
                        .map_err(|e| e.to_string())?;
                }
            }
        }
    }
    let mut belt = |x, y, d| {
        assembly
            .grid
            .place_belt_spec(&spec, x, y, d)
            .map(|_| ())
            .map_err(|e| e.to_string())
    };
    let out = y + if separate { h + 3 } else { -h - 3 };
    for x in start..end {
        belt(x, y, East)?;
        belt(x, out, East)?;
    }
    let (tile, dir) = if rows == 2 {
        let lower = y + h + 3;
        belt(end, out, East)?;
        for v in out..lower {
            belt(end + 1, v, South)?;
        }
        for x in start + 1..=end + 1 {
            belt(x, lower, West)?;
        }
        belt(start, lower, South)?;
        ((start, lower), South)
    } else {
        ((end - 1, out), East)
    };
    let (item, rate) = &node.outputs[0];
    assembly.connector(item, *rate, true, tile, dir);
    Ok(end + 2 * i32::from(rows == 2))
}

fn build(
    assembly: &mut Assembly,
    node: &demand::Node,
    parts: &Parts<'_>,
    style: Style,
    hands: [&str; 2],
    offset: i32,
) -> Result<(i32, i32), String> {
    let n = node.machine_count;
    let (w, h) = node.footprint;
    let reach = h + 3;
    let separate = matches!(style, Style::Divided(_));
    let mirrored = style == Style::Mirror || separate;
    let folded = style == Style::Fold;
    let start = if mirrored { 3 } else { 1 };
    let rows = if matches!(style, Style::Single | Style::Converge) {
        1
    } else {
        2
    };
    let middle = start + (n / 2) as i32 * w - i32::from(offset == 0);
    let groups = if let Style::Divided(r) = style {
        [(count(node, r), r), (count(node, 1. - r), 1. - r)]
    } else {
        let m = n.div_ceil(rows);
        [(m, m as f64 / n as f64), (n - m, (n - m) as f64 / n as f64)]
    };
    let end = start + w * groups[0].0.max(groups[1].0) as i32;
    let height = reach * rows as i32 + 1 + i32::from(separate);
    for (i, (m, share)) in groups.into_iter().enumerate().take(rows) {
        let row = pack::Row {
            node,
            share,
            x: (0..m).map(|k| start + k as i32 * w).collect(),
            y: 2 + (reach + i32::from(separate)) * i as i32,
        };
        assembly.group(&row, 0, None, false)?;
        let upper = (i == 0) != folded;
        for x in row.x {
            for (input, arm) in [(true, hands[0]), (false, hands[1])] {
                let y = if input == upper { row.y - 1 } else { row.y + h };
                // Keep the corner clear for the first bend. The other
                // face is free to align its arms with adjacent pole holes.
                let x = if folded && input && x + w == end {
                    x
                } else if offset == 2 {
                    // Every third pickup comes one tile closer to the
                    // preceding pair so a small pole fits between them.
                    x + if (x - start) / w % 3 == 2 { 0 } else { w - 1 }
                } else {
                    x + if input || offset == 1 { w - 1 } else { 0 }
                };
                // Keep the side-loading junction between the drops.
                let x = x + i32::from(!input && style == Style::Converge && x == middle);
                assembly
                    .grid
                    .place_rect(
                        arm,
                        x,
                        y,
                        1,
                        1,
                        Some(if upper { North } else { South }),
                        |_| {},
                    )
                    .map_err(|e| e.to_string())?;
            }
        }
    }
    let s = parts.options.effective_belt_spec();
    let grid = &mut assembly.grid;
    let mut belt = |x, y, d| {
        grid.place_belt_spec(&s, x, y, d)
            .map(|_| ())
            .map_err(|e| e.to_string())
    };
    let inputs = match style {
        Style::Single | Style::Converge => {
            belt(0, 0, South)?;
            belt(0, 1, East)?;
            for y in 2..height {
                belt(0, y, North)?;
            }
            belt(1, 1, North)?;
            for x in start..end {
                belt(x, 0, East)?;
            }
            [((0, 0), South), ((0, reach), North)]
        }
        Style::Fold => {
            for (dy, d) in [(-1, South), (1, North)] {
                belt(0, reach + dy, East)?;
                belt(1, reach + dy, d)?;
            }
            // Leave a gap between the dead end and the product turn.
            for x in start..end - 1 {
                belt(x, reach, East)?;
            }
            // Run both collectors in the same direction. The top row
            // side-loads the near lane of the bottom belt. Reversing
            // the bottom belt would put both rows on the same lane.
            for x in start..end {
                belt(x, 0, East)?;
                belt(x, 2 * reach, East)?;
            }
            for y in 0..2 * reach {
                belt(end, y, South)?;
            }
            belt(end, 2 * reach, East)?;
            [((0, reach - 1), East), ((0, reach + 1), East)]
        }
        Style::Mirror | Style::Divided(_) => mirror_header(grid, &s, 0, height - 1, end)?,
    };
    if !folded {
        for x in start + offset.min(1) * (w - 1)..end {
            for y in reach..=reach + i32::from(separate) {
                let dir = if style != Style::Converge || x < middle {
                    East
                } else if x > middle {
                    West
                } else {
                    South
                };
                grid.place_belt_spec(&s, x, y, dir)
                    .map_err(|e| e.to_string())?;
            }
        }
    }
    for ((item, rate), (tile, dir)) in node.inputs.iter().zip(inputs) {
        assembly.connector(item, *rate, false, tile, dir);
    }
    if style == Style::Converge {
        let (item, rate) = &node.outputs[0];
        assembly.connector(item, *rate, true, (middle, reach), South);
    } else if let Style::Divided(r) = style {
        let (item, rate) = &node.outputs[0];
        assembly.connector(item, r * rate, true, (end - 1, reach), East);
    }
    Ok((end + i32::from(folded), height))
}

fn mirror_header(
    grid: &mut GridBuilder,
    s: &crate::BeltSpec,
    top: i32,
    last: i32,
    end: i32,
) -> Result<Inlets, String> {
    let bottom = last - top;
    let mut belt = |x, y, d| {
        grid.place_belt_spec(s, x, top + y, d)
            .map(|_| ())
            .map_err(|e| e.to_string())
    };
    // The inner branch of the upper splitter turns straight back
    // to the first row. Its other branch passes under the lower
    // inlet. The two opposite tunnels are in different columns.

    for (x, y, d) in [
        (0, 2, East),
        (1, 2, South),
        (1, 4, East),
        (2, 4, North),
        (2, 3, North),
        (2, 2, North),
        (0, bottom, East),
        (1, bottom, East),
        (0, bottom - 2, East),
        (2, bottom - 2, South),
        (2, bottom - 3, North),
        (2, bottom - 4, West),
        (1, 0, East),
    ] {
        belt(x, y, d)?;
    }
    for y in 4..bottom - 4 {
        belt(0, y, South)?;
    }
    for y in 6..=bottom - 4 {
        belt(1, y, North)?;
    }
    for (y, step, outer, inner) in [(0, 1, South, North), (bottom, -1, North, South)] {
        belt(2, y, outer)?;
        belt(2, y + step, East)?;
        belt(3, y + step, inner)?;
        for x in 3..end {
            belt(x, y, East)?;
        }
    }
    for (x, y, w, h, d) in [(0, 3, 2, 1, South), (1, bottom - 3, 1, 2, East)] {
        grid.place_rect(&s.splitter_name, x, top + y, w, h, Some(d), |_| {})
            .map_err(|e| e.to_string())?;
    }
    for (x, from, to, d) in [(0, bottom - 4, bottom - 1, South), (1, 5, 1, North)] {
        for (y, kind) in [(from, "input"), (to, "output")] {
            grid.place_underground_spec(s, x, top + y, d, kind)
                .map_err(|e| e.to_string())?;
        }
    }
    Ok([((0, top + 2), East), ((0, top + bottom - 2), East)])
}
