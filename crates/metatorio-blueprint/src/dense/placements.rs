//! Small machine-only layouts. A contact is a one-tile gap with positive
//! overlap. Which of those tiles actually carry arms is a later decision.
use super::demand::Demand;
use std::collections::{BTreeMap, BTreeSet};

pub(super) type Point = (i32, i32);
type Edge = (usize, usize);

/// Intersect equal shares of the two recipes without floating point rounding.
fn contacts(m: usize, n: usize) -> Vec<Edge> {
    (0..m)
        .flat_map(|i| (i * n / m..((i + 1) * n).div_ceil(m)).map(move |j| (i, m + j)))
        .collect()
}

fn bounds(p: &[Point], sizes: &[i32]) -> (i32, i32, i32, i32) {
    let left = p.iter().map(|p| p.0).min().unwrap();
    let top = p.iter().map(|p| p.1).min().unwrap();
    let width = p.iter().zip(sizes).map(|(p, s)| p.0 + s).max().unwrap() - left;
    let height = p.iter().zip(sizes).map(|(p, s)| p.1 + s).max().unwrap() - top;
    (left, top, width, height)
}

fn rotations(
    mut points: Vec<Point>,
    sizes: &[i32],
) -> impl Iterator<Item = (i32, i32, Vec<Point>)> {
    (0..4).map(move |_| {
        let (left, top, w, h) = bounds(&points, sizes);
        for (x, y) in &mut points {
            *x -= left;
            *y -= top;
        }
        let layout = (w * h, w + h, points.clone());
        for (point, s) in points.iter_mut().zip(sizes) {
            *point = (-point.1 - s, point.0);
        }
        layout
    })
}

/// Identical machines may be renumbered, but their required connections
/// must move with them. Keep one representative of each geometric graph.
struct Pool {
    sizes: Vec<i32>,
    edges: Vec<Edge>,
    seen: BTreeSet<Vec<(Point, Point)>>,
    layouts: Vec<(i32, i32, Vec<Point>)>,
}

impl Pool {
    fn add(&mut self, p: Vec<Point>) {
        for (area, perimeter, p) in rotations(p, &self.sizes) {
            let mut key: Vec<_> = self.edges.iter().map(|&(i, j)| (p[i], p[j])).collect();
            key.sort_unstable();
            if self.seen.insert(key) {
                self.layouts.push((area, perimeter, p));
            }
        }
    }

    fn single(&mut self, n: usize, w: i32) {
        for gap in [0, 1, 3, 4] {
            self.add((0..n).map(|i| (i as i32 * (w + gap), 0)).collect());
        }
        // Both phases of a shared port between every other pair.
        for phase in 0..2 {
            self.add(
                (0..n)
                    .map(|i| (i as i32 * w + ((i + phase) / 2) as i32, 0))
                    .collect(),
            );
        }
        for columns in 2..n {
            let rows = n.div_ceil(columns);
            if columns * rows - n > 1 {
                continue;
            }
            for gap in [0, 1, 3, 4] {
                self.add(
                    (0..n)
                        .map(|i| ((i % columns) as i32 * w, (i / columns) as i32 * (w + gap)))
                        .collect(),
                );
            }
        }
    }

    fn parallel(&mut self, m: usize, n: usize, a: i32, b: i32) {
        // Solve the interval of offsets that leaves a contact on every
        // requested edge. Flush unequal rows can have several valid registers.
        for (ga, gb) in [(0, 0), (0, 1), (1, 0), (1, 1), (3, 3), (4, 4)] {
            let (da, db) = (a + ga, b + gb);
            let mut low = i32::MIN;
            let mut high = i32::MAX;
            for &(i, j) in &self.edges {
                let delta = i as i32 * da - (j - m) as i32 * db;
                low = low.max(delta + 1 - b);
                high = high.min(delta + a - 1);
            }
            if low > high {
                continue;
            }
            let mut shifts = vec![(low + high).div_euclid(2), low, high];
            if ga == 0 && gb == 0 && high - low <= 8 {
                shifts.extend(low..=high);
            }
            shifts.sort_unstable();
            shifts.dedup();
            for shift in shifts {
                let first = (0..m).map(|i| (i as i32 * da, 0));
                let last = (0..n).map(|j| (j as i32 * db + shift, a + 1));
                self.add(first.chain(last).collect());
            }
        }
    }

