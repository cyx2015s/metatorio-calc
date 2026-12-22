//! Use the same access rules on the far face of an independent
//! production row. The two headers start at opposite ends. Both are
//! inside the measured rectangle, even for ten different ingredients.
use super::*;
use pickups::Feeds;
use std::collections::BTreeSet;

fn assemble(
    name: &str,
    demand: &Demand,
    parts: &Parts<'_>,
    node: &Node,
    pair: [&Feeds<'_>; 2],
    size: (i32, i32),
) -> Result<Candidate, String> {
    let (width, height) = size;
    let [front, back] = pair;
    let mut a = Assembly::new(name, demand);
    let (w, _) = node.footprint;
    let slots = |offset: i32| {
        (0..node.machine_count)
            .map(|i| (offset + w * i as i32, w))
            .collect::<Vec<_>>()
    };
    let upper = slots(front.header.width);
    front.place(&mut a, parts, &upper, width)?;
    a.group(
        &Row {
            node,
            share: 1.,
            x: upper.iter().map(|q| q.0).collect(),
            y: front.depth + 1,
        },
        0,
        None,
        false,
    )?;
    let mut rear = Assembly::new(name, demand);
    back.place(&mut rear, parts, &slots(back.header.width), width)?;
    // Only the belt and arm geometry is turned. The machine itself
    // keeps its original orientation, recipe and module inventory.
    rear.grid.reflect_columns(width - 1);
    rear.grid.reflect_rows(height - 1);
    a.grid.stamp(&rear.grid, 0, 0).map_err(|e| e.to_string())?;
    for mut port in rear.report.item_ports {
        port.x = width - 1 - port.x;
        port.y = height - 1 - port.y;
        port.side = port.side.opposite();
        a.report.item_ports.push(port);
    }
    a.finish(demand, parts.options, width, height)
}

pub(super) fn search(
    name: &str,
    demand: &Demand,
    node: &Node,
    parts: &Parts<'_>,
    bound: &std::cell::Cell<i64>,
    consider: &mut impl FnMut(Result<Candidate, String>),
) {
    let [(product, rate)] = node.outputs.as_slice() else {
        return;
    };
    let n = node.machine_count;
    let (w, h) = node.footprint;
    let inputs = &demand.inputs;
    if !(3..=10).contains(&inputs.len())
        || !(1..=super::super::MAX_BANKS).contains(&n)
        || node.is_direct_drop
        || node.has_return()
        || node.perishable(parts.ports)
        || !node.fluid_inputs.is_empty()
        || !demand.surplus.is_empty()
        || h < 2
        || w < 2
        || *rate > parts.speed * 0.5 + EPS
        || inputs.iter().any(|(_, r)| *r > parts.speed + EPS)
    {
        return;
    }
    let body = n as i32 * w;
    let shares = [1. / n as f64; 2];
    let mut seen = BTreeSet::new();
    // Prune by the minimum number of tracks. A full-width input
    // cannot occupy either half of a mixed belt.
    let min_tracks = |len: usize| len.div_ceil(2) as i32;
    let mut options = Vec::new();
    let mut variants = Vec::new();
    for mask in 0..(1usize << inputs.len()) - 1 {
        let m = mask.count_ones() as usize;
        let k = inputs.len() - m;
        if k > 6
            || m > 4
            || i64::from(body) * i64::from(3 + h + min_tracks(k) + min_tracks(m)) > bound.get()
        {
            continue;
        }
        let mut sides = [Vec::with_capacity(k), Vec::with_capacity(m)];
        for (i, (key, r)) in inputs.iter().enumerate() {
            sides[(mask >> i) & 1].push((key.as_str(), *r));
        }
        let back = pickups::plans(&sides[1], [node; 2], shares, parts, Some((product, *rate)));
        if back.is_empty() {
            continue;
        }
        let front = pickups::plans(&sides[0], [node; 2], shares, parts, None);
        let index = variants.len();
        for (i, a) in front.iter().enumerate() {
            for (j, b) in back.iter().enumerate() {
                let width = a.header.width + body + b.header.width;
                let height = a.depth + h + 2 + b.depth;
                let area = i64::from(width) * i64::from(height);
                if area > bound.get() || a.header.height > height || b.header.height > height {
                    continue;
                }
                // For a single recipe, equal tap patterns and header
                // bends differ only in labels. Keep one physical route.
                if seen.insert((a.shape(), b.shape())) {
                    options.push((area, width, height, index, i, j));
                }
            }
        }
        variants.push((front, back));
    }
    options.sort_unstable();
    for (area, width, height, index, i, j) in options {
        if area > bound.get() {
            break;
        }
        let (a, b) = &variants[index];
        consider(assemble(
            name,
            demand,
            parts,
            node,
            [&a[i], &b[j]],
            (width, height),
        ));
    }
}
