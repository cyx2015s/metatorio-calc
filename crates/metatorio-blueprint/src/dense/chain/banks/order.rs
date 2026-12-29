//! Schedule capacity-limited machine groups, not entire recipes. A cable
//! maker on one belt does not depend on the other cable makers. Close
//! channels early so unrelated transfers can reuse their rows.
use super::*;

struct Net {
    sites: Vec<usize>,
    incoming: bool,
    outgoing: bool,
    tracks: i32,
    weight: i64,
    flow: f64,
}

struct Problem {
    before: Vec<Vec<usize>>,
    after: Vec<Vec<usize>>,
    nets: Vec<Net>,
    pressure: Option<(i64, f64)>,
}

impl Problem {
    fn new(blocks: &[Block], links: &Links, remote: bool) -> Self {
        let n = blocks.len();
        let mut before = vec![vec![]; n];
        let mut after = vec![vec![]; n];
        let mut nets = Vec::new();
        // Preserve an existing header of fluid-only conversions. Leaving
        // a gap in its middle makes every pipe cross another belt group.
        let header = blocks
            .iter()
            .take_while(|b| b.branch.item_inputs.is_empty() && !b.branch.fluid_outputs.is_empty())
            .count();
        for i in 1..n {
            if header > 0 {
                let prev = (i - 1).min(header - 1);
                before[i].push(prev);
                after[prev].push(i);
            }
        }
        for ((key, lane), edge) in &links.edges {
            let mut producers = vec![];
            let mut consumers = vec![];
            for (i, b) in blocks.iter().enumerate() {
                if b.channels.get(key) != Some(lane) {
                    continue;
                }
                if b.branch.item_outputs.iter().any(|(k, _)| k == key) {
                    producers.push(i);
                } else {
                    consumers.push(i);
                }
            }
            // Splitting and merging must not alternate. A downstream
            // producer cannot make up a shortfall upstream.
            for &p in &producers {
                after[p].extend(&consumers);
            }
            for &c in &consumers {
                before[c].extend(&producers);
            }
            let fork = producers.len() > 1
                || consumers.len() > 1
                || (!consumers.is_empty() && edge.exports.is_some());
            producers.extend(consumers);
            nets.push(Net {
                sites: producers,
                incoming: edge.imports > 0. && !remote,
                outgoing: edge.exports.is_some(),
                tracks: if fork { 2 } else { 1 },
                weight: if edge.imports > 0. { 3 } else { 8 },
                flow: 0.,
            });
        }
        // Fluids can run either way. Keep the consumers of a pipe near
        // each other even if they do not share any belts.
        let mut pipes = BTreeMap::<&str, Vec<usize>>::new();
        for (i, b) in blocks.iter().enumerate() {
            for (fluid, _) in b.branch.fluid_inputs.iter().chain(&b.branch.fluid_outputs) {
                pipes.entry(fluid).or_default().push(i);
            }
        }
        for (fluid, sites) in pipes {
            if sites.len() > 1 {
                let flow = sites
                    .iter()
                    .flat_map(|&i| &blocks[i].branch.fluid_inputs)
                    .filter(|(k, _)| k == fluid)
                    .map(|(_, v)| v)
                    .sum();
                nets.push(Net {
                    sites,
                    incoming: false,
                    outgoing: false,
                    tracks: 0,
                    weight: 24,
                    flow,
                });
            }
        }
        Self {
            before,
            after,
            nets,
            pressure: None,
        }
    }

