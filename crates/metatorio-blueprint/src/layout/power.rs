//! Short copper connections and relay sites between separated panels.
//! Wire distance is centre-to-centre. All poles on one grid have the
//! same footprint, so their top-left tiles give identical distances.
use std::cmp::Reverse;
use std::collections::{BinaryHeap, HashMap, VecDeque};

mod coverage;
mod prune;
pub(crate) use coverage::missing;
pub(crate) use prune::optimize;

/// Reserve the next pole before optional inserters fill both sides of
/// a tightly packed row. Picking the last tile of every other machine
/// leaves a one-tile blind spot with four-tile machines and 7x7 supply.
/// Keep the first two rows available for unloading and long pickup.
pub(super) fn packed_pole_rows(
    n: usize,
    height: i32,
    options: &crate::LayoutOptions,
) -> Vec<Option<i32>> {
    let mut rows = vec![None; n];
    if n < 2 || height < 1 {
        return rows;
    }
    // A consumer one tile high must overlap the supply square strictly.
    // At 3.5 tiles' reach, offsets 0..=3 fit but offset 4 only touches.
    let radius = (options.supply_distance() + 0.5).ceil() as i32 - 1;
    let span = radius.saturating_mul(2).saturating_add(1);
    if options.pole_size() != (1, 1) || height < 3 || span < height || span >= 2 * height {
        for slot in rows.iter_mut().step_by(2) {
            *slot = Some(height - 1);
        }
        return rows;
    }
    let mut position = radius.min(height - 1).max(2);
    while let Some(slot) = rows.get_mut((position / height) as usize) {
        *slot = Some(position % height);
        let next = position + span;
        // For the next candidate, retreat to the preceding machine's
        // last row if the first two rows would be needed for a pole.
        position = if next % height < 2 {
            next - next % height - 1
        } else {
            next
        };
    }
    rows
}

type Tile = (i32, i32);
type Point = (u32, i32, i32);

fn xy(p: Point) -> Tile {
    (p.1, p.2)
}
fn distance(a: Tile, b: Tile) -> i64 {
    let dx = i64::from(a.0) - i64::from(b.0);
    let dy = i64::from(a.1) - i64::from(b.1);
    dx.saturating_mul(dx).saturating_add(dy.saturating_mul(dy))
}

/// Only the eight surrounding buckets and the current bucket can
/// contain reachable neighbours. A heap tie is settled by the original
/// indices, independent of insertion order and hash randomisation.
fn links(points: &[Point], reach: f64) -> Vec<Vec<(usize, i64)>> {
    let mut contacts = vec![vec![]; points.len()];
    let mut grid = HashMap::<Tile, Vec<usize>>::new();
    let side = (reach.ceil() as i32).max(1);
    let limit = reach * reach + 1e-6;
    for (i, &p) in points.iter().enumerate() {
        let (x, y) = (p.1.div_euclid(side), p.2.div_euclid(side));
        for a in x.saturating_sub(1)..=x.saturating_add(1) {
            for b in y.saturating_sub(1)..=y.saturating_add(1) {
                let Some(bucket) = grid.get(&(a, b)) else {
                    continue;
                };
                for &j in bucket {
                    let d = distance(xy(p), xy(points[j]));
                    if d as f64 <= limit {
                        contacts[i].push((j, d));
                        contacts[j].push((i, d));
                    }
                }
            }
        }
        grid.entry((x, y)).or_default().push(i);
    }
    contacts
}

pub(super) fn forest(points: &[Point], reach: f64, connector: u32) -> Vec<[u32; 4]> {
    extend(points, 0, reach, connector)
}

/// Treat an already wired grid as a single root. Attaching temporary
/// equipment must not add shortcuts between production poles or replace
/// a single wire in the factory.
pub(crate) fn extend(points: &[Point], fixed: usize, reach: f64, connector: u32) -> Vec<[u32; 4]> {
    let graph = links(points, reach);
    let mut seen = vec![false; points.len()];
    let mut frontier = BinaryHeap::new();
    for i in 0..fixed.min(points.len()) {
        frontier.push(Reverse((0, i, i)));
    }
    let mut wires = Vec::with_capacity(points.len().saturating_sub(1));
    for i in 0..points.len() {
        if seen[i] {
            continue;
        }
        frontier.push(Reverse((0, i, i)));
        while let Some(Reverse((_, u, v))) = frontier.pop() {
            if seen[v] {
                continue;
            }
            seen[v] = true;
            if u != v {
                wires.push([points[u].0, connector, points[v].0, connector]);
            }
            for &(next, d) in &graph[v] {
                if !seen[next] {
                    frontier.push(Reverse((d, v, next)));
                }
            }
        }
    }
    wires
}

fn components(points: &[Point], reach: f64) -> (Vec<usize>, Vec<usize>) {
    let graph = links(points, reach);
    let mut labels = vec![usize::MAX; points.len()];
    let mut sizes = Vec::new();
    for i in 0..points.len() {
        if labels[i] != usize::MAX {
            continue;
        }
        let label = sizes.len();
        labels[i] = label;
        let mut todo = vec![i];
        let mut count = 0;
        while let Some(u) = todo.pop() {
            count += 1;
            for &(v, _) in &graph[u] {
                if labels[v] == usize::MAX {
                    labels[v] = label;
                    todo.push(v);
                }
            }
        }
        sizes.push(count);
    }
    (labels, sizes)
}

