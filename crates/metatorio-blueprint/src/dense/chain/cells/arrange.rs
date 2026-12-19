//! Build alternating shelves, with production faces pointing into each
//! other. Optimize the order using the material graph before deciding
//! where a fork should go. A shelf holds no horizontal belt assignment.
use super::*;

#[derive(Clone, Copy, Debug)]
pub(super) struct Shape {
    pub rows: usize,
    pub gap: i32,
    pub aisle: i32,
    pub border: i32,
}

pub(super) fn plan(g: &Graph, s: Shape) -> (Vec<Pose>, Point) {
    let n = g.cells.len();
    let skirt = |i: usize| {
        let b = &g.cells[i].a.plan.branches[0];
        if b.item_inputs.is_empty() && b.item_outputs.is_empty() {
            let feeds = (b.fluid_inputs.len() + b.fluid_outputs.len()) as i32;
            // Each independent pipe opening on a wet face needs a
            // turn and a landing. Two outer taps can share the turn.
            (feeds * 2 - 2 - s.gap).max(0)
        } else {
            0
        }
    };
    let w = |i: usize| g.cells[i].size.0 + s.gap + skirt(i);
    let h = |i: usize| g.cells[i].size.1;
    let mut order: Vec<_> = (0..n).collect();
    order.sort_by_key(|&i| (-h(i), !g.cells[i].wet, i));
    let mut widths = vec![0; s.rows];
    let mut heights = vec![0; s.rows];
    let mut remaining = order.iter().map(|&i| w(i)).sum::<i32>();
    let mut cut = 0;
    let mut slots = vec![];
    for r in 0..s.rows {
        let goal = remaining / (s.rows - r) as i32;
        let start = cut;
        while cut < n - (s.rows - r - 1) {
            let id = order[cut];
            if r + 1 != s.rows && cut > start && widths[r] + w(id) / 2 > goal {
                break;
            }
            slots.push((r, widths[r] + w(id) / 2));
            widths[r] += w(id);
            heights[r] = heights[r].max(h(id));
            cut += 1;
        }
        remaining -= widths[r];
    }
    let mut top = s.border;
    let mut faces = vec![];
    for (r, &depth) in heights.iter().enumerate() {
        faces.push(top + if r % 2 == 0 { depth } else { 0 });
        top += depth + if r % 2 == 0 { s.aisle } else { 3 };
    }
    let nominal = *widths.iter().max().unwrap();
    let pos = |i: usize| (slots[i].1, faces[slots[i].0]);
    let mut at = vec![0; n];
    for (j, &i) in order.iter().enumerate() {
        at[i] = j;
    }
    let mut near = vec![Vec::new(); n];
    let mut inlet = vec![0; n];
    let mut outlet = vec![0; n];
    for net in &g.nets {
        let nodes: Vec<_> = net.sources.iter().chain(&net.sinks).copied().collect();
        for &i in &nodes {
            if net.imports > 0. {
                inlet[i] += 12;
            }
            if net.exports.is_some() {
                outlet[i] += 16;
            }
            for &j in &nodes {
                if i != j {
                    near[i].push((j, (64 / (nodes.len() as i32 - 1)).max(3)));
                }
            }
        }
    }
    let score = |i: usize, slot: usize, exclude: usize, at: &[usize]| {
        let p = pos(slot);
        near[i]
            .iter()
            .filter(|&&(j, _)| j != exclude)
            .map(|&(j, weight)| weight * dist(p, pos(at[j])))
            .sum::<i32>()
            + p.0 * (inlet[i] + if g.cells[i].wet { 24 } else { 0 })
            + (nominal - p.0) * outlet[i]
    };
    // Swap cells, charging only their incident edges. Never overrun a
    // shelf's depth; short groups remain free to exchange rows of equal
    // or larger depth without opening a new global aisle.
    for repeat in 0..12 {
        let mut changed = false;
        for k in 0..n {
            let i = if repeat % 2 == 0 { k } else { n - 1 - k };
            let ii = at[i];
            let row = slots[ii].0;
            let before = score(i, ii, n, &at);
            let mut best = (0, i);
            for j in 0..n {
                let jj = at[j];
                let other = slots[jj].0;
                if i == j || h(j) > heights[row] || h(i) > heights[other] {
                    continue;
                }
                if row != other
                    && (widths[row] + w(j) - w(i) > nominal + 4
                        || widths[other] + w(i) - w(j) > nominal + 4)
                {
                    continue;
                }
                let change =
                    score(i, jj, j, &at) + score(j, ii, i, &at) - before - score(j, jj, i, &at)
                        + near[i]
                            .iter()
                            .filter(|&&(v, _)| v == j)
                            .map(|&(_, weight)| weight * dist(pos(ii), pos(jj)))
                            .sum::<i32>();
                if change < best.0 {
                    best = (change, j);
                }
            }
            if best.0 < 0 {
                let j = best.1;
                let other = slots[at[j]].0;
                widths[row] += w(j) - w(i);
                widths[other] += w(i) - w(j);
                order.swap(at[i], at[j]);
                at.swap(i, j);
                changed = true;
            }
        }
        if !changed {
            break;
        }
    }
    let max_w = *widths.iter().max().unwrap();
    let mut xy = vec![Pose::default(); n];
    let mut x = vec![s.border; s.rows];
    for (i, &id) in order.iter().enumerate() {
        let row = slots[i].0;
        let flip = row % 2 == 0;
        let pad = (max_w - widths[row]) * (x[row] - s.border) / widths[row].max(1);
        xy[id] = Pose {
            x: x[row] + pad + skirt(id) / 2,
            y: faces[row] - if flip { h(id) } else { 0 },
            flip,
        };
        x[row] += w(id);
    }
    (xy, (max_w + 2 * s.border - s.gap, top + s.border - 3))
}
