//! Pitch and fluid connections of one vertical machine column. Two
//! adjacent machines can use one set of taps by facing equal ports
//! towards one another. Each fluid needs just one row in that gap.
use super::{
    Direction, FluidPortDef, GridBuilder, LayoutError, external_pipe_tile,
    external_pipe_tile_mirrored,
};

#[derive(Clone, Copy, Debug)]
pub(super) struct Shared {
    north: i32,
    south: i32,
    mirror: bool,
}

impl Shared {
    /// A half turn followed by a horizontal mirror interchanges north
    /// and south without moving the port sideways. A centered port
    /// needs no mirror. Keep space between the vertical pipe stubs.
    pub(super) fn check<'a>(
        (w, h): (i32, i32),
        can_mirror: bool,
        ports: impl Iterator<Item = Option<&'a FluidPortDef>>,
    ) -> Option<Self> {
        let mut north = Vec::new();
        let mut south = Vec::new();
        let mut mirror = false;
        for port in ports {
            let p = port?;
            let ((x, y), dir) = external_pipe_tile(0, 0, w, h, Direction::North, p);
            let face = match dir {
                Direction::North if y == -1 => &mut north,
                Direction::South if y == h => &mut south,
                _ => return None,
            };
            if !(0..w).contains(&x) || face.iter().any(|&u| i32::abs(x - u) < 2) {
                return None;
            }
            if p.position.0.abs() > 1e-8 {
                if !can_mirror {
                    return None;
                }
                mirror = true;
            }
            face.push(x);
        }
        (!north.is_empty() || !south.is_empty()).then_some(Self {
            north: north.len() as i32,
            south: south.len() as i32,
            mirror,
        })
    }
}

#[derive(Clone, Copy)]
pub(super) struct MachineRows {
    height: i32,
    pitch: i32,
    shared: Option<Shared>,
}

impl MachineRows {
    pub(super) fn new(height: i32, pitch: i32, shared: Option<Shared>) -> Self {
        Self {
            height,
            pitch,
            shared,
        }
    }

    pub(super) fn flipped(self, index: usize) -> bool {
        self.shared.is_some() && index % 2 == 1
    }

    pub(super) fn direction(self, index: usize) -> Direction {
        if self.flipped(index) {
            Direction::South
        } else {
            Direction::North
        }
    }

    pub(super) fn mirror(self, index: usize) -> bool {
        self.flipped(index) && self.shared.is_some_and(|p| p.mirror)
    }

    pub(super) fn offset(self, index: usize) -> i32 {
        let i = index as i32;
        let Some(p) = self.shared else {
            return self.pitch * i;
        };
        self.height * i + (i + 1) / 2 * p.south + i / 2 * p.north
    }

    pub(super) fn body(self, count: usize) -> i32 {
        if self.shared.is_some() && count > 0 {
            self.offset(count - 1) + self.height
        } else {
            self.pitch * count as i32
        }
    }

    /// Construct taps before the header. Its last tile is the deepest
    /// tap, independent of the row pitch or the opposite column's height.
    pub(super) fn column(
        self,
        top_left: (i32, i32),
        width: i32,
        count: usize,
        mirrored: bool,
    ) -> Column {
        Column {
            rows: self,
            top_left,
            width,
            count,
            mirrored,
        }
    }
}

pub(super) struct Column {
    rows: MachineRows,
    top_left: (i32, i32),
    width: i32,
    count: usize,
    mirrored: bool,
}

#[derive(PartialEq, Debug)]
struct Tap {
    x: i32,
    y: i32,
    spur: i32,
    end: i32,
    side: bool,
}

impl Column {
    fn taps(&self, port: &FluidPortDef, stagger: i32) -> Vec<Tap> {
        let (mx, my) = self.top_left;
        let rows = self.rows;
        let mut taps = Vec::with_capacity(self.count);
        for i in 0..self.count {
            let dir = rows.direction(i);
            let ((x, y), out) = external_pipe_tile_mirrored(
                mx,
                my + rows.offset(i),
                self.width,
                rows.height,
                dir,
                self.mirrored || rows.mirror(i),
                port,
            );
            // The previous tap already extends to this north-facing
            // port. A final unpaired machine gets its own ordinary tap.
            if rows.shared.is_some() && i != 0 && out == Direction::North {
                continue;
            }
            let spur = y + stagger * out.delta().1;
            let end = if rows.shared.is_some() && i + 1 < self.count && out == Direction::South {
                my + rows.offset(i + 1) - 1
            } else {
                spur
            };
            taps.push(Tap {
                x,
                y,
                spur,
                end,
                side: out.delta().0 != 0,
            });
        }
        taps
    }

