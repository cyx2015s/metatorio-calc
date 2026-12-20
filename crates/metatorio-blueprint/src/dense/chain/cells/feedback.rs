//! Match closed intermediate cuts before laying out the field. A shared
//! furnace can belong to more than one such cut. Its physical return
//! sockets must still be used at most once.
use super::*;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum Scope {
    #[default]
    Common,
    Private,
    Shared,
}

#[derive(Clone, Copy, Debug)]
struct Transfer {
    maker: usize,
    receiver: usize,
    rate: f64,
    fraction: f64,
    returns: usize,
}

fn overlap(g: &Graph, maker: usize, receiver: usize, product: &str) -> usize {
    let producer = &g.cells[maker];
    let sink = &g.cells[receiver];
    let inputs = &producer.pins;
    let matched = |item: &str| inputs.iter().any(|q| !q.out && g.nets[q.net].item == item);
    let Some(pin) = sink
        .pins
        .iter()
        .find(|p| !p.out && g.nets[p.net].item == product)
    else {
        return 0;
    };
    let b = &sink.a.plan.branches[pin.branch];
    if let Some(mode) = b.furnace_modes.iter().find(|m| m.input.0 == product) {
        mode.outputs
            .iter()
            .filter(|(item, _)| matched(item))
            .count()
    } else if sink.pins.iter().filter(|q| !q.out).count() == 1 {
        sink.pins
            .iter()
            .filter(|q| q.out && matched(&g.nets[q.net].item))
            .count()
    } else {
        0
    }
}

// Each arc withdraws its assigned rate from both endpoints. The compiler
// may use a shared belt for several arcs, but no assignment can spend the
// same supply twice. Reject incomplete subgraphs after a shelf split.
fn match_cut(g: &Graph, p: usize, scope: Scope) -> Option<Vec<Transfer>> {
    let n = &g.nets[p];
    if scope == Scope::Common
        || n.imports > EPS
        || n.has_tail()
        || n.pair.is_some()
        || n.sinks.is_empty()
        || n.sources.is_empty()
    {
        return None;
    }
    let mut served = BTreeSet::new();
    let mut stock = vec![];
    let mut loads = vec![];
    for &i in n.sources.iter().chain(&n.sinks) {
        let c = &g.cells[i];
        if c.high_fanout() || c.wet || !served.insert(i) {
            return None;
        }
        let q = c.pins.iter().find(|q| q.net == p)?;
        if q.out {
            if c.pins.iter().filter(|q| q.out).count() != 1 {
                return None;
            }
            stock.push(q.rate);
        } else {
            if scope == Scope::Private && !c.a.plan.branches[q.branch].furnace_modes.is_empty() {
                return None;
            }
            loads.push(q.rate);
        }
    }
    let supply = stock.iter().sum::<f64>();
    let demand = loads.iter().sum::<f64>();
    if (supply - demand).abs() > EPS * supply.max(1.)
        || demand <= EPS
        || stock.len() != n.sources.len()
        || loads.len() != n.sinks.len()
    {
        return None;
    }
    let mut edges = vec![];
    for (i, &a) in n.sources.iter().enumerate() {
        for (j, &b) in n.sinks.iter().enumerate() {
            edges.push((overlap(g, a, b, &n.item), i, j));
        }
    }
    edges.sort_by_key(|&(count, _, _)| std::cmp::Reverse(count));
    let (initial, needed) = (stock.clone(), loads.clone());
    let mut arcs = vec![];
    for (returns, i, j) in edges {
        let rate = stock[i].min(loads[j]);
        if rate <= EPS {
            continue;
        }
        if returns == 0 {
            return None;
        }
        stock[i] -= rate;
        loads[j] -= rate;
        arcs.push(Transfer {
            maker: n.sources[i],
            receiver: n.sinks[j],
            rate,
            fraction: rate / initial[i].min(needed[j]),
            returns,
        });
    }
    (!arcs.is_empty()).then_some(arcs)
}

fn transfers(g: &Graph, scope: Scope) -> impl Iterator<Item = Transfer> + '_ {
    (0..g.nets.len())
        .filter_map(move |k| match_cut(g, k, scope))
        .flatten()
}

pub(super) fn families(g: &Graph, scope: Scope) -> Vec<Vec<usize>> {
    let mut groups: Vec<Vec<usize>> = vec![];
    for k in 0..g.nets.len() {
        if match_cut(g, k, scope).is_none() {
            continue;
        }
        let n = &g.nets[k];
        let mid = n.sources.len().div_ceil(2);
        let mut group = n.sources[..mid].to_vec();
        group.extend(&n.sinks);
        group.extend(&n.sources[mid..]);
        // A multi-mode receiver can close two cuts. Put both producers
        // on the same shelf with it, without duplicating the receiver.
        if let Some(i) = groups
            .iter()
            .position(|row| row.iter().any(|j| group.contains(j)))
        {
            for j in group {
                if !groups[i].contains(&j) {
                    groups[i].push(j)
                }
            }
        } else {
            groups.push(group)
        }
    }
    groups
}

pub(super) fn affinity(g: &Graph, near: &mut [Vec<(usize, i32)>], scope: Scope) {
    for t in transfers(g, scope) {
        let w = (64. * (1 + t.returns) as f64 * t.fraction).round().max(1.) as i32;
        near[t.maker].push((t.receiver, w));
        near[t.receiver].push((t.maker, w));
    }
}

/// Reuse the same solved signal in both directions. Only the residual
/// D - R must come from the common sources. Keep measuring the gross
/// demand D after the exchange, including the local return.
pub(super) fn returns(g: &Graph, poses: &[Pose], scope: Scope) -> BTreeMap<(usize, Point), End> {
    let mut result = BTreeMap::new();
    let mut available: Vec<usize> = g.nets.iter().map(|n| n.sources.len()).collect();
    let mut possible = vec![];
    for t in transfers(g, scope) {
        let (i, j) = (t.maker, t.receiver);
        for (s, supply) in g.cells[j].pins.iter().enumerate().filter(|(_, p)| p.out) {
            let k = supply.net;
            let n = &g.nets[k];
            if available[k] < 2 || n.imports > EPS || n.exports.is_some() || n.pair.is_some() {
                continue;
            }
            for (d, take) in g.cells[i].pins.iter().enumerate() {
                if take.out || take.net != k || take.rate + EPS < supply.rate {
                    continue;
                }
                let start = poses[j].pin(&g.cells[j], *supply).p;
                let stop = poses[i].pin(&g.cells[i], *take).p;
                possible.push((supply.rate, dist(start, stop), stop, t.rate, j, s, i, d));
            }
        }
    }
    // A solved transfer can have several interchangeable physical
    // receivers. Take the shortest viable connection for each return.
    possible.sort_by(|a, b| {
        b.0.total_cmp(&a.0)
            .then_with(|| (a.1, a.2).cmp(&(b.1, b.2)))
            .then_with(|| b.3.total_cmp(&a.3))
    });
    let mut used = BTreeSet::new();
    for (_, _, _, _, j, s, i, d) in possible {
        let supply = g.cells[j].pins[s];
        let k = supply.net;
        let patio = poses[i].pin(&g.cells[i], g.cells[i].pins[d]).p;
        if available[k] < 2 || result.contains_key(&(k, patio)) || !used.insert((j, s)) {
            continue;
        }
        result.insert((k, patio), poses[j].pin(&g.cells[j], supply));
        available[k] -= 1;
    }
    result
}
