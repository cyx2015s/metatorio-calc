//! Stacked inputs need a row of inserters on each side of a belt.
//! A composed factory can have several west edges. Give each panel a
//! separate aisle, including the vertical turns leading into that panel.
//! Layout, power routing and sandbox attachment share these coordinates.
use crate::schema::Direction;
use crate::{BusPlan, LayoutReport};
use std::collections::BTreeMap;

type Tile = (i32, i32);

#[derive(Clone, Copy, Debug)]
pub(super) struct Bank {
    pub right: i32,
    pub y: i32,
    pub turn: i32,
}

const MAX_HANDS: i32 = 6;
const CLEARANCE: i32 = 5;

fn pitch(pole_height: i32) -> i32 {
    5 + 2 * pole_height
}

/// The packing algorithm already allows for four tiles of helper
/// equipment on either side of an aisle. Enlarge only the west side.
pub(crate) fn allowance(plan: &BusPlan, r: &LayoutReport, height: i32) -> (i32, i32) {
    let n = r
        .terminals(plan)
        .items
        .iter()
        .filter(|t| t.input.is_some())
        .count() as i32;
    if n == 0 {
        return (0, 0);
    }
    (2 * n + MAX_HANDS + 4, n * pitch(height))
}

impl Bank {
    pub fn start(self, arms: i32) -> i32 {
        self.right - arms - 1
    }

    /// The long cross-aisle runs and both corners are identical during
    /// reservation and construction, including a bank level with its inlet.
    pub fn path(self, arms: i32, (sx, sy): Tile, mut visit: impl FnMut(Tile, Direction)) {
        use Direction::{East, North, South};
        for x in self.start(arms)..self.turn {
            visit((x, self.y), East);
        }
        if self.y < sy {
            for y in self.y..sy {
                visit((self.turn, y), South);
            }
        } else {
            for y in (sy + 1..=self.y).rev() {
                visit((self.turn, y), North);
            }
        }
        for x in self.turn..sx {
            visit((x, sy), East);
        }
    }
}

fn arrange(ports: &[Tile], left: i32, top: i32, ph: i32) -> BTreeMap<Tile, Bank> {
    let n = ports.len() as i32;
    let near = left - CLEARANCE;
    let right = near - 1 - 2 * n;
    ports
        .iter()
        .enumerate()
        .map(|(i, &port)| {
            let k = i as i32;
            let y = top + ph + 2 + k * pitch(ph);
            // Both sets of endpoints are sorted north to south. For a
            // southbound path the next turn must be farther west, for
            // northbound the reverse holds. Opposite runs have disjoint
            // vertical ranges and can safely reuse a turn column.
            let rank = if y < port.1 { k } else { n - 1 - k };
            (
                port,
                Bank {
                    right,
                    y,
                    turn: near - 2 * rank,
                },
            )
        })
        .collect()
}

pub(super) fn banks(plan: &BusPlan, r: &LayoutReport, ph: i32) -> BTreeMap<Tile, Bank> {
    let mut result = BTreeMap::new();
    for (i, &(left, top, _, _)) in r.line_bounds.iter().enumerate() {
        let Some(ports) = r.production_ports(plan, i) else {
            continue;
        };
        let positions: Vec<_> = ports
            .iter()
            .filter(|p| !p.fluid && !p.output)
            .map(|p| (p.x, p.y))
            .collect();
        result.extend(arrange(&positions, left, top, ph));
    }
    result
}

/// North-facing supplies turn directly into their columns. Sweep from
/// west to east, shifting an overlapping bank one row further north.
/// A later turn can then never cross an earlier horizontal run.
pub(super) fn north(ports: impl Iterator<Item = Tile>, top: i32, ph: i32) -> BTreeMap<Tile, Bank> {
    let mut ordered: Vec<_> = ports.collect();
    ordered.sort_unstable();
    let mut previous = None;
    let mut y = top;
    ordered
        .into_iter()
        .map(|port| {
            let turn = port.0;
            let right = turn - 2;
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

pub(crate) fn reserve(plan: &BusPlan, r: &LayoutReport, ph: i32, mut mark: impl FnMut(Tile)) {
    for (port, b) in banks(plan, r, ph) {
        b.path(MAX_HANDS, port, |tile, _| mark(tile));
        for x in b.start(MAX_HANDS) - 1..=b.right {
            for y in b.y - 2 - ph..=b.y + 2 + ph {
                mark((x, y));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeSet;

    #[test]
    fn stacked_north_feeds_can_share_a_row_outside_each_others_turns() {
        for ph in [1, 2] {
            let ports = [(3, 0), (4, 0), (12, 0), (23, 0), (25, 0), (80, 0)];
            let banks = north(ports.into_iter().rev(), -11, ph);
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

    #[test]
    fn tightly_spaced_ports_do_not_cross_even_when_feeds_reverse_direction() {
        for ph in [1, 2] {
            for n in 1..=15 {
                for first in 0..=n * pitch(ph) - n {
                    let ports: Vec<_> = (first..first + n).map(|y| (3, y)).collect();
                    let mut used = BTreeSet::new();
                    for (port, b) in arrange(&ports, 0, 0, ph) {
                        let mut prev = None;
                        b.path(MAX_HANDS, port, |tile, dir| {
                            assert!(used.insert(tile), "crossing at {tile:?} for {ports:?}");
                            if let Some(expected) = prev {
                                assert_eq!(tile, expected);
                            }
                            let (x, y) = tile;
                            prev = Some(match dir {
                                Direction::North => (x, y - 1),
                                Direction::East => (x + 1, y),
                                Direction::South => (x, y + 1),
                                _ => unreachable!(),
                            });
                        });
                        assert_eq!(prev, Some(port));
                    }
                }
            }
        }
    }
}