    fn pairs(&mut self, n: usize, a: i32, b: i32) {
        if n < 2 {
            return;
        }
        for gap in [0, 1, 3, 4] {
            // Two parallel rows with a common pitch even for unequal sizes.
            let stride = a.max(b) + gap;
            let x = |i: usize, size: i32| i as i32 * stride + (a.max(b) - size) / 2;
            self.add(
                (0..n)
                    .map(|i| (x(i, a), 0))
                    .chain((0..n).map(|i| (x(i, b), a + 1)))
                    .collect(),
            );
            for flip in [false, true] {
                let mut p = vec![(0, 0); 2 * n];
                for i in 0..n {
                    let y = i as i32 * (a + b + 1 + gap);
                    let reversed = flip && i % 2 == 1;
                    p[i] = (0, if reversed { y + b + 1 } else { y });
                    p[i + n] = (0, if reversed { y } else { y + a + 1 });
                }
                self.add(p);
            }
        }
    }

    // A compact partial layout can block a later side of the hub. Include
    // complete rings explicitly, with two adjacent machines on each face
    // shifted one tile around the corner, leaving the next face free.
    fn hub(&mut self, m: usize, n: usize) {
        let count = m.max(n);
        let root = if m == 1 { 0 } else { m };
        let s = self.sizes[root];
        let t = self.sizes[m - root];
        if s < t || count > 8 || (count > 4 && t < 2) {
            return;
        }
        let mut p = Vec::new();
        for i in 0..count {
            let d = if count <= 4 {
                (s - t) / 2
            } else if i < 4 {
                -1
            } else {
                t - 1
            };
            p.push(match i % 4 {
                0 => (d, -1 - t),
                1 => (s + 1, d),
                2 => (s - d - t, s + 1),
                _ => (-1 - t, s - d - t),
            });
        }
        p.insert(root, (0, 0));
        self.add(p);
    }
}

/// Grow one connected component of the equal-share graph. It is a tree:
/// moving to the next interval always advances at least one of the two
/// machine indices. A simultaneous advance starts an independent copy.
fn bent(pool: &mut Pool, m: usize, n: usize, a: i32, b: i32) {
    let copies = (1..=m.min(n))
        .rev()
        .find(|k| m % k == 0 && n % k == 0)
        .unwrap();
    let (na, nb) = (m / copies, n / copies);
    let sizes: Vec<_> = std::iter::repeat_n(a, na)
        .chain(std::iter::repeat_n(b, nb))
        .collect();
    let Some(order) = tree_order(sizes.len(), &contacts(na, nb)) else {
        return;
    };
    let limit = if copies == 1 { 12 } else { 5 };
    for shape in grow(&sizes, &order, false).take(limit) {
        let (_, _, w, h) = bounds(&shape, &sizes);
        for (dx, dy) in [(w, 0), (0, h)] {
            let mut p = vec![(0, 0); m + n];
            for copy in 0..copies {
                for (i, &(x, y)) in shape.iter().enumerate() {
                    let index = if i < na {
                        copy * na + i
                    } else {
                        m + copy * nb + i - na
                    };
                    p[index] = (x + dx * copy as i32, y + dy * copy as i32);
                }
            }
            pool.add(p);
        }
    }
}

/// Root at the most constrained junction. With n-1 undirected edges,
/// reaching every vertex also rules out cycles and parallel edges.
fn tree_order(n: usize, edges: &[Edge]) -> Option<Vec<Edge>> {
    if n == 0 || edges.len() != n - 1 {
        return None;
    }
    let mut adjacent = vec![vec![]; n];
    for &(i, j) in edges {
        if i >= n || j >= n || i == j {
            return None;
        }
        adjacent[i].push(j);
        adjacent[j].push(i);
    }
    let root = (0..n).max_by_key(|&i| adjacent[i].len())?;
    let mut order = vec![(root, root)];
    let mut seen = vec![false; n];
    seen[root] = true;
    for k in 0..n {
        let u = order.get(k)?.1;
        adjacent[u].sort_unstable();
        for &v in &adjacent[u] {
            if !seen[v] {
                seen[v] = true;
                order.push((u, v));
            }
        }
    }
    Some(order)
}

