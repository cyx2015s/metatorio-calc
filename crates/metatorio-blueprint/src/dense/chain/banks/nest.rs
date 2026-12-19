//! Place whole solved banks in two dimensions. A short run can sit
//! beneath an earlier one if every belt still has a legal way through.
use super::*;

fn wet(b: &BranchSpec) -> bool {
    !b.fluid_inputs.is_empty() || !b.fluid_outputs.is_empty()
}

// Match run()'s look-ahead: a tunnel needs a free landing and a
// second free tile for the next takeoff. Only probe, never allocate
// entities for a continuation that may turn into a nearer consumer.
fn passable(grid: &GridBuilder, e: &Edge, end: i32, span: i32) -> bool {
    let Some(mut x) = e.from else {
        return true;
    };
    if e.near && x == 0 {
        return true;
    }
    let free = |col| grid.belt_tile_is_free(col, e.y);
    if !free(x) {
        return false;
    }
    while x < end {
        if free(x + 1) {
            x += 1;
            continue;
        }
        let stop = (x + span + 1).min(end);
        let mut y = x + 2;
        while y <= stop && (!free(y) || y < end && !free(y + 1)) {
            y += 1;
        }
        if y > stop {
            return false;
        }
        x = y;
    }
    true
}

pub(in super::super) fn pack(
    a: &mut Assembly,
    links: &mut Links,
    parts: &Parts<'_>,
    blocks: &[Block],
    mut frontier: i32,
    levels: &[i32],
    pad: i32,
) -> Result<(i32, i32)> {
    let span = parts.options.effective_belt_spec().max_underground_gap;
    let ceiling = blocks
        .iter()
        .zip(levels)
        .map(|(block, level)| *level + block.branch.machine_count as i32 * block.branch.footprint.1)
        .max()
        .ok_or("没有可用的机组高度")?;
    let mut skyline = Vec::<i32>::new();
    let mut height = 0;
    let mut keep = 2;
    let mut closed = BTreeMap::<i32, i32>::new();
    for (block, &top) in blocks.iter().zip(levels) {
        let b = &block.branch;
        let liquid = wet(b);
        let start = frontier + if liquid && pad >= 3 { pad - 1 } else { 0 };
        let h = b.machine_count as i32 * b.footprint.1;
        let depth = match b.item_inputs.len() {
            0 => 0,
            1 => 2,
            2 | 3 => 3,
            _ => 4,
        };
        let width = depth
            + b.footprint.0
            + if b.item_outputs.is_empty() {
                0
            } else {
                2 + i32::from(b.item_inputs.len() == 3)
            };
        let end = start + width + 3;
        let mut choices = Vec::new();
        // Stop at the earliest possible tap of a shared supply. Other
        // material channels need not progress in lockstep.
        let earliest = b
            .item_inputs
            .iter()
            .filter_map(|(k, _)| {
                let e = links.index(k, block.lane(k));
                if e.from == Some(0) {
                    closed.get(&e.y).copied()
                } else {
                    e.from.map(|from| from - depth)
                }
            })
            .chain(b.item_outputs.iter().filter_map(|(k, _)| {
                let e = links.index(k, block.lane(k));
                e.from
                    .map(|from| from - width + 1)
                    .or_else(|| closed.get(&e.y).copied())
            }))
            .max()
            .unwrap_or(2)
            .max(keep)
            .max(start - 96);
        if !liquid && b.beacon.is_none() {
            for x in earliest..start {
                let lo = x as usize;
                let hi = (x + width) as usize;
                let level = skyline
                    .get(lo..)
                    .into_iter()
                    .flatten()
                    .take(hi - lo)
                    .copied()
                    .max()
                    .unwrap_or(0)
                    .max(top);
                if level + h > ceiling.max(height) {
                    continue;
                }
                let extra = (x + width - frontier).max(0);
                let priority = (extra, level + h, std::cmp::Reverse(x));
                choices.push((priority, x, level));
            }
            choices.sort_unstable();
            choices.truncate(24);
        }
        for x in start..=start + 3 {
            choices.push(((0, 0, std::cmp::Reverse(x)), x, top));
        }
        let mut failure = String::new();
        let mut placed = None;
        for (_, x, y) in choices {
            let mark = a.grid.placement_mark();
            let counts = (
                a.machines.len(),
                a.plan.branches.len(),
                a.report.metered_inputs.len(),
                a.report.total_beacons,
            );
            let mut draft = links.clone();
            match place(a, &mut draft, parts, block, x, y, false, pad) {
                Ok((right, bottom))
                    if (y == top || bottom + 1 <= ceiling.max(height))
                        && draft
                            .edges
                            .values()
                            .all(|e| passable(&a.grid, e, end.max(right + 1), span)) =>
                {
                    *links = draft;
                    placed = Some((x, y, right, bottom));
                    break;
                }
                Ok(_) => failure = "剩余运输通道被遮挡".into(),
                Err(e) => failure = e,
            }
            a.grid.undo_placement(mark);
            a.machines.truncate(counts.0);
            a.plan.branches.truncate(counts.1);
            a.report.branch_layouts.truncate(counts.1);
            a.report.metered_inputs.truncate(counts.2);
            a.report.total_beacons = counts.3;
        }
        let Some((x, _, right, bottom)) = placed else {
            return Err(format!("{}: {failure}", b.recipe));
        };
        let border = if liquid { pad } else { 0 };
        height = height.max(bottom + 1);
        frontier = frontier.max(right + border);
        skyline.resize(frontier as usize, 0);
        if liquid {
            keep = frontier;
        }
        for (k, _) in &b.item_inputs {
            let e = links.index(k, block.lane(k));
            if e.from.is_none() {
                closed.insert(e.y, right);
            }
        }
        for v in &mut skyline[x as usize..right.min(x + width) as usize] {
            *v = (*v).max(bottom + 1 + border);
        }
    }
    let mut width = frontier;
    for e in links.edges.values().filter(|e| e.exports.is_some()) {
        for x in frontier - 2..frontier {
            if !a.grid.belt_tile_is_free(x, e.y) {
                width = width.max(x + 3);
            }
        }
    }
    Ok((width, height))
}
