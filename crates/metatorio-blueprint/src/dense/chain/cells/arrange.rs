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
    pub power: Option<(i32, i32)>,
}

pub(super) fn plan(g: &Graph, s: Shape) -> (Vec<Pose>, Point) {
    place(g, s, 0, feedback::Scope::Common)
}

pub(super) fn place(
    g: &Graph,
    s: Shape,
    fluid_weight: i32,
    feedback: feedback::Scope,
) -> (Vec<Pose>, Point) {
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
    let w = |i: usize| {
        let gap = s.power.map_or(s.gap, |(width, height)| {
            // A short column can rely on power from its ends. Leave a
            // pole-sized pocket beside taller banks.
            if g.cells[i].size.1 >= height {
                width
            } else {
                s.gap
            }
        });
        g.cells[i].size.0 + gap + skirt(i) + g.cells[i].margin
    };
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
            if net.has_tail() {
                outlet[i] += 16;
            }
            for &j in &nodes {
                if i != j {
                    near[i].push((j, (64 / (nodes.len() as i32 - 1)).max(3)));
                }
            }
        }
    }
    if fluid_weight > 0 && g.nets.iter().any(|n| n.standby.is_some()) {
        feedback::affinity(g, &mut near, feedback);
    }
    // The shortest item-only placement can leave a large fluid
    // manifold outside pipeline range. Treat each fluid as a shared net.
    if fluid_weight > 0 {
        let mut pipes = BTreeMap::new();
        for (i, c) in g.cells.iter().enumerate() {
            for b in &c.a.plan.branches {
                for (f, _) in b.fluid_inputs.iter().chain(&b.fluid_outputs) {
                    pipes.entry(f).or_insert_with(BTreeSet::new).insert(i);
                }
            }
        }
        for sets in pipes.values() {
            for &i in sets {
                for &j in sets {
                    if i != j {
                        near[i].push((j, (fluid_weight / sets.len() as i32).max(1)));
                    }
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
            x: x[row] + pad + skirt(id) / 2 + g.cells[id].margin,
            y: faces[row] - if flip { h(id) } else { 0 },
            flip,
            // A half-turn preserves the side of an off-centre machine chute.
            mirror: flip && g.cells[id].a.plan.branches.iter().any(|b| b.is_direct_drop),
        };
        x[row] += w(id);
    }
    // Opposite rows need the sum of their depths only where their
    // horizontal projections intersect. Align their irregular back edges.
    if let Some((margin, _)) = s.power {
        let mut row = vec![Vec::new(); s.rows];
        for i in 0..n {
            row[slots[at[i]].0].push(i);
        }
        let mut saved = 0;
        let span = |i: usize| (xy[i].x, xy[i].x + g.cells[i].size.0);
        let mut shifts = vec![0; s.rows];
        for r in (2..s.rows).step_by(2) {
            let mut required = 0;
            for &i in &row[r - 1] {
                let (l, e) = span(i);
                for &j in &row[r] {
                    let (u, v) = span(j);
                    if l < v + 2 && u < e + 2 {
                        required = required.max(h(i) + h(j));
                    }
                }
            }
            saved += (heights[r - 1] + heights[r] + 3 - required - margin).max(0);
            shifts[r] = saved;
            shifts[r + 1] = saved;
        }
        for (i, p) in xy.iter_mut().enumerate() {
            p.y -= shifts[slots[at[i]].0];
        }
        top -= saved;
    }
    let size = (max_w + 2 * s.border - s.gap, top + s.border - 3);
    (xy, size)
}

/// The shelf order was chosen from cell centres. Revisit each face using
/// the actual belt sockets. Mirroring changes neither occupied bounds nor
/// the bank of receivers sharing a beacon. For a multi-drop net prefer
/// the closest next tap, not the sum of all pairwise distances.
pub(super) fn orient(g: &Graph, poses: &mut [Pose], (w, _): Point) {
    let mut ends = vec![Vec::new(); g.nets.len()];
    for (id, c) in g.cells.iter().enumerate() {
        for &p in &c.pins {
            ends[p.net].push((id, p));
        }
    }
    for pass in 0..3 {
        let mut change = false;
        for j in 0..g.cells.len() {
            let i = if pass == 1 { g.cells.len() - j - 1 } else { j };
            let c = &g.cells[i];
            if c.a.plan.branches[0].is_direct_drop {
                continue;
            }
            let score = |mirror| {
                let pose = Pose { mirror, ..poses[i] };
                c.pins
                    .iter()
                    .map(|&p| {
                        let u = pose.pin(c, p);
                        let net = &g.nets[p.net];
                        let mut reach = i32::MAX;
                        if p.out && net.has_tail() {
                            reach = w - u.p.0;
                        }
                        if !p.out && net.imports > 0. {
                            reach = u.p.1;
                        }
                        for &(k, q) in &ends[p.net] {
                            if k == i {
                                continue;
                            }
                            let v = poses[k].pin(&g.cells[k], q);
                            let len = dist(u.p, v.p);
                            reach = reach.min(if p.out == q.out { len + 3 } else { len });
                        }
                        reach.min(w * 2)
                    })
                    .sum::<i32>()
            };
            let current = poses[i].mirror;
            if score(!current) < score(current) {
                poses[i].mirror = !current;
                change = true;
            }
        }
        if !change {
            break;
        }
    }
}
