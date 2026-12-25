//! Resolve a selected saleable product into physical storage before
//! choosing external edges. A box is a sink, never a substitute for a
//! belt with unlimited throughput. Budget an actual hand for every bin.
use super::*;
use crate::{OutputChest, layout::power::Coverage};
use std::collections::HashSet;

pub(super) fn variants(
    c: Candidate,
    opts: &LayoutOptions,
    ports: &FluidPortRegistry,
) -> Vec<Candidate> {
    if opts.boxed_outputs.is_empty()
        || !c
            .layout
            .item_ports
            .iter()
            .any(|p| p.output && p.rate > 0. && opts.boxed_outputs.contains(&p.resource))
    {
        return vec![c];
    }
    let mut results = vec![];
    // Try the available side pockets first, then keep adjacent outlets
    // independent by placing the hands end-on. Try both port orders.
    for order in 0..3 {
        if let Some(v) = install(&c, opts, ports, order)
            && !results
                .iter()
                .any(|q: &Candidate| q.blueprint == v.blueprint)
        {
            results.push(v);
        }
    }
    results.sort_by_key(|v| v.layout.compact_score());
    results
}

fn install(
    c: &Candidate,
    opts: &LayoutOptions,
    ports: &FluidPortRegistry,
    order: usize,
) -> Option<Candidate> {
    let name = ports.output_container()?;
    let arm = &opts.inserter_name;
    if ports.inserter_reach(arm) != Some(1) {
        return None;
    }
    let belt = opts.effective_belt_spec();
    let geometry = Geometry::new(&c.plan, opts);
    let mut next = c.clone();
    let layout = &mut next.layout;
    let mut targets = Vec::new();
    layout.item_ports.retain(|p| {
        if p.output && p.rate > 0. && opts.boxed_outputs.contains(&p.resource) {
            targets.push(p.clone());
            false
        } else {
            true
        }
    });
    if targets.is_empty() {
        return None;
    }
    if order == 1 {
        targets.reverse();
    }
    let bp = &mut next.blueprint;
    let mut bounds = Bounds::of(layout);
    let mut old = vec![];
    let mut blocked = HashSet::new();
    for e in &bp.entities {
        let r = geometry.rect(e);
        if e.name == opts.pole_name {
            old.push((e.entity_number, r.0, r.1));
        }
        blocked.extend(cells(r));
    }
    let supply = Coverage::new(
        &old.iter()
            .map(|&(i, x, y)| (i as usize, x, y))
            .collect::<Vec<_>>(),
        opts,
    );
    let mut need = vec![];
    let mut serial = next_id(bp);
    let mut put = |name: &str, (x, y): Tile, d: Option<Direction>| {
        let mut e = BlueprintEntity::new(serial, name, x as f64 + 0.5, y as f64 + 0.5);
        e.direction = d.map(Direction::as_u8);
        bp.entities.push(e);
        serial += 1;
        serial - 1
    };
    let active = layout.item_ports.iter().chain(&layout.fluid_ports);
    for (index, p) in targets.iter().enumerate() {
        let capacity = ports.arm_rate_with_limit(
            arm,
            opts.tech_bonuses,
            ports.hand_limit_for_item(&p.resource, None),
        );
        if !capacity.is_finite() || capacity <= 0. {
            return None;
        }
        let hands = crate::boundary::minimum(p.rate, capacity).max(1);
        // Bound one outlet's search even for modded hands whose swing
        // is orders of magnitude slower than the belt.
        if hands > 1024 {
            return None;
        }
        let guarded = |tile| {
            active.clone().chain(&targets[index + 1..]).any(|q| {
                let (dx, dy) = q.side.delta();
                let (x, y): Tile = tile;
                let n = (x - q.x) * dx + (y - q.y) * dy;
                n > 0 && advance(q.tile(), q.side, n) == tile
            })
        };
        let lateral = if matches!(p.side, North | South) {
            West
        } else {
            North
        };
        let mut left = hands;
        // A hand can pick from a disabled transport belt. Leave the
        // counted tile upstream so storage can never bypass a release gate.
        let mut i = i32::from(c.layout.export_quota.as_ref().is_some_and(|q| {
            q.gates.get(&p.resource).is_some_and(|id| {
                c.blueprint.entities.iter().any(|e| {
                    e.entity_number == *id
                        && e.name == belt.belt_name
                        && geometry.rect(e) == (p.x, p.y, 1, 1)
                })
            })
        }));
        loop {
            let at = advance(p.tile(), p.side, i);
            if i > 0 {
                if blocked.contains(&at) || guarded(at) {
                    return None;
                }
                put(&belt.belt_name, at, Some(p.side));
                blocked.insert(at);
                bounds = bounds.add((at.0, at.1, 1, 1));
            }
            let mut spots = Vec::new();
            for d in [p.side, lateral, lateral.opposite()] {
                let hand = advance(at, d, 1);
                let bin = advance(at, d, 2);
                if [hand, bin]
                    .iter()
                    .any(|t| blocked.contains(t) || guarded(*t))
                {
                    continue;
                }
                let load = (hand.0, hand.1, 1, 1);
                let area = bounds.add((bin.0, bin.1, 1, 1)).area();
                let unpowered = supply.suppliers(load).next().is_none();
                let penalty = order == 2 && d != p.side;
                spots.push(((penalty, area, unpowered), d, load, bin));
            }
            spots.sort_by_key(|s| s.0);
            // Never seal a belt that still needs another pickup further
            // along it. Both sides of the last tile are valid as well.
            if left > 1 {
                spots.sort_by_key(|s| s.1 == p.side);
            }
            for ((_, _, unpowered), d, load, bin) in spots {
                if d == p.side && left > 1 {
                    continue;
                }
                let hand = (load.0, load.1);
                put(arm, hand, Some(d.opposite()));
                let entity = put(name, bin, None);
                layout.output_chests.push(OutputChest {
                    resource: p.resource.clone(),
                    rate: p.rate / hands as f64,
                    entity,
                });
                blocked.extend([hand, bin]);
                if unpowered {
                    need.push(load);
                }
                bounds = bounds.add((bin.0, bin.1, 1, 1));
                left -= 1;
                if left == 0 {
                    break;
                }
            }
            if left == 0 {
                break;
            }
            i += 1;
            if i as usize > hands + 16 || bounds.area() > MAX_AREA {
                return None;
            }
        }
    }
    if bounds.area() > MAX_AREA {
        return None;
    }
    let mut obstacles: Vec<_> = bp.entities.iter().map(|e| geometry.rect(e)).collect();
    for p in active {
        for k in 1..=bounds.distance(p.tile(), p.side).max(3) {
            let (x, y) = advance(p.tile(), p.side, k);
            obstacles.push((x, y, 1, 1));
        }
    }
    let (b, added) =
        construction::power_additions(bp, opts, bounds, Edges::default(), &obstacles, &need, &old)?;
    opts.set_entity_qualities(&mut bp.entities[c.blueprint.entities.len()..], |_| false);
    layout.total_poles += added;
    b.set(&mut next);
    Some(next)
}
