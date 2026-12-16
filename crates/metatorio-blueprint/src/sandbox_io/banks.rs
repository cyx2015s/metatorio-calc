//! Stacked inputs need a row of inserters on each side of a belt.
use crate::schema::Direction;
use std::collections::BTreeMap;

type Tile = (i32, i32);

#[derive(Clone, Copy, Debug)]
pub(super) struct Bank {
    pub right: i32,
    pub y: i32,
    pub turn: i32,
}

const MAX_HANDS: i32 = 6;

fn pitch(pole_height: i32) -> i32 {
    5 + 2 * pole_height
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
}
