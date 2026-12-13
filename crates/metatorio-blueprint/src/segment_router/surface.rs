//! Static reservations and inclusive limits for one routing rectangle.
use crate::schema::Direction;

/// Static reservations for the surface layer. A tile can have only
/// one owner; underground spans may cross any other kind of obstacle
/// except a matching mouth along the same axis.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum Surface {
    Free,
    Blocked,
    BeltMouth(usize),
    PipeMouth(usize),
    BeltTerminal(usize),
    PipeTerminal(usize),
}

impl Surface {
    #[inline]
    pub(super) fn admits(self, terminal: Self) -> bool {
        self == Self::Free || self == terminal
    }
}

pub(super) struct Bounds {
    pub x_min: i32,
    pub x_max: i32,
    pub y_min: i32,
    pub y_max: i32,
}

impl Bounds {
    #[inline]
    pub(super) fn contains(&self, x: i32, y: i32) -> bool {
        x >= self.x_min && x <= self.x_max && y >= self.y_min && y <= self.y_max
    }

    /// Bound each straight tunnel before scanning its interior.
    #[inline]
    pub(super) fn clearance(&self, x: i32, y: i32, dir: Direction) -> i32 {
        match dir {
            Direction::North => y - self.y_min,
            Direction::East => self.x_max - x,
            Direction::South => self.y_max - y,
            Direction::West => x - self.x_min,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use Surface::*;

    #[test]
    fn terminals_stay_exclusive_across_layers_and_net_indices() {
        for terminal in [
            BeltTerminal(0),
            BeltTerminal(1),
            PipeTerminal(0),
            PipeTerminal(1),
        ] {
            assert!(Free.admits(terminal));
            for tile in [
                Blocked,
                BeltMouth(0),
                BeltMouth(1),
                PipeMouth(0),
                PipeMouth(1),
                BeltTerminal(0),
                BeltTerminal(1),
                PipeTerminal(0),
                PipeTerminal(1),
            ] {
                assert_eq!(tile.admits(terminal), tile == terminal);
            }
        }
    }

    #[test]
    fn tunnel_limits_match_checking_every_tile_including_the_landing() {
        for (w, h) in [(1, 1), (1, 8), (13, 1), (7, 10)] {
            let bounds = Bounds {
                x_min: -5,
                x_max: w - 6,
                y_min: 8,
                y_max: h + 7,
            };
            for x in bounds.x_min..=bounds.x_max {
                for y in bounds.y_min..=bounds.y_max {
                    for dir in [
                        Direction::North,
                        Direction::East,
                        Direction::South,
                        Direction::West,
                    ] {
                        let (dx, dy) = dir.delta();
                        let room = bounds.clearance(x, y, dir);
                        // A belt ending at its destination needs no extra
                        // tile. A continuing belt needs one and a pipe two.
                        for extra in 0..=2 {
                            for jump in 2..=14 {
                                let fits = (1..=jump + extra)
                                    .all(|n| bounds.contains(x + n * dx, y + n * dy));
                                assert_eq!(jump <= room - extra, fits);
                            }
                        }
                    }
                }
            }
        }
    }
}