    pub(super) fn connect(
        &self,
        grid: &mut GridBuilder,
        (header, entry): (i32, i32),
        port: Option<&FluidPortDef>,
        stagger: i32,
        span: i32,
        fallback: i32,
    ) -> Result<(), LayoutError> {
        let taps = port.map(|p| self.taps(p, stagger)).unwrap_or_default();
        let end = taps.last().map_or(fallback, |t| t.spur + 1);
        place_fluid_manifold(grid, header, entry, end, span)?;
        for t in taps {
            if !t.side {
                for y in t.y.min(t.end)..=t.y.max(t.end) {
                    if grid.is_free(t.x, y) {
                        grid.place_pipe(t.x, y)?;
                    }
                }
            }
            // Side ports can be the end of an underground directly.
            // A north/south port needs an ordinary elbow at the bend.
            let step = (header - t.x).signum();
            let near = t.x + if t.side { 0 } else { step };
            let mut far = header - step;
            if step == 0 || (far - near) * step < 0 {
                continue;
            }
            let toward_header = if step > 0 {
                Direction::East
            } else {
                Direction::West
            };
            while (far - near) * step > span && span >= 2 {
                let mid = far - step * (span - 1);
                if grid.is_free(far, t.spur) && grid.is_free(mid, t.spur) {
                    grid.place_pipe_to_ground(far, t.spur, toward_header)?;
                    grid.place_pipe_to_ground(mid, t.spur, toward_header.opposite())?;
                }
                far = mid - step;
            }
            if far == near {
                if grid.is_free(near, t.spur) {
                    grid.place_pipe(near, t.spur)?;
                }
            } else if grid.is_free(far, t.spur) && grid.is_free(near, t.spur) {
                grid.place_pipe_to_ground(far, t.spur, toward_header)?;
                grid.place_pipe_to_ground(near, t.spur, toward_header.opposite())?;
            }
        }
        Ok(())
    }
}

fn place_fluid_manifold(
    grid: &mut GridBuilder,
    x: i32,
    mut y: i32,
    end: i32,
    pipe_span: i32,
) -> Result<(), LayoutError> {
    while y < end {
        if y + 1 < end && !grid.is_free(x, y + 1) {
            let last = (end - 1).min(y + pipe_span);
            let Some(landing) = (y + 2..=last).find(|&tile| grid.is_free(x, tile)) else {
                return Err(LayoutError::FluidCrossing { x, y: y + 1 });
            };
            grid.place_pipe_to_ground(x, y, Direction::North)?;
            grid.place_pipe_to_ground(x, landing, Direction::South)?;
            y = landing + 1;
        } else {
            grid.place_pipe(x, y)?;
            y += 1;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fluid_ports::FluidPortKind;
    use Direction::{East, North, South};

    fn port(dir: Direction, x: f64, y: f64) -> FluidPortDef {
        FluidPortDef {
            kind: if dir == North {
                FluidPortKind::Input
            } else {
                FluidPortKind::Output
            },
            position: (x, y),
            direction: dir,
        }
    }
    #[test]
    fn paired_refineries_share_each_fluid_once_and_keep_the_unpaired_end() {
        let ports = [
            port(North, -1., -2.),
            port(North, 1., -2.),
            port(South, -2., 2.),
            port(South, 0., 2.),
            port(South, 2., 2.),
        ];
        let shared = Shared::check((5, 5), true, ports.iter().map(Some)).unwrap();
        let rows = MachineRows::new(5, 11, Some(shared));
        assert_eq!([0, 1, 2, 3].map(|i| rows.offset(i)), [0, 8, 15, 23]);
        assert_eq!(rows.body(3), 20);
        let c = rows.column((2, 7), 5, 3, false);
        // South-facing output spans three tiles and reaches both backs.
        let taps = c.taps(&ports[2], 2);
        assert_eq!(
            taps[0],
            Tap {
                x: 2,
                y: 12,
                spur: 14,
                end: 14,
                side: false
            }
        );
        assert_eq!(
            taps[1],
            Tap {
                x: 2,
                y: 27,
                spur: 29,
                end: 29,
                side: false
            }
        );
        assert_eq!(taps.len(), 2);
        let mut grid = GridBuilder::new();
        c.connect(&mut grid, (11, 1), Some(&ports[4]), 0, 11, 32)
            .unwrap();
        for y in [12, 13, 14, 27] {
            assert_eq!(grid.entity_at(6, y).unwrap().name, "pipe");
        }
        assert!(grid.entity_at(11, 27).is_some());
        assert!(grid.is_free(11, 28));
        let c = rows.column((2, 7), 5, 2, false);
        let taps = c.taps(&ports[2], 2);
        assert_eq!(taps.len(), 1);
        assert_eq!(taps[0].end, 14);
    }

    #[test]
    fn only_aligned_non_touching_ports_can_share() {
        let check =
            |ports: &[FluidPortDef], mirror| Shared::check((3, 3), mirror, ports.iter().map(Some));
        let left = port(North, -1., -1.);
        let mid = port(North, 0., -1.);
        assert!(check(std::slice::from_ref(&left), false).is_none());
        assert!(check(&[left, mid.clone()], true).is_none());
        assert!(check(&[port(East, 1., 0.)], true).is_none());
        assert!(check(&[port(North, 0., 0.)], true).is_none());
        let rows = MachineRows::new(3, 4, check(&[mid], false));
        assert!(rows.flipped(1) && !rows.mirror(1));
        assert_eq!(rows.offset(2), 7);
    }
}
