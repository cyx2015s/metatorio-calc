//! Route a busy intermediate through the same short-arm perimeter used
//! for an isolated recipe. Each unit gets a physical tap on its assigned
//! channel. The original material intervals and external ports stay fixed.
use super::super::rim;
use super::*;

fn cell<'a>(b: &'a BranchSpec, parts: &Parts<'a>, count: usize) -> Option<rim::Pattern<'a>> {
    let (w, h) = b.footprint;
    rim::pattern(
        (h, w),
        &b.item_inputs,
        &b.item_outputs[0],
        count,
        parts,
        false,
    )
}

fn crowded(b: &BranchSpec, parts: &Parts<'_>) -> bool {
    if b.is_direct_drop
        || b.is_spoil_buffer
        || b.beacon.is_some()
        || b.item_outputs.len() != 1
        || !b.fluid_inputs.is_empty()
        || !b.fluid_outputs.is_empty()
        || b.item_inputs.is_empty()
    {
        return false;
    }
    let hands = |flows: &[(String, f64)], output| {
        flows
            .iter()
            .map(|(k, r)| {
                parts
                    .hands(1, output, k, *r / b.machine_count as f64)
                    .map_or(0, |(_, n)| i64::from(n))
            })
            .sum::<i64>()
    };
    let height = i64::from(b.footprint.1);
    b.item_inputs.len() > 4
        || hands(&b.item_inputs, false) > height
        || hands(&b.item_outputs, true) > height
}

// Chutes share a sorted collection. A downstream process can need both
// that recovered product and more than one belt of raw imports. Preserve
// distinct import lanes and give the local portion its own interval if
// the sum would saturate the merged belt.
fn deliveries(block: &Block, links: &mut Links, speed: f64) -> Option<BTreeMap<String, Vec<f64>>> {
    let mut lanes = BTreeMap::new();
    for (key, rate) in &block.branch.item_inputs {
        if *rate <= speed + EPS || block.lane(key) != 0 {
            continue;
        }
        let root = links.index(key, 0);
        if root.taps != 1 || root.exports.is_some() || root.imports <= EPS {
            return None;
        }
        let mut imports: Vec<_> = (0..)
            .map_while(|i| links.edges.get(&(key.clone(), i)).map(|e| e.imports))
            .collect();
        let local = rate - imports.iter().sum::<f64>();
        if local < -EPS || local > speed + EPS {
            return None;
        }
        if local > EPS {
            let first = links.get(key, 0);
            first.from = None;
            first.imports = 0.;
            links.allocate(key, imports.len(), imports[0]);
            imports.insert(0, local);
        }
        let mut pos = 0.;
        let mut ends = vec![];
        for amount in imports {
            pos += amount / rate;
            if pos < 1. - EPS {
                ends.push(pos);
            }
        }
        lanes.insert(key.clone(), ends);
    }
    Some(lanes)
}

fn replicate(
    block: &Block,
    links: &mut Links,
    blocks: &mut Vec<Block>,
    parts: &Parts<'_>,
) -> Option<()> {
    let b = &block.branch;
    let lanes = deliveries(block, links, parts.speed)?;
    let mut cuts = vec![0., 1.];
    cuts.extend(lanes.values().flatten().copied());
    cuts.sort_by(f64::total_cmp);
    cuts.dedup_by(|a, b| (*a - *b).abs() < EPS);
    for (key, _) in &b.item_inputs {
        let taps = &mut links.get(key, block.lane(key)).taps;
        *taps = taps.checked_sub(1)?;
    }
    for cut in cuts.windows(2) {
        let share = cut[1] - cut[0];
        let mut unit = block.clone();
        unit.perimeter = true;
        for (key, ends) in &lanes {
            let mid = 0.5 * (cut[0] + cut[1]);
            unit.channels
                .insert(key.clone(), ends.partition_point(|&p| p < mid));
        }
        let portion = crate::extract::scaled_branch(b, share, 1);
        let minimum = (portion.exact_machines - EPS).ceil().max(1.) as usize;
        let count = (minimum..=128).find(|&n| cell(&portion, parts, n).is_some())?;
        if blocks.len() + count > 512 {
            return None;
        }
        for (key, _) in &b.item_inputs {
            links.get(key, unit.lane(key)).taps += count;
        }
        unit.branch = crate::extract::scaled_branch(&portion, 1. / count as f64, 1);
        blocks.extend(std::iter::repeat_n(unit, count));
    }
    Some(())
}

