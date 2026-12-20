//! Stacked inputs need a row of inserters on each side of a belt.
use crate::schema::Direction;
use std::collections::BTreeMap;

type Tile = (i32, i32);

#[derive(Clone, Copy, Debug)]
pub(super) struct Bank {
    right: i32,
    pub y: i32,
    turn: i32,
}

/// View a selected edge in a north-facing coordinate system. The
/// approach, two rows of supply chests and pole rectangles all rotate
/// together. A bank extends only in the negative tangent direction so
/// simultaneous feeds on adjacent edges never wrap into each other.
#[derive(Clone, Copy)]
pub(super) struct Face(pub Direction);
impl Face {
    pub fn to_local(self, (x, y): Tile) -> Tile {
        match self.0 {
            Direction::North => (x, y),
            Direction::East => (y, -x),
            Direction::South => (-x, -y),
            Direction::West => (-y, x),
        }
    }
    pub fn tile(self, (x, y): Tile) -> Tile {
        match self.0 {
            Direction::North => (x, y),
            Direction::East => (-y, x),
            Direction::South => (-x, -y),
            Direction::West => (y, -x),
        }
    }
    pub fn dir(self, d: Direction) -> Direction {
        Direction::from_u8((self.0.as_u8() + d.as_u8()) % 16).unwrap()
    }
    pub fn dimensions(self, (w, h): Tile) -> Tile {
        if matches!(self.0, Direction::North | Direction::South) {
            (w, h)
        } else {
            (h, w)
        }
    }
    // Poles have a fixed world footprint, even on an east/west edge.
    pub fn pole(self, (x, y): Tile, (w, h): Tile) -> Tile {
        let (u, v) = self.tile((x, y));
        let (width, height) = self.dimensions((w, h));
        let (a, b) = self.tile((x + width - 1, y + height - 1));
        (u.min(a), v.min(b))
    }
}

pub(super) fn feeders(report: &crate::LayoutReport, pole: Tile) -> BTreeMap<Tile, Bank> {
    use Direction::*;
    let (l, t, r, b) = report.bounding_box;
    let mut banks = BTreeMap::new();
    for (edge, at) in [(North, t), (East, -r), (South, -b), (West, l)] {
        let face = Face(edge);
        let ports = report
            .item_ports
            .iter()
            .filter(|p| !p.output && p.side == edge)
            .map(|p| face.to_local(p.tile()));
        // Leave four tiles for loaders, infinity chests and labels.
        let (_, height) = face.dimensions(pole);
        let top = at - height - 7;
        for (point, bank) in north(ports, top, face.dimensions(pole)) {
            banks.insert(face.tile(point), bank);
        }
    }
    banks
}

const MAX_HANDS: i32 = 6;

fn pitch(pole_height: i32) -> i32 {
    5 + 2 * pole_height
}

impl Bank {
    pub fn start(self, arms: i32) -> i32 {
        self.right - arms - 1
    }

    /// The last tile before the turn feeds straight into the port column.
    pub fn path(self, arms: i32, end: Tile, mut visit: impl FnMut(Tile, Direction)) {
        debug_assert_eq!(self.turn, end.0);
        debug_assert!(self.y < end.1);
        for x in self.start(arms)..self.turn {
            visit((x, self.y), Direction::East);
        }
        for y in self.y..end.1 {
            visit((self.turn, y), Direction::South);
        }
    }
}

/// North-facing supplies turn directly into their columns. Sweep from
/// west to east, shifting an overlapping bank one row further north.
/// A later turn can then never cross an earlier horizontal run.
fn north(ports: impl Iterator<Item = Tile>, top: i32, (pw, ph): Tile) -> BTreeMap<Tile, Bank> {
    let mut ordered: Vec<_> = ports.collect();
    ordered.sort_unstable();
    let mut previous = None;
    let mut y = top;
    ordered
        .into_iter()
        .map(|port| {
            let turn = port.0;
            let right = turn - 2.max(pw - 1);
            let left = right - MAX_HANDS - 2;
            y = if previous.is_some_and(|x| x >= left) {
                y - pitch(ph)
            } else {
                top
            };
            previous = Some(turn);
            (port, Bank { right, y, turn })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeSet;

    #[test]
    fn stacked_banks_can_feed_all_four_edges_at_once() {
        use Direction::*;
        let mut layout = crate::LayoutReport {
            bounding_box: (-10, 5, 24, 31),
            ..Default::default()
        };
        for (side, x, y) in [
            (North, -10, 5),
            (North, -9, 5),
            (East, 24, 6),
            (East, 24, 7),
            (South, 24, 31),
            (South, 23, 31),
            (West, -10, 31),
            (West, -10, 30),
        ] {
            layout.item_ports.push(crate::ProductionPort {
                resource: "ore".into(),
                x,
                y,
                side,
                output: false,
                rate: 180.,
            });
        }
        for pole in [(1, 1), (2, 2), (2, 3), (4, 1)] {
            let banks = feeders(&layout, pole);
            let mut used = BTreeSet::new();
            for p in &layout.item_ports {
                let face = Face(p.side);
                let b = banks[&p.tile()];
                let mut prev = None;
                let mut tiles = BTreeSet::new();
                b.path(MAX_HANDS, face.to_local(p.tile()), |t, d| {
                    let q = face.tile(t);
                    assert!(tiles.insert(q));
                    assert_eq!(prev.unwrap_or(q), q);
                    let (dx, dy) = face.dir(d).delta();
                    prev = Some((q.0 + dx, q.1 + dy));
                });
                assert_eq!(prev, Some(p.tile()));
                assert_eq!(face.dir(South), p.travel());
                let (pw, ph) = face.dimensions(pole);
                for x in b.start(MAX_HANDS) - 1..=b.right {
                    for y in b.y - 2..=b.y + 2 {
                        tiles.insert(face.tile((x, y)));
                    }
                }
                for y in [b.y - 2 - ph, b.y + 3] {
                    let x = b.start(MAX_HANDS);
                    let (u, v) = face.pole((x, y), pole);
                    for i in 0..pw {
                        for j in 0..ph {
                            let q = face.tile((x + i, y + j));
                            assert!(
                                (u..u + pole.0).contains(&q.0) && (v..v + pole.1).contains(&q.1)
                            );
                            assert!(tiles.insert(q));
                        }
                    }
                }
                assert!(tiles.is_disjoint(&used));
                assert!(
                    tiles
                        .iter()
                        .all(|&(x, y)| !(-10..=24).contains(&x) || !(5..=31).contains(&y))
                );
                used.extend(tiles);
            }
        }
    }

    #[test]
    fn stacked_north_feeds_can_share_a_row_outside_each_others_turns() {
        for ph in [1, 2] {
            let ports = [(3, 0), (4, 0), (12, 0), (23, 0), (25, 0), (80, 0)];
            let banks = north(ports.into_iter().rev(), -11, (2, ph));
            assert_eq!(banks[&ports[0]].y, banks[&ports[3]].y);
            let mut used = BTreeSet::new();
            for (port, b) in banks {
                let mut tiles = BTreeSet::new();
                b.path(MAX_HANDS, port, |p, _| {
                    assert!(tiles.insert(p));
                });
                for x in b.start(MAX_HANDS) - 1..=b.right {
                    for y in b.y - 2 - ph..=b.y + 2 + ph {
                        tiles.insert((x, y));
                    }
                }
                assert!(tiles.is_disjoint(&used));
                used.extend(tiles);
            }
        }
    }
}
