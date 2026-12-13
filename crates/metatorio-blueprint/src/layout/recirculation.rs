//! Keep perishable imports moving past the last pickup. A mixed belt
//! already has two side loads. Return both lanes to its free back edge
//! without changing sides, and tunnel the outside feed under the return.
use super::{Blueprint, BusPlan, Direction, FluidPortRegistry, LayoutOptions, LayoutReport};
use crate::belt_routing::BeltPort;
use crate::topology::{Geometry, Tile, dir, step};
use std::collections::HashMap;

pub(super) fn attach(
    bp: &mut Blueprint,
    layout: &mut LayoutReport,
    plan: &BusPlan,
    ports: &FluidPortRegistry,
    opt: &LayoutOptions,
) {
    if opt.belt_stack_size != 1 {
        return;
    }
    let spec = opt.effective_belt_spec();
    if spec.max_underground_span() < 2 {
        return;
    }
    let candidates: Vec<_> = layout
        .mixed_belt_inputs
        .iter()
        .filter_map(|(&stem, pair)| {
            // Only the outside lane of an offset east feeder. Leave loops
            // with catalysts, spoilage filters or two perishable inputs alone.
            let b = plan
                .branches
                .get(*layout.mixed_input_branches.get(&stem)?)?;
            if !b.catalyst_items.is_empty()
                || b.item_inputs.len() != 4
                || pair.left != b.item_inputs[3].0
                || pair.right != b.item_inputs[2].0
                || !ports.spoils_without_item(&pair.left)
                || ports.spoil_ticks(&pair.right).is_some()
                || !plan.external_items.iter().any(|(k, _)| *k == pair.left)
                || plan
                    .branches
                    .iter()
                    .any(|b| b.item_outputs.iter().any(|(k, _)| *k == pair.left))
            {
                return None;
            }
            Some((stem, b.item_inputs[3].1))
        })
        .collect();
    if candidates.is_empty() {
        return;
    }
    let mut tiles = HashMap::<Tile, usize>::new();
    let geom = Geometry::new(plan, opt);
    let mut next = 0;
    for (i, e) in bp.entities.iter().enumerate() {
        next = next.max(e.entity_number);
        let (x, y, w, h) = geom.rect(e);
        for cx in x..x + w {
            for cy in y..y + h {
                tiles.insert((cx, cy), i);
            }
        }
    }
    let (x0, y0, x1, y1) = layout.bounding_box;
    'candidate: for (id, rate) in candidates {
        let Some(stem) = bp.entities.iter().find(|e| e.entity_number == id) else {
            continue;
        };
        let forward = dir(stem);
        let out = match forward {
            Direction::North => Direction::West,
            Direction::South => Direction::East,
            _ => continue,
        };
        let inward = out.opposite();
        let back = forward.opposite();
        let start = (
            stem.position.x.floor() as i32,
            stem.position.y.floor() as i32,
        );
        // Coordinates relative to the original merge. Down follows the
        // row and right points away from the machines on either fold.
        //
        //      v c ^    c/C = underground input and output
        //      v < <    the return crosses above the incoming eggs
        //      v C ^
        //    > v < ^    three incoming belts, two distinct side loads
        //    v <   ^
        //    ...   ^
        //    > > > ^
        let pt = |x, y| step(step(start, out, x), forward, y);
        let belt = |x, y, d| {
            tiles.get(&pt(x, y)).is_some_and(|&i| {
                let e = &bp.entities[i];
                e.name == spec.belt_name && dir(e) == d && e.control_behavior.is_none()
            })
        };
        if !belt(0, 0, forward)
            || !belt(0, 1, inward)
            || !belt(-1, 0, out)
            || !belt(1, 0, inward)
            || !(-3..=-1).all(|y| belt(1, y, forward))
        {
            continue;
        }
        // A turn immediately above the tunnel would force a side load
        // into an underground mouth. Slide the merge one row down if
        // there is a clear straight before the first pickup.
        let shift = i32::from(!belt(1, -4, forward));
        let mut tail = 1;
        while belt(-1, tail, forward) {
            tail += 1;
        }
        if tail < 3 || !belt(-1, tail, out) {
            continue;
        }
        // Size the loop only for a low-rate import. A faster stream
        // still needs the original straight feed and its larger buffer.
        let transit = f64::from(tail + 2) * 8. / spec.items_per_sec;
        if !rate.is_finite() || rate <= 0. || 2. * transit * rate + 4. > 16. {
            continue;
        }
        if shift > 0
            && (tiles.contains_key(&pt(0, 2))
                || !tiles
                    .get(&pt(-1, -1))
                    .is_some_and(|&i| dir(&bp.entities[i]) == forward)
                || tiles
                    .get(&pt(-3, 1))
                    .is_some_and(|&i| ports.inserter_reach(&bp.entities[i].name) == Some(2)))
        {
            continue;
        }
        // Keep existing tunnels intact. Even a mouth pointing in the
        // other direction would interrupt a tunnel on the same axis.
        for n in 4..=spec.max_underground_span() + 2 {
            if let Some(&i) = tiles.get(&pt(1, shift - n)) {
                let e = &bp.entities[i];
                if e.name == spec.underground_name && crate::topology::same_axis(dir(e), forward) {
                    if e.io_type.as_deref() == Some("input") && dir(e) == forward
                        || e.io_type.as_deref() == Some("output") && dir(e) == back
                    {
                        continue 'candidate;
                    }
                    break;
                }
            }
        }
        let mut path = vec![(pt(0, tail), out), (pt(1, tail), out)];
        path.extend((shift - 1..=tail).rev().map(|y| (pt(2, y), back)));
        path.extend([(pt(2, shift - 2), inward), (pt(0, shift - 2), forward)]);
        if shift == 0 {
            path.push((pt(0, -1), forward));
        } else {
            path.extend([(pt(1, 1), inward), (pt(0, 2), inward)]);
        }
        for &((x, y), direction) in &path {
            if x < x0 || y < y0 || x > x1 || y > y1 || tiles.contains_key(&(x, y)) {
                continue 'candidate;
            }
            // An otherwise dangling belt or splitter next to a free
            // tile would turn the return bend into a side load.
            for facing in [out, inward, forward, back] {
                let tile = step((x, y), facing, -1);
                if tile == pt(-1, tail) {
                    continue;
                }
                if let Some(&i) = tiles.get(&tile) {
                    let source = &bp.entities[i];
                    if dir(source) == facing
                        && BeltPort::from_entity(source, &spec).is_some_and(|port| {
                            port.connects_to(facing, BeltPort::Surface, direction)
                        })
                    {
                        continue 'candidate;
                    }
                }
            }
        }
        let mut template = stem.clone();
        if shift != 0 {
            bp.entities[tiles[&pt(-1, 0)]].direction = Some(forward.as_u8());
            bp.entities[tiles[&pt(-1, 1)]].direction = Some(out.as_u8());
            let (a, b) = (tiles[&pt(0, 0)], tiles[&pt(0, 1)]);
            bp.entities[b].direction = Some(forward.as_u8());
            // The merge id is the sensor and the key in both input
            // maps. Move the entities with their numbers intact.
            let [old, new] = bp
                .entities
                .get_disjoint_mut([a, b])
                .expect("distinct belt cells");
            std::mem::swap(&mut old.position, &mut new.position);
            tiles.insert(pt(0, 0), b);
            tiles.insert(pt(0, 1), a);
        }
        for (y, kind) in [(shift - 3, "input"), (shift - 1, "output")] {
            let e = &mut bp.entities[tiles[&pt(1, y)]];
            e.direction = Some(forward.as_u8());
            e.name = spec.underground_name.clone();
            e.io_type = Some(kind.to_string());
        }
        bp.entities[tiles[&pt(1, shift - 2)]].direction = Some(inward.as_u8());
        for ((x, y), direction) in path {
            next += 1;
            template.entity_number = next;
            template.position.x = f64::from(x) + 0.5;
            template.position.y = f64::from(y) + 0.5;
            template.direction = Some(direction.as_u8());
            tiles.insert((x, y), bp.entities.len());
            bp.entities.push(template.clone());
        }
        layout.circulating_inputs.push(id);
    }
    layout.total_entities = bp.entities.len();
}