pub(super) fn expand(
    skeleton: &(Vec<Block>, Links),
    parts: &Parts<'_>,
) -> Option<(Vec<Block>, Links)> {
    let mut links = skeleton.1.clone();
    let mut blocks = vec![];
    let mut recovered = BTreeMap::new();
    for block in &skeleton.0 {
        let b = &block.branch;
        if b.is_direct_drop {
            for (k, r) in &b.item_outputs {
                *recovered.entry(k).or_insert(0.) += r;
            }
        }
        if crowded(b, parts) {
            replicate(block, &mut links, &mut blocks, parts)?;
        } else {
            blocks.push(block.clone());
        }
    }
    // The collector must carry the gross production upstream of the
    // first pickup, not just the overflow that crosses the boundary.
    let mut alternate = false;
    for (key, total) in recovered {
        if total > parts.speed * 0.5 + EPS {
            links.get(key, 0).alternate = true;
            alternate = true;
        }
    }
    if alternate {
        // Leave a turn on either side of a filtered output.
        let mut edges = links.edges.values_mut().collect::<Vec<_>>();
        edges.sort_by_key(|e| e.y);
        let mut y = 0;
        for e in edges {
            y += i32::from(e.alternate);
            e.y = y;
            y += 2 + i32::from(e.alternate);
        }
        links.bottom = y;
    }
    (alternate || blocks.iter().any(|b| b.perimeter)).then_some((blocks, links))
}

pub(super) fn place(
    a: &mut Assembly,
    links: &mut Links,
    parts: &Parts<'_>,
    block: &Block,
    start: i32,
    level: i32,
    spacing: i32,
) -> Result<(i32, i32)> {
    let b = &block.branch;
    let spec = &parts.options.effective_belt_spec();
    let p = cell(b, parts, 1).ok_or("进料边缘没有足够的机械臂位置")?;
    let mut taps = p
        .ports
        .iter()
        .copied()
        .filter(|(k, _)| !k.output)
        .collect::<Vec<_>>();
    taps.sort_by_key(|(_, offset)| *offset);
    // Dense taps can be adjacent below a splitter, but a through belt
    // may need room for two tunnel mouths above it. Widen only that end.
    let mut col = start - 1;
    let mut turns = 0;
    let mut layout = Vec::new();
    for (port, offset) in taps {
        let target = start + offset;
        col = target.max(col + spacing.max(1));
        turns += i32::from(col != target);
        layout.push((port.item, col, target, turns));
    }
    let top = level + turns;
    let bottom = top + p.width;
    let exit = col.max(start + p.height - 1) + 1;
    for (key, approach, target, step) in layout {
        if approach == target {
            links.supply(a, spec, block, key, target, top - 1)?;
        } else {
            let bend = level + step - 1;
            links.supply(a, spec, block, key, approach, bend - 1)?;
            run(&mut a.grid, spec, (target + 1, bend), approach, West)?;
            run(&mut a.grid, spec, (target, bend), top - 1, South)?;
        }
    }
    let (x, y) = (start + p.y, top + p.x);
    machine(a, b, parts, x, y, North)?;
    p.stamp(&mut a.grid, spec, (start, top), true)?;
    let (out, offset) = p.ports.iter().find(|(k, _)| k.output).ok_or("缺少出料口")?;
    let edge = links.get(out.item, block.lane(out.item));
    if edge.track == Track::SouthOut {
        let port = start + offset;
        belt(&mut a.grid, spec, port, bottom, South)?;
        edge.track = Track::Outlet(port, bottom);
        record(a, b, x, y, y + b.footprint.1 - 1);
        return Ok((exit + spacing.min(2), bottom));
    }
    run(&mut a.grid, spec, (start + offset, bottom), exit - 1, East)?;
    emit(&mut a.grid, spec, edge, exit, bottom)?;
    record(a, b, x, y, y + b.footprint.1 - 1);
    Ok((edge.from.unwrap() + 1, bottom))
}