    // Span charges belt length. Peak simultaneous transfers give a lower
    // bound on panel height. Squared pressure also favours short peaks.
    fn score(&self, pos: &[usize], changes: &mut [i32]) -> i64 {
        changes.fill(0);
        let mut cost = 0;
        for n in &self.nets {
            let mut start = if n.incoming { 0 } else { pos.len() + 1 };
            let mut end = if n.outgoing { pos.len() + 1 } else { 0 };
            for &i in &n.sites {
                start = start.min(pos[i] + 1);
                end = end.max(pos[i] + 1);
            }
            if start >= end {
                continue;
            }
            changes[start] += n.tracks;
            changes[end] -= n.tracks;
            cost += n.weight * (end - start) as i64;
            if let Some((target, cap)) = self.pressure
                && n.flow > cap
            {
                let length = (end - start) as i64;
                let excess = (length - target).max(0);
                // Beyond one segment the route would require more
                // than a single relay pump. Penalize that span sharply.
                cost += 250 * (length + (1 + (n.flow / cap).min(8.) as i64) * excess * excess);
            }
        }
        let (mut active, mut peak) = (0i64, 0);
        for &delta in changes.iter() {
            active += i64::from(delta);
            cost += active * active;
            peak = peak.max(active);
        }
        cost + peak * peak * pos.len() as i64 / 3
    }
}

fn shift(order: &mut [usize], pos: &mut [usize], i: usize, j: usize) {
    let start = i.min(j);
    let end = i.max(j);
    if i < j {
        order[start..=end].rotate_left(1)
    } else {
        order[start..=end].rotate_right(1)
    }
    for k in start..=end {
        pos[order[k]] = k;
    }
}

pub(in super::super) fn order(blocks: &mut [Block], links: &Links, remote: bool) {
    let n = blocks.len();
    if !(4..=256).contains(&n) {
        return;
    }
    let graph = Problem::new(blocks, links, remote);
    reorder(blocks, graph, n * 72);
}

pub(in super::super) fn localize_fluids(
    blocks: &mut [Block],
    links: &Links,
    remote: bool,
    parts: &Parts,
    columns: i32,
) {
    let n = blocks.len();
    if !(4..=256).contains(&n) {
        return;
    }
    let mut graph = Problem::new(blocks, links, remote);
    // Estimate how many machine banks fit between two pump stations.
    let limit = parts.ports.pipeline_extent();
    if limit > 0
        && let Some(capacity) = parts.ports.available_pump_capacity()
    {
        graph.pressure = Some((i64::from(limit / columns.max(1)).max(1), capacity));
    }
    reorder(blocks, graph, n * 144);
}

fn reorder(blocks: &mut [Block], graph: Problem, trials: usize) {
    let n = blocks.len();
    let mut changes = vec![0; n + 2];
    let mut order: Vec<_> = (0..n).collect();
    let mut pos = order.clone();
    let mut current = graph.score(&pos, &mut changes);
    let mut best = order.clone();
    let mut floor = current;
    let mut state = 0x5121_6712_3af7_385du64;
    let mut choose = |max: usize| {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        (state % max as u64) as usize
    };
    for t in 0..trials {
        let i = choose(n);
        let k = order[i];
        let first = graph.before[k]
            .iter()
            .map(|&p| pos[p] + 1)
            .max()
            .unwrap_or(0);
        let stop = graph.after[k].iter().map(|&p| pos[p]).min().unwrap_or(n);
        if stop <= first + 1 {
            continue;
        }
        let j = match t % 5 {
            0 => first,
            1 => stop - 1,
            _ => first + choose(stop - first),
        };
        if i == j {
            continue;
        }
        shift(&mut order, &mut pos, i, j);
        let next = graph.score(&pos, &mut changes);
        let slack = floor / (2 * n as i64) * ((trials - t) as i64).pow(2) / (trials as i64).pow(2);
        if next <= current + slack {
            current = next;
            if next < floor {
                best.copy_from_slice(&order);
                floor = next;
            }
        } else {
            shift(&mut order, &mut pos, j, i);
        }
    }
    let backup = blocks.to_vec();
    for (b, i) in blocks.iter_mut().zip(best) {
        *b = backup[i].clone();
    }
}