/// Expand the contacts in traversal order, then restore original node IDs.
/// A second pass with centered faces preserves full-width elbows and
/// orthogonal junctions that lose to tighter staggered shapes on area alone.
fn grow(sizes: &[i32], order: &[Edge], centered: bool) -> impl Iterator<Item = Vec<Point>> {
    // Positions in traversal order. Fix the first contact to point east,
    // since Pool::add already enumerates every rotation.
    let widths: Vec<_> = order.iter().map(|&(_, v)| sizes[v]).collect();
    let mut frontier = vec![(vec![(0, 0)], 0)];
    for (k, &(parent, _)) in order.iter().enumerate().skip(1) {
        let anchor = order.iter().position(|&(_, v)| v == parent).unwrap();
        let (s, t) = (widths[anchor], widths[k]);
        let offsets = if centered {
            vec![(s - t).div_euclid(2)]
        } else if s + t <= 10 {
            (1 - t..s).collect()
        } else {
            let mut shifts = vec![1 - t, 0, (s - t).div_euclid(2), s - t, s - 1];
            shifts.sort_unstable();
            shifts.dedup();
            shifts
        };
        let mut next = vec![];
        for (p, capacity) in frontier {
            let (x, y) = p[anchor];
            for &d in &offsets {
                let common = s.min(d + t) - d.max(0);
                let sides = [
                    (x + s + 1, y + d),
                    (x - t - 1, y + d),
                    (x + d, y + s + 1),
                    (x + d, y - t - 1),
                ];
                for &(u, v) in sides.iter().take(if k == 1 { 1 } else { 4 }) {
                    if p.iter()
                        .zip(&widths)
                        .any(|(&(i, j), &w)| u < i + w && i < u + t && v < j + w && j < v + t)
                    {
                        continue;
                    }
                    let mut extended = p.clone();
                    extended.push((u, v));
                    let (_, _, w, h) = bounds(&extended, &widths);
                    next.push((w * h, -(capacity + common), w, h, extended));
                }
            }
        }
        // Keep several outlines, with a preference for broad contacts in
        // equal area. Pure area truncation loses L shapes and staggered rows.
        next.sort_unstable();
        let mut seen = BTreeMap::new();
        frontier = next
            .into_iter()
            .filter_map(|(_, cost, w, h, p)| {
                let count = seen.entry((w, h)).or_insert(0);
                *count += 1;
                (centered || *count <= 4).then_some((p, -cost))
            })
            .take(32)
            .collect();
    }
    frontier.into_iter().map(move |(shape, _)| {
        let mut p = vec![(0, 0); order.len()];
        for (&(_, i), point) in order.iter().zip(shape) {
            p[i] = point;
        }
        p
    })
}

/// Machine indices are identities here: two equally sized neighbours can
/// run different recipes and need different exposed faces.
pub(super) fn tree_patterns(sizes: &[i32], edges: &[(usize, usize)]) -> Vec<Vec<Point>> {
    if sizes.len() > 32 || sizes.iter().any(|s| !(1..=64).contains(s)) {
        return vec![];
    }
    let Some(order) = tree_order(sizes.len(), edges) else {
        return vec![];
    };
    grow(sizes, &order, false)
        .take(12)
        .chain(grow(sizes, &order, true).take(24))
        .flat_map(|p| rotations(p, sizes))
        .collect::<BTreeSet<_>>()
        .into_iter()
        .map(|(_, _, p)| p)
        .collect()
}

