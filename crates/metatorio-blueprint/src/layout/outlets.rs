//! Collect a pair of full half-belts into a single exit. Both deliveries
//! can occupy the same side of their respective belts; a splitter would
//! preserve that side. Opposing side loads explicitly use opposite lanes.
use super::{Blueprint, BusPlan, Direction, GridBuilder, LayoutOptions, LayoutReport};

type Tile = (i32, i32);
type Path = Vec<(Tile, Direction)>;

/// Both tails start beyond the existing envelope. A pair on adjacent
/// rows needs one extra bend. Leave all unrelated port rows untouched.
fn tails(
    x: i32,
    top: i32,
    bottom: i32,
    dir: Direction,
    free: impl Fn(i32) -> bool,
) -> Option<[Path; 2]> {
    use Direction::{North, South};
    let dx = dir.delta().0;
    if dx == 0 || top >= bottom || !(top..=bottom).all(&free) {
        return None;
    }
    let a = x + dx;
    let b = a + dx;
    if bottom == top + 1 {
        if free(top - 1) {
            let join = ((b, top), dir);
            return Some([
                vec![
                    ((a, top), North),
                    ((a, top - 1), dir),
                    ((b, top - 1), South),
                    join,
                ],
                vec![((a, bottom), dir), ((b, bottom), North), join],
            ]);
        }
        if free(bottom + 1) {
            let join = ((b, bottom), dir);
            return Some([
                vec![((a, top), dir), ((b, top), South), join],
                vec![
                    ((a, bottom), South),
                    ((a, bottom + 1), dir),
                    ((b, bottom + 1), North),
                    join,
                ],
            ]);
        }
        return None;
    }
    let mid = top + (bottom - top) / 2;
    let join = ((a, mid), dir);
    let mut north: Path = (top..mid).map(|y| ((a, y), South)).collect();
    let mut south: Path = (mid + 1..=bottom).rev().map(|y| ((a, y), North)).collect();
    north.push(join);
    south.push(join);
    Some([north, south])
}

pub(crate) fn collect(
    bp: &mut Blueprint,
    r: &mut LayoutReport,
    plan: &BusPlan,
    opt: &LayoutOptions,
) {
    if opt.belt_stack_size <= 1 || opt.keep_bus_straight || !r.line_bounds.is_empty() {
        return;
    }
    let [(item, rate)] = plan.target_outputs.as_slice() else {
        return;
    };
    let belt = opt.effective_belt_spec();
    let capacity = crate::belt_lanes::lane_capacity(belt.items_per_sec);
    if *rate <= capacity + 1e-6 || *rate > 2. * capacity + 1e-6 {
        return;
    }
    let ends = r.terminals(plan);
    let mut exits: Vec<_> = r
        .bus_item_lanes
        .iter()
        .zip(&ends.items)
        .enumerate()
        .filter_map(|(i, (l, e))| {
            let flow = e.output?;
            (&l.item == item && flow > 0. && flow <= capacity + 1e-6).then_some((
                i,
                *l.path.last()?,
                flow,
            ))
        })
        .collect();
    exits.sort_by_key(|e| e.1.1);
    let &[(first, (x, top), a), (last, (other, bottom), b)] = exits.as_slice() else {
        return;
    };
    if x != other || (a + b - rate).abs() > 1e-6 {
        return;
    }
    let (left, _, right, _) = r.bounding_box;
    let facing = |row: i32| {
        bp.entities
            .iter()
            .find(|e| {
                e.name == belt.belt_name
                    && e.position.x == x as f64 + 0.5
                    && e.position.y == row as f64 + 0.5
            })
            .and_then(|e| e.direction)
            .and_then(Direction::from_u8)
    };
    let Some(dir) = facing(top) else {
        return;
    };
    if facing(bottom) != Some(dir) {
        return;
    }
    let edge = match dir {
        Direction::East => right,
        Direction::West => left,
        _ => return,
    };
    let Some(ports) = r.production_ports(plan, 0) else {
        return;
    };
    // A feeder on the opposite edge can legitimately use the same
    // row. Westbound exits must still clear the whole inlet corridor.
    let free = |y| {
        !ports.iter().any(|p| {
            p.y == y
                && (p.x.abs_diff(x) <= 4 || (!p.output && dir == Direction::West))
                && !(p.output && !p.fluid && p.resource == item)
        })
    };
    let Some(mut paths) = tails(edge, top, bottom, dir, free) else {
        return;
    };
    // A folded row can end a few tiles inside the rectangle. Only
    // extend along two clear straight runs to the common outer face.
    if edge != x {
        let dx = dir.delta().0;
        let geom = crate::topology::Geometry::new(plan, opt);
        let lo = edge.min(x + dx);
        let hi = edge.max(x + dx);
        if bp.entities.iter().any(|e| {
            let (u, v, w, h) = geom.rect(e);
            u <= hi && u + w > lo && [top, bottom].iter().any(|&y| v <= y && y < v + h)
        }) {
            return;
        }
        for (path, y) in paths.iter_mut().zip([top, bottom]) {
            let head = (1..=(edge - x).abs()).map(|i| ((x + dx * i, y), dir));
            path.splice(..0, head);
        }
    }
    let mut extension = GridBuilder::new();
    extension.next_id = bp
        .entities
        .iter()
        .map(|e| e.entity_number)
        .max()
        .unwrap_or(0)
        + 1;
    for (i, path) in paths.iter().enumerate() {
        for &((u, v), d) in &path[..path.len() - i] {
            if extension.place_belt_spec(&belt, u, v, d).is_err() {
                return;
            }
        }
    }
    for (i, path) in [first, last].into_iter().zip(paths) {
        let lane = &mut r.bus_item_lanes[i];
        for ((u, v), _) in path {
            lane.path.push((u, v));
            lane.x_end = u;
            r.bounding_box.0 = r.bounding_box.0.min(u);
            r.bounding_box.1 = r.bounding_box.1.min(v);
            r.bounding_box.2 = r.bounding_box.2.max(u);
            r.bounding_box.3 = r.bounding_box.3.max(v);
        }
    }
    bp.entities.extend(extension.entities);
    r.total_entities = bp.entities.len();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn paired_outlets_meet_only_at_the_opposing_side_load() {
        for dir in [Direction::East, Direction::West] {
            for gap in 1..=8 {
                for blocked in [5, 15] {
                    let [n, s] = tails(8, 6, 6 + gap, dir, |y| y != blocked).unwrap();
                    assert_eq!(n.last(), s.last());
                    assert_eq!(n[n.len() - 2].1, Direction::South);
                    assert_eq!(s[s.len() - 2].1, Direction::North);
                    let mut occupied = std::collections::BTreeSet::new();
                    for (i, p) in [n, s].into_iter().enumerate() {
                        for pair in p.windows(2) {
                            let ((x, y), d) = pair[0];
                            let (u, v) = d.delta();
                            assert_eq!(pair[1].0, (x + u, y + v));
                        }
                        for &(tile, _) in &p[..p.len() - i] {
                            assert!(occupied.insert(tile));
                        }
                    }
                }
            }
            assert!(tails(0, 0, 1, dir, |y| (0..2).contains(&y)).is_none());
            assert!(tails(0, 0, 3, dir, |y| y != 1).is_none());
        }
    }
}
