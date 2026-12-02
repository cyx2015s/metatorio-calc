//! Remove one column from each row of a branch, allowing the cut to bend
//! between its bus taps and machine row. Rigid equipment and vertical tunnels
//! pin the cut to the same side on adjacent rows.
use super::{Sheet, plain};
use crate::schema::Direction;
use crate::topology::dir;
use crate::{LayoutOptions, LayoutReport};

#[derive(Clone, Copy, PartialEq, Eq)]
enum Cell {
    Air,
    East,
    West,
    Pipe,
    Fixed,
}
impl Cell {
    fn belt(self) -> bool {
        matches!(self, Self::East | Self::West)
    }
}

pub(super) struct Packing {
    min_y: i32,
    rows: Vec<Vec<i32>>,
}
impl Packing {
    pub fn x(&self, x: i32, y: i32) -> i32 {
        let row = &self.rows[(y - self.min_y).clamp(0, self.rows.len() as i32 - 1) as usize];
        row[x.clamp(0, row.len() as i32 - 1) as usize]
    }

    pub fn new(
        sheet: &Sheet,
        report: &LayoutReport,
        opt: &LayoutOptions,
        ports: &crate::FluidPortRegistry,
    ) -> Self {
        let (_, top, right, bottom) = report.bounding_box;
        let mut rows = vec![vec![0; (right + 2) as usize]; (bottom - top + 1) as usize];
        for b in &report.branch_layouts {
            let left = b.x_start.max(0);
            let end = b.x_end.min(right);
            if left >= end {
                continue;
            }
            let mut cells = vec![vec![Cell::Air; (end - left + 1) as usize]; rows.len()];
            for y in top..=bottom {
                for x in left..=end {
                    let Some(e) = sheet.tiles.get(&(x, y)) else {
                        continue;
                    };
                    let d = dir(e);
                    let cell = if plain(e, opt) && d == Direction::East {
                        Cell::East
                    } else if plain(e, opt) && d == Direction::West {
                        Cell::West
                    } else if e.name == "pipe" {
                        Cell::Pipe
                    } else {
                        Cell::Fixed
                    };
                    cells[(y - top) as usize][(x - left) as usize] = cell;
                }
            }
            // Preserve the alignment of both ends even where a tunnel crosses empty tiles.
            for y in top..=bottom {
                for x in left..=end {
                    let Some(e) = sheet.tiles.get(&(x, y)) else {
                        continue;
                    };
                    let d = dir(e);
                    if let Some(reach) = ports.inserter_reach(&e.name) {
                        for n in -reach..=reach {
                            let (tx, ty) = crate::topology::step((x, y), d, n);
                            if (left..=end).contains(&tx) && (top..=bottom).contains(&ty) {
                                cells[(ty - top) as usize][(tx - left) as usize] = Cell::Fixed;
                            }
                        }
                    }
                    if !matches!(d, Direction::North | Direction::South) {
                        continue;
                    }
                    let travel = if e.io_type.as_deref() == Some("input") {
                        d
                    } else if e.name == "pipe-to-ground" {
                        d.opposite()
                    } else {
                        continue;
                    };
                    for n in 1..=sheet.tunnel_span {
                        let (_, ty) = crate::topology::step((x, y), travel, n);
                        if !(top..=bottom).contains(&ty) {
                            break;
                        }
                        if sheet.tiles.get(&(x, ty)).is_some_and(|t| {
                            t.name == e.name
                                && (t.io_type.as_deref() == Some("output") && dir(t) == d
                                    || t.name == "pipe-to-ground" && dir(t) == travel)
                        }) {
                            for cy in y.min(ty)..=y.max(ty) {
                                cells[(cy - top) as usize][(x - left) as usize] = Cell::Fixed;
                            }
                            break;
                        }
                    }
                }
            }
            let mut indices: Vec<Vec<usize>> =
                cells.iter().map(|r| (0..r.len()).collect()).collect();
            while let Some(seam) = seam(&cells) {
                for (y, &col) in seam.iter().enumerate() {
                    cells[y].remove(col);
                    let old = indices[y].remove(col);
                    rows[y][left as usize + old + 1] += 1;
                }
            }
        }
        for row in &mut rows {
            let mut removed = 0;
            for (x, v) in row.iter_mut().enumerate() {
                removed += *v;
                *v = x as i32 - removed;
            }
        }
        Self { min_y: top, rows }
    }
}

fn seam(cells: &[Vec<Cell>]) -> Option<Vec<usize>> {
    let width = cells[0].len();
    if width < 3 {
        return None;
    }
    let free = |r: &[Cell], i: usize| match r[i] {
        Cell::Air => r[i - 1] == Cell::Air || r[i + 1] == Cell::Air,
        Cell::Fixed => false,
        v => r[i - 1] == v && r[i + 1] == v,
    };
    let mut parents = vec![vec![usize::MAX; width]; cells.len()];
    for i in 1..width - 1 {
        if free(&cells[0], i) {
            parents[0][i] = i;
        }
    }
    for y in 1..cells.len() {
        let (a, b) = (&cells[y - 1], &cells[y]);
        // A seam may slide past an interval if no vertical contact can move,
        // appear or disappear there. Parallel horizontal belts have no such contact.
        let sensitive =
            |u: Cell, v: Cell| u != Cell::Air && v != Cell::Air && !(u.belt() && v.belt());
        let mut start = 1;
        for stop in 2..width {
            let boundary = sensitive(a[stop - 1], b[stop - 1])
                || sensitive(a[stop], b[stop])
                || sensitive(a[stop - 1], b[stop])
                || sensitive(a[stop], b[stop - 1]);
            if !boundary && stop < width - 1 {
                continue;
            }
            let prev = (start..stop).find(|&x| parents[y - 1][x] != usize::MAX);
            if let Some(prev) = prev {
                for x in start..stop {
                    if free(b, x)
                        && !(b[x] != Cell::Air && sensitive(b[x], a[x]))
                        && !(b[x] != Cell::Air
                            && y + 1 < cells.len()
                            && sensitive(b[x], cells[y + 1][x]))
                    {
                        parents[y][x] = if parents[y - 1][x] != usize::MAX {
                            x
                        } else {
                            prev
                        };
                    }
                }
            }
            start = stop;
        }
    }
    let mut x = parents.last()?.iter().position(|&v| v != usize::MAX)?;
    let mut result = vec![0; cells.len()];
    for y in (0..cells.len()).rev() {
        result[y] = x;
        x = parents[y][x];
    }
    Some(result)
}

#[cfg(test)]
mod tests {
    use super::{Cell::*, seam};

    #[test]
    fn a_cut_can_bend_between_bus_taps_and_a_machine() {
        let rows = [
            vec![Fixed, Air, Air, Fixed, Fixed],
            vec![Air; 5],
            vec![Fixed, Fixed, Fixed, Air, Air],
        ];
        let cut = seam(&rows).unwrap();
        assert!([1, 2].contains(&cut[0]));
        assert_eq!(cut[2], 3);
    }
}