/// For a split followed by a merge the machine contact graph contains a
/// cycle, even though recipes are topologically ordered. Pack each depth
/// into a parallel bank and align their faces. Disconnected chains can
/// share export rails in a three- or four-tile gap between components.
pub(super) fn bank_patterns(sizes: &[i32], edges: &[Edge]) -> Vec<Vec<Point>> {
    let n = sizes.len();
    let mut adjacent = vec![Vec::new(); n];
    for &(a, b) in edges {
        if a >= b || b >= n {
            return vec![];
        }
        adjacent[a].push(b);
        adjacent[b].push(a);
    }
    let mut depth = vec![0; n];
    for (i, neighbours) in adjacent.iter().enumerate() {
        for &j in neighbours.iter().filter(|&&j| j > i) {
            depth[j] = depth[j].max(depth[i] + 1);
        }
    }
    let mut seen = vec![false; n];
    let mut components = vec![];
    for start in 0..n {
        if seen[start] {
            continue;
        }
        let mut banks: Vec<Vec<usize>> = vec![];
        let mut todo = vec![start];
        while let Some(i) = todo.pop() {
            if std::mem::replace(&mut seen[i], true) {
                continue;
            }
            if banks.len() <= depth[i] {
                banks.resize_with(depth[i] + 1, Vec::new);
            }
            banks[depth[i]].push(i);
            todo.extend(adjacent[i].iter().copied());
        }
        for bank in &mut banks {
            bank.sort_unstable();
        }
        components.push(banks);
    }
    let mut patterns = BTreeSet::new();
    for inner in [0, 1, 3, 4] {
        for gap in [3, 4]
            .into_iter()
            .take(if components.len() > 1 { 2 } else { 1 })
        {
            for align in 0..=2 {
                let mut points = vec![(0, 0); n];
                let mut top = 0;
                for banks in &components {
                    let height =
                        |row: &[usize]| row.iter().map(|&i| sizes[i] + inner).sum::<i32>() - inner;
                    let h = banks.iter().map(|b| height(b)).max().unwrap();
                    let mut x = 0;
                    for bank in banks {
                        let mut y = top + (h - height(bank)) * align / 2;
                        for &i in bank {
                            points[i] = (x, y);
                            y += sizes[i] + inner;
                        }
                        x += bank.iter().map(|&i| sizes[i]).max().unwrap() + 1;
                    }
                    top += h + gap;
                }
                if edges.iter().all(|&(a, b)| {
                    let (x, y) = points[a];
                    let (u, v) = points[b];
                    u == x + sizes[a] + 1 && y < v + sizes[b] && v < y + sizes[a]
                }) {
                    patterns.extend(rotations(points, sizes));
                }
            }
        }
    }
    patterns.into_iter().map(|(_, _, p)| p).collect()
}