/// Find one complete bridge. Starting from the smallest component keeps
/// the search local on large grids. Reserve machine, belt and port tiles
/// via the caller's footprint check. No partial bridge is committed.
pub(crate) fn bridge(
    points: &[Point],
    reach: f64,
    (w, h): Tile,
    clear: impl Fn(Tile) -> bool,
) -> Vec<Tile> {
    if points.len() < 2 || !reach.is_finite() || reach < 1. {
        return vec![];
    }
    let (labels, sizes) = components(points, reach);
    if sizes.len() < 2 {
        return vec![];
    }
    let root = sizes.iter().enumerate().min_by_key(|&(_, n)| n).unwrap().0;
    let mut start = Vec::new();
    let mut goals = Vec::new();
    for (&p, group) in points.iter().zip(labels) {
        if group == root {
            start.push(xy(p));
        } else {
            goals.push(xy(p));
        }
    }
    let limit = reach * reach + 1e-6;
    let rank = |&p: &Tile| goals.iter().map(|&q| distance(p, q)).min().unwrap();
    start.sort_by_cached_key(rank);
    let a = start[0];
    let b = *goals.iter().min_by_key(|&&q| distance(a, q)).unwrap();
    let middle = (a.0 + (b.0 - a.0) / 2, a.1 + (b.1 - a.1) / 2);
    if clear(middle) && distance(a, middle) as f64 <= limit && distance(b, middle) as f64 <= limit {
        return vec![middle];
    }
    // A blocked midpoint does not mean the grids are disconnected.
    // Search every pole of this component, one wire hop at a time.
    // Try within the pole envelope before using the outside margin.
    let (x0, y0, x1, y1) = points
        .iter()
        .fold((a.0, a.1, a.0, a.1), |(l, t, r, b), &(_, x, y)| {
            (l.min(x), t.min(y), r.max(x), b.max(y))
        });
    let span = (x1 - x0).max(y1 - y0);
    let radius = (reach.floor() as i32).min(span);
    let mut offsets = Vec::new();
    for dx in -radius..=radius {
        for dy in -radius..=radius {
            let d = distance((0, 0), (dx, dy));
            if (dx.abs() >= w || dy.abs() >= h) && d as f64 <= limit {
                offsets.push((dx, dy));
            }
        }
    }
    offsets.sort_by_key(|&p| distance((0, 0), p));
    let targets: std::collections::HashSet<_> = goals.into_iter().collect();
    for padding in [0, radius] {
        let mut from: HashMap<_, _> = start.iter().map(|&p| (p, p)).collect();
        let mut queue: VecDeque<_> = start.iter().copied().collect();
        while let Some(p) = queue.pop_front() {
            for &(dx, dy) in &offsets {
                let q = (p.0 + dx, p.1 + dy);
                if q.0 < x0 - padding
                    || q.0 > x1 + padding
                    || q.1 < y0 - padding
                    || q.1 > y1 + padding
                {
                    continue;
                }
                if targets.contains(&q) {
                    let mut path = Vec::new();
                    let mut current = p;
                    while from[&current] != current {
                        path.push(current);
                        current = from[&current];
                    }
                    path.reverse();
                    return path;
                }
                if let std::collections::hash_map::Entry::Vacant(entry) = from.entry(q) {
                    // Also remember blocked tiles. A saturated section
                    // of bus should be checked only once, not per edge.
                    entry.insert(p);
                    if clear(q) {
                        queue.push_back(q);
                    }
                }
            }
        }
    }
    vec![]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn blocked_closest_pair_does_not_separate_two_panels() {
        let p = [(1, 0, 0), (2, 0, 4), (3, 7, 0), (4, 7, 4)];
        assert_eq!(bridge(&p, 4., (1, 1), |q| q == (3, 4)), [(3, 4)]);
        assert!(bridge(&p, 4., (1, 1), |_| false).is_empty());
        let p = [(1, -10, 0), (2, 11, 0)];
        let sites = [(-4, 4), (3, 4), (8, 4)];
        assert_eq!(bridge(&p, 8., (2, 2), |p| sites.contains(&p)), sites);
    }

    #[test]
    fn prim_order_is_stable_across_cells_and_disconnected_components() {
        let points = [
            (1, -4, 1),
            (2, 0, 1),
            (3, -4, -3),
            (4, 0, -3),
            (5, 0, 30),
            (6, 0, 34),
        ];
        assert_eq!(
            forest(&points, 4., 5),
            [[1, 5, 2, 5], [1, 5, 3, 5], [2, 5, 4, 5], [5, 5, 6, 5]]
        );
    }
}

#[cfg(test)]
mod packed_pole_tests {
    use super::packed_pole_rows;

    #[test]
    fn leave_transfer_slots_and_cover_the_gap_between_beaconed_machines() {
        let options = crate::LayoutOptions::default();
        assert_eq!(packed_pole_rows(1, 4, &options), [None]);
        assert_eq!(packed_pole_rows(3, 3, &options), [Some(2), None, Some(2)]);
        assert_eq!(packed_pole_rows(3, 4, &options), [Some(3), None, Some(2)]);
        for height in 3..=5 {
            let sites = packed_pole_rows(16, height, &options)
                .into_iter()
                .enumerate()
                .filter_map(|(m, row)| {
                    row.map(|y| {
                        assert!((2..height).contains(&y));
                        m as i32 * height + y
                    })
                })
                .collect::<Vec<_>>();
            assert!(sites.windows(2).all(|p| p[1] - p[0] <= 7));
        }
    }
}
