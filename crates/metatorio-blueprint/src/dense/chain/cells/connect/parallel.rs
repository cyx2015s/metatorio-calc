//! Throughput can move between two pieces of a single LP variable.
//! Moving x crafts from a later cut to an earlier one consumes x*a
//! more input before their overflow join and x*a less after it. This
//! reduces traffic across the join without changing the final surplus
//! or the combined output x*b. The reverse move can choke the later
//! co-product source even though both result belts have space.
use super::*;
use crate::FluidPortRegistry;

/// Trace the *physical* overflow chain. The earlier producer only needs
/// protection at the common product merge when its requested share
/// exceeds what the actual merge tree can grant under contention.
pub(super) fn upstream(
    g: &Graph,
    poses: &[Pose],
    product: usize,
    next: &[Option<usize>],
    ports: &FluidPortRegistry,
) -> Option<PriorityPath> {
    let output = &g.nets[product];
    if output.sources.len() < 2
        || output.has_tail()
        || output.imports > EPS
        || output.sinks.is_empty()
        || next[product].is_some()
        || next.contains(&Some(product))
        || ports.spoil_ticks(&output.item).is_some()
    {
        return None;
    }

    let mut cuts = Vec::with_capacity(output.sources.len());
    let mut demand = 0.;
    for &i in &output.sources {
        let c = &g.cells[i];
        let [source] = c.sources.as_slice() else {
            return None;
        };
        let [b] = c.a.plan.branches.as_slice() else {
            return None;
        };
        let [(raw, input)] = b.item_inputs.as_slice() else {
            return None;
        };
        let [(made, rate)] = b.item_outputs.as_slice() else {
            return None;
        };
        if c.pins.len() != 2
            || c.wet
            || !b.fluid_inputs.is_empty()
            || !b.fluid_outputs.is_empty()
            || !b.catalyst_items.is_empty()
            || !b.furnace_modes.is_empty()
            || b.is_spoil_buffer
            || raw == made
            || made != &output.item
            || ports.spoil_ticks(raw).is_some()
        {
            return None;
        }
        let feed = c.pins.iter().find(|p| !p.out)?;
        let exit = *c.pins.iter().find(|p| p.out)?;
        let n = &g.nets[feed.net];
        if n.item != *raw
            || !n.sinks.contains(&i)
            || n.sources.is_empty()
            || n.imports > EPS
            || exit.net != product
            || (*input - feed.rate).abs() > EPS
            || (*rate - exit.rate).abs() > EPS
            || feed.rate <= EPS
            || exit.rate <= EPS
        {
            return None;
        }
        demand += exit.rate;
        cuts.push((feed.net, *source, exit.rate / feed.rate, i, exit));
    }
    cuts.sort_unstable_by_key(|v| v.0);
    let (first, origin, gain, i, exit) = cuts[0];
    // Incoming spill before the first cut is unchanged by the move.
    // Only the interval across which the material moves must be private.
    if !lead_is_safe(g, first, i, origin)
        || cuts[1..]
            .iter()
            .any(|&(n, _, _, j, _)| g.nets[n].sinks.as_slice() != [j])
        || !cuts.windows(2).all(|q| next[q[0].0] == Some(q[1].0))
        || !cuts
            .iter()
            .all(|&(_, from, ratio, _, _)| from == origin && (ratio - gain).abs() <= EPS * gain)
        || g.nets[cuts.last()?.0].exports.unwrap_or(0.) <= EPS
    {
        return None;
    }
    Some(PriorityPath {
        head: poses[i].pin(&g.cells[i], exit).p,
        required: exit.rate,
        fair: demand,
        forks: vec![],
    })
}

