//! Two ingredients on opposite lanes, picked by the same hand. The three
//! arrangements keep both inlet belts and the single product exit in the
//! measured footprint. No special cases for furnaces or for specific items.
use super::*;
use Direction::{East, North, South, West};

const EPS: f64 = 1e-8;

#[derive(Clone, Copy, PartialEq)]
enum Style {
    // Feed one row from a compact side-load at its first receiver.
    Single,
    // Share one inlet belt down the middle, wrap the product around the end.
    Fold,
    // Split both raw materials inside the boundary. Each row unloads on
    // its own side of the central belt, up to a full belt of product.
    Mirror,
}

pub(super) fn search(
    name: &str,
    demand: &Demand,
    parts: &Parts<'_>,
    consider: &mut impl FnMut(Result<Candidate, String>),
) {
    let [node] = demand.nodes.as_slice() else {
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
    // One pickup alternates between the two lanes. Reserve enough time for
    // both item types even when their researched stack limits differ.
    let load = (ra + rb) / n as f64;
    let Some((hand, 1)) = parts.hands(1, false, a, load) else {
        return;
    };
    if parts.hands(1, false, b, load) != Some((hand, 1)) {
        return;
    }
    let Some((unload, 1)) = parts.hands(1, true, product, output / n as f64) else {
        return;
    };
    let peak = ra.max(*rb).max(*output);
    let half = parts.speed / 2.;
    for style in [Style::Single, Style::Fold, Style::Mirror] {
        if style != Style::Single && n < 3 {
            continue;
        }
        if style == Style::Mirror {
            if peak * n.div_ceil(2) as f64 / n as f64 > half + EPS
                || parts.options.effective_belt_spec().max_underground_gap < 3
            {
                continue;
            }
        } else if peak > half + EPS {
            continue;
        }
        for offset in 0..3 {
            let mut assembly = Assembly::new(name, demand);
            let result = build(&mut assembly, node, parts, style, [hand, unload], offset)
                .and_then(|(w, h)| assembly.finish(demand, parts.options, w, h));
            consider(result);
        }
    }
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
    let mirrored = style == Style::Mirror;
    let folded = style == Style::Fold;
    let start = if mirrored { 3 } else { 1 };
    let rows = if style == Style::Single { 1 } else { 2 };
    let count = n.div_ceil(rows);
    let end = start + w * count as i32;
    let height = reach * rows as i32 + 1;
    for (i, m) in [count, n - count].into_iter().enumerate().take(rows) {
        let row = pack::Row {
            node,
            share: m as f64 / n as f64,
            x: (0..m).map(|k| start + k as i32 * w).collect(),
            y: 2 + reach * i as i32,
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
        Style::Single => {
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
            for x in start..end {
                belt(x, 0, East)?;
            }
            for y in 0..2 * reach {
                belt(end, y, South)?;
            }
            for x in 0..=end {
                belt(x, 2 * reach, West)?;
            }
            [((0, reach - 1), East), ((0, reach + 1), East)]
        }
        Style::Mirror => {
            // The inner branch of the upper splitter turns straight back
            // to the first row. Its other branch passes under the lower
            // inlet. The two opposite tunnels are in different columns.
            let bottom = 2 * reach;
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
                for x in start..end {
                    belt(x, y, East)?;
                }
            }
            for (x, y, w, h, d) in [(0, 3, 2, 1, South), (1, bottom - 3, 1, 2, East)] {
                grid.place_rect(&s.splitter_name, x, y, w, h, Some(d), |_| {})
                    .map_err(|e| e.to_string())?;
            }
            for (x, from, to, d) in [(0, bottom - 4, bottom - 1, South), (1, 5, 1, North)] {
                for (y, kind) in [(from, "input"), (to, "output")] {
                    grid.place_underground_spec(&s, x, y, d, kind)
                        .map_err(|e| e.to_string())?;
                }
            }
            [((0, 2), East), ((0, bottom - 2), East)]
        }
    };
    if !folded {
        for x in start + offset.min(1) * (w - 1)..end {
            grid.place_belt_spec(&s, x, reach, East)
                .map_err(|e| e.to_string())?;
        }
    }
    for ((item, rate), (tile, dir)) in node.inputs.iter().zip(inputs) {
        assembly.connector(item, *rate, false, tile, dir);
    }
    let (item, rate) = &node.outputs[0];
    if folded {
        assembly.connector(item, *rate, true, (0, 2 * reach), West);
    } else {
        assembly.connector(item, *rate, true, (end - 1, reach), East);
    }
    Ok((end + i32::from(folded), height))
}
