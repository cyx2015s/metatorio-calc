//! Constraint graph and contact indices for one axis of a routed factory.
use super::{Direction, Rect, Tile};
use std::cmp::Reverse;
use std::collections::{BinaryHeap, HashMap};

/// For an object i sliding towards smaller coordinates by d[i],
/// an arc i -> j permits d[j] <= d[i] + slack. All slacks are
/// nonnegative because the input arrangement already fits.
pub(super) struct Slack {
    incoming: Vec<Vec<(usize, i32)>>,
}
impl Slack {
    pub(super) fn new(n: usize) -> Self {
        Self {
            incoming: vec![vec![]; n],
        }
    }

    pub(super) fn limit(&mut self, i: usize, j: usize, slack: i32) {
        debug_assert!(slack >= 0);
        if i != j {
            self.incoming[j].push((i, slack));
        }
    }

    pub(super) fn link(&mut self, i: usize, j: usize) {
        self.limit(i, j, 0);
        self.limit(j, i, 0);
    }

    /// A far edge that moves D tiles forces object i to move at least
    /// D - distance(i, edge). Reverse Dijkstra computes all these lower
    /// bounds together. The nearest fixed obstruction on any path limits
    /// D. At that maximum, move each object only as far as necessary.
    pub(super) fn solve(&self, rects: &[Rect]) -> Option<Vec<i32>> {
        let start = rects.iter().map(|r| r.x).min()?;
        let end = rects.iter().map(|r| r.end()).max()?;
        let mut dist: Vec<_> = rects.iter().map(|r| end - r.end()).collect();
        let mut queue: BinaryHeap<_> = dist
            .iter()
            .enumerate()
            .map(|(i, &d)| Reverse((d, i)))
            .collect();
        let mut cut = end - start;
        while let Some(Reverse((d, j))) = queue.pop() {
            if d >= cut {
                break;
            }
            if d != dist[j] {
                continue;
            }
            cut = cut.min(rects[j].x - start + d);
            if cut == 0 {
                return None;
            }
            for &(i, w) in &self.incoming[j] {
                if d + w < dist[i] {
                    dist[i] = d + w;
                    queue.push(Reverse((d + w, i)));
                }
            }
        }
        Some(dist.into_iter().map(|d| (cut - d).max(0)).collect())
    }
}

/// Index only tiles relevant to a contact, e.g. belt mouths whose
/// alignment can interrupt a perpendicular tunnel.
#[derive(Default)]
pub(super) struct Lines(pub(super) HashMap<i32, Vec<(i32, usize)>>);

impl Lines {
    pub(super) fn add(&mut self, (x, y): Tile, i: usize) {
        self.0.entry(y).or_default().push((x, i));
    }
    pub(super) fn sort(&mut self) {
        for row in self.0.values_mut() {
            row.sort_unstable();
        }
    }
    pub(super) fn at(&self, (x, y): Tile) -> Option<usize> {
        let row = self.0.get(&y)?;
        let k = row.binary_search_by_key(&x, |p| p.0).ok()?;
        Some(row[k].1)
    }

    /// A point rigidly attached to i must still meet the same target,
    /// or stay between the same neighbours if it was empty. The order
    /// of the indexed tiles is already protected by surface occupancy.
    pub(super) fn pin(&self, g: &mut Slack, i: usize, (x, y): Tile) -> Option<usize> {
        let row = self.0.get(&y)?;
        let k = row.partition_point(|p| p.0 < x);
        if let Some(&(u, j)) = row.get(k) {
            if u == x {
                g.link(i, j);
                return Some(j);
            }
            g.limit(i, j, u - x - 1);
        }
        if k > 0 {
            let (v, j) = row[k - 1];
            g.limit(j, i, x - v - 1);
        }
        None
    }
}

#[derive(Default)]
pub(super) struct Tunnels {
    rays: HashMap<usize, i32>,
    along: Lines,
    across: Lines,
}

impl Tunnels {
    pub(super) fn add(&mut self, along: bool, pos: Tile, i: usize, ray: i32) {
        self.rays.insert(i, ray);
        if along {
            self.along.add(pos, i);
        } else {
            self.across.add(pos, i);
        }
    }

    /// Preserve the order and reachability of same-axis mouths. An
    /// unpaired stop must not join a new partner after compaction.
    pub(super) fn protect(&mut self, g: &mut Slack, span: i32) {
        self.along.sort();
        for row in self.along.0.values() {
            for pair in row.windows(2) {
                let [(x, i), (y, j)] = [pair[0], pair[1]];
                if self.rays[&i] < 0 && self.rays[&j] > 0 {
                    continue;
                }
                if y - x <= span {
                    g.limit(j, i, span - (y - x));
                } else {
                    g.limit(i, j, y - x - span - 1);
                }
            }
        }
        self.across.sort();
        for (&y, row) in &self.across.0 {
            for &(x, i) in row {
                for sign in [-1, 1] {
                    let ray = self.rays[&i];
                    if ray != 0 && sign != ray {
                        continue;
                    }
                    for dy in 1..=span {
                        if self.across.pin(g, i, (x, y + sign * dy)).is_some() {
                            break;
                        }
                    }
                }
            }
        }
    }
}

pub(super) const DIRECTIONS: [Direction; 4] = [
    Direction::North,
    Direction::East,
    Direction::South,
    Direction::West,
];

#[derive(Default)]
pub(super) struct Faces([Lines; 4]);
impl Faces {
    pub(super) fn get(&self, dir: Direction) -> &Lines {
        &self.0[dir.as_u8() as usize / 4]
    }
    pub(super) fn register(&mut self, r: Rect, i: usize, accepts: impl Fn(Direction) -> bool) {
        for face in DIRECTIONS {
            if accepts(face) {
                for p in r.cells() {
                    self.0[face.as_u8() as usize / 4].add(p, i);
                }
            }
        }
    }
    pub(super) fn sort(&mut self) {
        for line in &mut self.0 {
            line.sort()
        }
    }
}
