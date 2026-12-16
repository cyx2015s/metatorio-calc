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
}

struct Problem {
    before: Vec<Vec<usize>>,
    after: Vec<Vec<usize>>,
    nets: Vec<Net>,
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
        for sites in pipes.into_values() {
            if sites.len() > 1 {
                nets.push(Net {
                    sites,
                    incoming: false,
                    outgoing: false,
                    tracks: 0,
                    weight: 24,
                });
            }
        }
        Self {
            before,
            after,
            nets,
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
    let trials = n * 72;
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