pub(super) fn patterns(demand: &Demand) -> Vec<Vec<Point>> {
    let nodes = &demand.nodes;
    if !(1..=2).contains(&nodes.len())
        || nodes.iter().any(|node| {
            let (w, h) = node.footprint;
            w != h || !(1..=64).contains(&w) || !(1..=12).contains(&node.machine_count)
        })
    {
        return vec![];
    }
    let sizes: Vec<_> = nodes
        .iter()
        .flat_map(|n| std::iter::repeat_n(n.footprint.0, n.machine_count))
        .collect();
    if sizes.len() > 12 {
        return vec![];
    }
    let (m, a) = (nodes[0].machine_count, sizes[0]);
    let mut pool = Pool {
        sizes,
        edges: vec![],
        seen: BTreeSet::new(),
        layouts: vec![],
    };
    if nodes.len() == 1 {
        pool.edges = (0..m).map(|i| (i, i)).collect();
        pool.single(m, a);
    } else {
        let (n, b) = (nodes[1].machine_count, pool.sizes[m]);
        pool.edges = contacts(m, n);
        pool.parallel(m, n, a, b);
        if m == n {
            pool.pairs(m, a, b);
        } else {
            if m.min(n) == 1 {
                pool.hub(m, n);
            }
            bent(&mut pool, m, n, a, b);
        }
    }
    pool.layouts.sort_unstable();
    pool.layouts.into_iter().map(|(_, _, p)| p).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dense::demand::Node;

    fn demand(counts: &[usize]) -> Demand {
        Demand {
            profile_id: None,
            offsite: vec![],
            notes: vec![],
            inferred_fuels: vec![],
            surplus: vec![],
            nodes: counts
                .iter()
                .map(|&count| Node {
                    activity: None,
                    machine_count: count,
                    exact_machines: count as f64,
                    footprint: (3, 3),
                    machine: String::new(),
                    recipe: String::new(),
                    recipe_quality: String::new(),
                    machine_quality: String::new(),
                    machine_modules: vec![],
                    is_furnace: false,
                    is_direct_drop: false,
                    catalyst_items: vec![],
                    fluid_inputs: vec![],
                    inputs: vec![],
                    outputs: vec![],
                })
                .collect(),
            inputs: vec![],
            fluids: vec![],
            temperatures: Default::default(),
            outputs: vec![],
        }
    }

    #[test]
    fn flush_paired_and_shared_belt_rows_survive_normalization() {
        let p = patterns(&demand(&[4]));
        assert!(p.contains(&vec![(0, 0), (3, 0), (6, 0), (9, 0)]));
        assert!(p.contains(&vec![(0, 0), (0, 3), (0, 7), (0, 10)]));
        for gap in [3, 4] {
            assert!(p.contains(&vec![(0, 0), (3, 0), (0, 3 + gap), (3, 3 + gap)]));
        }
        let p = patterns(&demand(&[2, 2]));
        for gap in [0, 1, 3, 4] {
            assert!(p.contains(&vec![(0, 0), (3 + gap, 0), (0, 4), (3 + gap, 4)]));
        }
    }

    #[test]
    fn parallel_banks_support_diamonds_and_independent_chains() {
        let diamond = bank_patterns(&[7, 3, 3, 3], &[(0, 1), (0, 2), (1, 3), (2, 3)]);
        assert!(diamond.contains(&vec![(0, 0), (8, 0), (8, 3), (12, 2)]));
        let chains = bank_patterns(&[7, 7, 7, 7], &[(0, 3), (1, 2)]);
        assert!(chains.contains(&vec![(0, 0), (0, 11), (8, 11), (8, 0)]));
    }

    #[test]
    fn labeled_tree_preserves_elbows_and_orthogonal_junctions() {
        let elbow = tree_patterns(&[3; 3], &[(1, 0), (2, 1)]);
        assert!(elbow.contains(&vec![(4, 0), (0, 0), (0, 4)]));
        let tee = tree_patterns(&[3; 4], &[(0, 1), (0, 2), (3, 0)]);
        assert!(tee.contains(&vec![(4, 0), (0, 0), (8, 0), (4, 4)]));
        let cross = tree_patterns(&[3; 5], &[(2, 4), (2, 0), (1, 2), (2, 3)]);
        // Swapping two equal-sized neighbours can change which ports fit.
        assert!(cross.contains(&vec![(0, 4), (4, 0), (4, 4), (8, 4), (4, 8)]));
        assert!(cross.contains(&vec![(4, 0), (0, 4), (4, 4), (8, 4), (4, 8)]));
    }

    #[test]
    fn arbitrary_tree_rejects_invalid_edges_and_ignores_input_orientation() {
        let sizes = [3, 5, 4, 3];
        for edges in [
            [(0, 1), (1, 2), (2, 0)],
            [(0, 1), (1, 0), (1, 2)],
            [(0, 1), (1, 2), (2, 4)],
        ] {
            assert!(tree_patterns(&sizes, &edges).is_empty());
        }
        let expected = tree_patterns(&sizes, &[(0, 1), (2, 1), (2, 3)]);
        assert!(!expected.is_empty());
        assert_eq!(expected, tree_patterns(&sizes, &[(3, 2), (1, 2), (1, 0)]));
    }

    #[test]
    fn bent_and_repeated_trees_keep_machine_ids_and_contacts() {
        for (m, n) in [(3, 2), (1, 4), (2, 1), (6, 4), (2, 3), (1, 7), (8, 1)] {
            let layouts = patterns(&demand(&[m, n]));
            let mut bent = false;
            let mut area = 0;
            for p in layouts {
                assert_eq!(p.len(), m + n);
                let (x, y, w, h) = bounds(&p, &vec![3; m + n]);
                assert_eq!((x, y), (0, 0));
                assert!(w * h >= area);
                area = w * h;
                for (i, &(x, y)) in p.iter().enumerate() {
                    assert!(
                        p[..i]
                            .iter()
                            .all(|&(u, v)| (x - u).abs() >= 3 || (y - v).abs() >= 3)
                    );
                }
                let mut horizontal = false;
                let mut vertical = false;
                for (i, j) in contacts(m, n) {
                    let dx = (p[i].0 - p[j].0).abs();
                    let dy = (p[i].1 - p[j].1).abs();
                    assert!(dx == 4 && dy < 3 || dy == 4 && dx < 3);
                    horizontal |= dx == 4;
                    vertical |= dy == 4;
                }
                bent |= horizontal && vertical;
            }
            assert!(bent, "missing two-axis layout for {m}:{n}");
        }
    }
}