/// A cut can straddle two product belts. A smaller sibling on the
/// first feed takes the first tap (see the ordering in connect::make).
/// Even a fair fork grants that sibling at least its planned fraction.
/// The priority change only draws from what continues past that tap.
fn lead_is_safe(g: &Graph, feed: usize, head: usize, origin: usize) -> bool {
    let sinks = &g.nets[feed].sinks;
    if sinks.as_slice() == [head] {
        return true;
    }
    let [a, b] = sinks.as_slice() else {
        return false;
    };
    let other = if *a == head { *b } else { *a };
    let rate = |id: usize| {
        let c = g.cells.get(id)?;
        if c.sources.as_slice() != [origin] || c.pins.len() != 2 {
            return None;
        }
        let pin = c.pins.iter().find(|p| !p.out && p.net == feed)?;
        let [branch] = c.a.plan.branches.as_slice() else {
            return None;
        };
        let [(raw, demand)] = branch.item_inputs.as_slice() else {
            return None;
        };
        if *raw != g.nets[feed].item || (*demand - pin.rate).abs() > EPS || pin.rate <= EPS {
            return None;
        }
        Some(tap_rank(*demand))
    };
    matches!((rate(other),rate(head)),(Some(sibling),Some(lead)) if sibling < lead)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_order_comes_from_communicating_cuts_not_the_cell_order() {
        let (mut g, _) = super::super::super::tests::sample(3);
        let ports = FluidPortRegistry::from_raw_dump(&serde_json::json!({}));
        let make = |cut, rate| {
            let mut c = g.cells[0].clone();
            c.pins[0].net = cut;
            c.pins[0].rate = rate;
            c.pins[1].net = 3;
            c.pins[1].rate = rate * 0.3;
            let b = &mut c.a.plan.branches[0];
            b.item_inputs[0].1 = rate;
            b.item_outputs[0].1 = rate * 0.3;
            c
        };
        g.cells = vec![make(2, 2.), make(0, 12.), make(1, 4.)];
        let mut feed = g.nets[0].clone();
        feed.imports = 0.;
        g.nets = vec![feed.clone(), feed.clone(), feed, g.nets[1].clone()];
        g.reindex(&BTreeSet::new());
        for n in &mut g.nets[..3] {
            n.sources.push(3);
        }
        g.nets[2].exports = Some(6.);
        g.nets[3].sinks.push(4);
        let poses = [
            Pose::default(),
            Pose {
                x: 50,
                ..Default::default()
            },
            Pose::default(),
        ];
        let chain = [Some(1), Some(2), None, None];
        let trace = |g: &Graph| upstream(g, &poses, 3, &chain, &ports);
        let path = trace(&g).unwrap();
        assert_eq!(path.head, poses[1].pin(&g.cells[1], g.cells[1].pins[1]).p);
        assert!((path.required - 3.6).abs() < EPS && (path.fair - 5.4).abs() < EPS);
        let mut broken = chain;
        broken[1] = None;
        assert!(upstream(&g, &poses, 3, &broken, &ports).is_none());
        let mut other = g.clone();
        other.cells[0].sources[0] += 1;
        assert!(trace(&other).is_none());
        let mut altered = g.clone();
        altered.cells[0].a.plan.branches[0].item_outputs[0].1 = 0.5;
        altered.cells[0].pins[1].rate = 0.5;
        assert!(trace(&altered).is_none());
        let mut competing = g.clone();
        competing.nets[1].sinks.push(5);
        assert!(trace(&competing).is_none());
        // Spill from a previous partition of the same item is upstream
        // of every move in this suffix. A shared *interior* cut is not.
        let mut offset = g.clone();
        offset.nets.insert(0, g.nets[0].clone());
        for c in &mut offset.cells {
            for p in &mut c.pins {
                p.net += 1;
            }
        }
        let chain = [Some(1), Some(2), Some(3), None, None];
        assert!(upstream(&offset, &poses, 4, &chain, &ports).is_some());

        let mut later = g.clone();
        later.nets.push(later.nets[3].clone());
        let mut sibling = g.cells[0].clone();
        sibling.pins[0].net = 0;
        sibling.pins[1].net = 4;
        later.cells.push(sibling);
        later.nets[0].sinks.push(3);
        assert!(trace(&later).is_some());
        later.cells[3].pins[0].rate = 14.;
        later.cells[3].a.plan.branches[0].item_inputs[0].1 = 14.;
        assert!(trace(&later).is_none());
        later.cells[3].pins[0].rate = 2.;
        later.cells[3].a.plan.branches[0].item_inputs[0].1 = 2.;
        later.cells[3].sources[0] += 1;
        assert!(trace(&later).is_none());
        g.nets[2].exports = Some(0.);
        assert!(trace(&g).is_none());
    }
}
