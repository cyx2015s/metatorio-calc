//! Check the physical priority and isolation of contingent recovery.
//! A valid pair cannot substitute a chest or a product drain for one
//! of its return legs. It can accept only the spill of a real consumer.
use super::*;

pub(super) fn isolated(
    layout: &crate::LayoutReport,
    belts: &Graph,
    entities: &HashMap<u32, &BlueprintEntity>,
    spec: &crate::BeltSpec,
) -> bool {
    if layout.recovery_loops.is_empty() {
        return true;
    }
    let mut private = HashSet::new();
    let mut internal = HashSet::new();
    let mut feeds = HashSet::new();
    for q in &layout.recovery_loops {
        private.extend(
            q.units
                .into_iter()
                .chain(q.bins)
                .chain(q.hands)
                .chain([q.feed]),
        );
        feeds.insert(q.feed);
        internal.insert((q.feed, q.bins[0]));
        for side in 0..2 {
            internal.insert((q.units[side], q.bins[side]));
            internal.insert((q.bins[side], q.hands[side]));
            internal.insert((q.hands[side], q.units[1 - side]));
        }
    }
    // Two parents on the feed leg could bypass the priority fork.
    let mut parent = HashMap::new();
    let mut exits = HashSet::new();
    for &(from, to) in &belts.edges {
        if !feeds.contains(&to.0) && (private.contains(&from.0) || private.contains(&to.0)) {
            if !internal.remove(&(from.0, to.0)) {
                return false;
            }
            continue;
        }
        parent
            .entry(to.0)
            .and_modify(|v| *v = None)
            .or_insert(Some(from));
        if from.1 < 2 {
            exits.insert(from);
        }
    }
    if !internal.is_empty() {
        return false;
    }
    for feed in feeds {
        let mut id = feed;
        let mut seen = HashSet::new();
        loop {
            let Some(&Some(Port(prev, half))) = parent.get(&id) else {
                return false;
            };
            let Some(e) = entities.get(&prev) else {
                return false;
            };
            if !seen.insert(prev) || !belt(e, spec) {
                return false;
            }
            if e.name == spec.splitter_name {
                let Some(priority) = e.output_priority.as_deref() else {
                    return false;
                };
                let preferred = match priority {
                    "left" => 0,
                    "right" => 1,
                    _ => return false,
                };
                if e.filter.is_some()
                    || half != 1 - preferred
                    || !exits.contains(&Port(prev, preferred))
                {
                    return false;
                }
                break;
            }
            id = prev;
        }
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn secondary_drain_requires_an_intact_loop_and_an_active_priority_path() {
        let spec = LayoutOptions::default().effective_belt_spec();
        let mut bp = Blueprint::new("", None, vec![]);
        let mut fork = BlueprintEntity::new(1, &spec.splitter_name, 0., 0.);
        fork.output_priority = Some("left".into());
        bp.entities.push(fork);
        bp.entities
            .push(BlueprintEntity::new(2, &spec.belt_name, 0., 1.));
        let layout = crate::LayoutReport {
            recovery_loops: vec![crate::layout::RecoveryLoop {
                item: "slag".into(),
                feed: 3,
                units: [4, 5],
                bins: [6, 7],
                hands: [8, 9],
            }],
            ..Default::default()
        };
        let mut g = Graph::default();
        g.link(Port(1, 1), Port(2, 0));
        for (a, b) in [
            (1, 10),
            (2, 3),
            (3, 6),
            (6, 8),
            (8, 5),
            (5, 7),
            (7, 9),
            (9, 4),
            (4, 6),
        ] {
            g.link(Port(a, 0), Port(b, 0));
        }
        let valid = |g: &Graph, bp: &Blueprint| {
            let by_id = bp.entities.iter().map(|e| (e.entity_number, e)).collect();
            isolated(&layout, g, &by_id, &spec)
        };
        assert!(valid(&g, &bp));
        bp.entities[0].output_priority = Some("right".into());
        assert!(!valid(&g, &bp));
        bp.entities[0].output_priority = Some("left".into());
        g.link(Port(7, 0), Port(10, 0));
        assert!(!valid(&g, &bp));
        g.edges.pop();
        g.link(Port(11, 0), Port(2, 0));
        assert!(!valid(&g, &bp));
        g.edges.pop();
        g.edges.pop();
        assert!(!valid(&g, &bp));
    }
}