/// Optional mode for liquid producers with dedicated external inputs.
/// Treat supplies and uses as intervals along the same flow axis. Insert
/// each producer immediately beside the consumer of its median unit.
pub(in super::super) fn refill(blocks: &mut [Block], links: &Links, limit: f64) -> bool {
    let mut sources = BTreeMap::<String, Vec<(usize, f64)>>::new();
    for (i, block) in blocks.iter().enumerate() {
        let b = &block.branch;
        let [(key, flow)] = b.fluid_outputs.as_slice() else {
            continue;
        };
        if b.item_outputs.is_empty()
            && b.fluid_inputs.is_empty()
            && b.item_inputs
                .iter()
                .all(|(k, _)| links.index(k, block.lane(k)).imports > 0.)
        {
            sources.entry(key.clone()).or_default().push((i, *flow));
        }
    }
    let mut keys: Vec<_> = (0..blocks.len()).map(|i| (i, 1)).collect();
    let mut changed = false;
    for (key, prod) in sources {
        let total = prod.iter().map(|v| v.1).sum::<f64>();
        if total <= limit + EPS {
            continue;
        }
        let users: Vec<_> = blocks
            .iter()
            .enumerate()
            .filter_map(|(i, b)| {
                b.branch
                    .fluid_inputs
                    .iter()
                    .find(|p| p.0 == key)
                    .map(|(_, flow)| (i, *flow))
            })
            .collect();
        if (users.iter().map(|v| v.1).sum::<f64>() - total).abs() > EPS || users.is_empty() {
            continue;
        }
        let mut j = 0;
        let mut consumed = 0.;
        let mut supplied = 0.;
        for (id, flow) in prod {
            let mid = supplied + flow * 0.5;
            while consumed + users[j].1 < mid && j + 1 < users.len() {
                consumed += users[j].1;
                j += 1;
            }
            let (at, amount) = users[j];
            keys[id] = (at, if consumed + amount * 0.5 >= mid { 0 } else { 2 });
            supplied += flow;
            changed = true;
        }
    }
    if changed {
        let mut order: Vec<_> = (0..blocks.len()).collect();
        order.sort_by_key(|&i| keys[i]);
        let backup = blocks.to_vec();
        for (b, i) in blocks.iter_mut().zip(order) {
            *b = backup[i].clone();
        }
    }
    changed
}

/// Keep high-volume fluid conversions at the same end, including the
/// item suppliers that would otherwise force their consumers to wait.
/// Single-fluid bulk conversions can move independently in refill().
pub(in super::super) fn front(blocks: &mut [Block], links: &Links, limit: f64, depth: usize) {
    let graph = Problem::new(blocks, links, false);
    let mut sum = BTreeMap::<&str, f64>::new();
    let mut bulk = BTreeSet::<&str>::new();
    for b in blocks.iter() {
        for (name, v) in &b.branch.fluid_inputs {
            *sum.entry(name).or_default() += v;
        }
        if b.branch.fluid_inputs.is_empty()
            && b.branch.item_outputs.is_empty()
            && let [(key, _)] = b.branch.fluid_outputs.as_slice()
        {
            bulk.insert(key);
        }
    }
    let mut rank = vec![usize::MAX; blocks.len()];
    for (i, b) in blocks.iter().enumerate() {
        for (key, _) in b.branch.fluid_inputs.iter().chain(&b.branch.fluid_outputs) {
            if bulk.contains(key.as_str()) {
                continue;
            }
            let score = if graph.before[i].is_empty() && b.branch.item_inputs.is_empty() {
                0
            } else if sum.get(key.as_str()).is_some_and(|&f| f > limit) {
                1
            } else if !b.branch.fluid_outputs.is_empty() {
                2
            } else {
                3
            };
            if score <= depth {
                rank[i] = rank[i].min(score);
            }
        }
    }
    for i in (0..blocks.len()).rev() {
        for &p in &graph.before[i] {
            rank[p] = rank[p].min(rank[i]);
        }
    }
    let mut order: Vec<_> = (0..blocks.len()).collect();
    order.sort_by_key(|&i| rank[i]);
    let copy = blocks.to_vec();
    for (b, i) in blocks.iter_mut().zip(order) {
        *b = copy[i].clone();
    }
}
