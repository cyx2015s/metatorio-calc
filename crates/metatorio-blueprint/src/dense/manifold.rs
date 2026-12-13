//! Map row belts onto a minimum set of external belts. Each multi-row
//! group owns a vertical pair of columns only over its own row interval.
//! Local u increases outwards from the production rectangle on either side.
use super::{bins, pack::Port};
use crate::{
    BeltSpec,
    layout::{GridBuilder, LayoutError},
    schema::Direction::{self, East, North, South},
};
use std::collections::BTreeMap;

struct Group<'a> {
    port: Port<'a>,
    paired: Option<Port<'a>>,
    rows: Vec<i32>,
    column: i32,
    prioritize_first: bool,
    turned: bool,
    crossings: Vec<i32>,
}

impl Group<'_> {
    fn first(&self) -> i32 {
        self.rows[0]
    }
    fn terminal(&self) -> i32 {
        self.first() - 2 * i32::from(self.turned)
    }
    fn last(&self) -> i32 {
        *self.rows.last().unwrap()
    }
    fn spans(&self, y: i32) -> bool {
        self.first() < y && y < self.last()
    }
}

pub(super) struct Side<'a> {
    groups: Vec<Group<'a>>,
    pub width: i32,
    output: bool,
}

impl<'a> Side<'a> {
    pub fn plan(
        belts: &[(Port<'a>, i32)],
        speed: f64,
        output: bool,
        core_width: i32,
    ) -> Option<Self> {
        let mut items = BTreeMap::new();
        for &(p, y) in belts {
            if p.output == output {
                items.entry(p.item).or_insert_with(Vec::new).push((p, y));
            }
        }
        let mut groups = Vec::new();
        for taps in items.into_values() {
            let loads: Vec<_> = taps
                .iter()
                .map(|(p, _)| {
                    if output {
                        (p.upper, p.rate - p.upper)
                    } else {
                        (p.rate / 2., p.rate / 2.)
                    }
                })
                .collect();
            for (bin, shared) in bins::bundles(&loads, speed)? {
                let mut rows: Vec<_> = bin.iter().map(|&i| taps[i].1).collect();
                rows.sort_unstable();
                // A turn after the head needs one row. Every further tap
                // has a vertical splitter immediately before its turn.
                if rows
                    .windows(2)
                    .enumerate()
                    .any(|(i, w)| w[1] - w[0] < if i == 0 && rows.len() > 2 { 3 } else { 2 })
                {
                    return None;
                }
                let mut port = taps[bin[0]].0;
                let paired = if shared {
                    if rows[1] - rows[0] < 4 || rows[2] - rows[1] < 5 {
                        return None;
                    }
                    let half = taps[bin[1]].0.rate / 2.;
                    port.rate += half;
                    Some(Port {
                        rate: taps[bin[2]].0.rate + half,
                        ..port
                    })
                } else {
                    port.rate = bin.iter().map(|&i| taps[i].0.rate).sum();
                    None
                };
                groups.push(Group {
                    port,
                    paired,
                    rows,
                    column: 0,
                    prioritize_first: !output
                        && paired.is_none()
                        && taps[bin[0]].0.rate * 2. > port.rate + crate::boundary::EPS,
                    turned: false,
                    crossings: vec![],
                });
            }
        }
        groups.sort_by_key(Group::first);
        let mut ends = Vec::new();
        for group in groups.iter_mut().filter(|g| g.rows.len() > 1) {
            let slot = ends
                .iter()
                .position(|&end| end < group.first())
                .unwrap_or(ends.len());
            if slot == ends.len() {
                ends.push(group.last());
            } else {
                ends[slot] = group.last();
            }
            // Two columns for the spine, one underground mouth on either side.
            group.column = 4 * slot as i32;
        }
        // Tunnel longitudinally under transverse links. This lets
        // adjacent input spines sit two tiles apart. Opposite-facing
        // collectors need clearance at unused splitter outlets.
        if ends.len() == 1 || (!output && !ends.is_empty()) {
            let mut width = 0;
            let mut compact = true;
            for g in groups.iter_mut().filter(|g| g.rows.len() > 1) {
                let blocked = |p: &Port, y: i32| {
                    (p.output == output || (output && p.tip == core_width - 1))
                        && g.rows.binary_search(&y).is_err()
                };
                let top = g.first();
                let turned = ends.len() == 1
                    && g.paired.is_none()
                    && top >= 2
                    && !belts
                        .iter()
                        .any(|(p, y)| (top - 2..top).contains(y) && blocked(p, *y));
                let crossings: Vec<_> = belts
                    .iter()
                    .filter(|(p, y)| g.spans(*y) && blocked(p, *y))
                    .map(|(_, y)| *y)
                    .collect();
                if crossings.windows(2).any(|w| w[1] - w[0] < 3)
                    || crossings.iter().any(|&y| {
                        let i = g.rows.partition_point(|&v| v < y);
                        let start = if i == 1 {
                            top + if turned { 1 } else { 2 }
                        } else {
                            g.rows[i - 1] + if g.paired.is_some() { 3 } else { 1 }
                        };
                        let end = g.rows[i] - i32::from(i + 1 < g.rows.len() || g.paired.is_some());
                        y - 1 < start || y + 1 >= end
                    })
                {
                    compact = false;
                    break;
                }
                g.turned = turned;
                g.crossings = crossings;
                width = width.max(g.column / 2 + if turned { 2 } else { 3 });
            }
            if compact {
                for g in &mut groups {
                    g.column /= 2;
                }
                return Some(Self {
                    groups,
                    width,
                    output,
                });
            }
            for g in &mut groups {
                g.turned = false;
                g.crossings.clear();
            }
        }
        let mut width = 0;
        if !ends.is_empty() {
            let outer = 4 * (ends.len() as i32 - 1);
            // Leave a mouth at the core only for a crossing. On the
            // output side, keep incoming dead ends from side-loading a spine.
            let gap = groups.iter().any(|g| {
                g.column == 0
                    && belts.iter().any(|(p, y)| {
                        (p.output == output || (output && p.tip == core_width - 1))
                            && g.spans(*y)
                            && g.rows.binary_search(y).is_err()
                    })
            });
            let crosses_edge = groups.iter().any(|g| {
                g.column == outer
                    && groups
                        .iter()
                        .any(|h| g.spans(h.first()) || (h.paired.is_some() && g.spans(h.last())))
            });
            width = outer + 3 + i32::from(gap) + i32::from(crosses_edge);
            for g in &mut groups {
                g.column += i32::from(gap);
            }
        }
        Some(Self {
            groups,
            width,
            output,
        })
    }

    pub fn terminals(&self) -> impl Iterator<Item = (Port<'a>, i32)> + '_ {
        self.groups.iter().flat_map(|g| {
            std::iter::once((g.port, g.terminal())).chain(g.paired.map(|p| (p, g.last())))
        })
    }

    pub fn place(
        &self,
        grid: &mut GridBuilder,
        spec: &BeltSpec,
        edge: i32,
    ) -> Result<(), LayoutError> {
        self.route(grid, spec, edge, &Default::default())
    }

    pub fn route(
        &self,
        grid: &mut GridBuilder,
        spec: &BeltSpec,
        edge: i32,
        tunnels: &super::inset::Tunnels,
    ) -> Result<(), LayoutError> {
        let x = |u: i32| if self.output { edge + u } else { edge - 1 - u };
        let vertical = if self.output { North } else { South };
        let belt = |grid: &mut GridBuilder, u, y, dir: Direction| {
            let x = x(u);
            match tunnels.get(&(x, y)) {
                Some(Some(io)) => grid.place_underground_spec(spec, x, y, dir, io).map(|_| ()),
                Some(None) => Ok(()),
                None => grid.place_belt_spec(spec, x, y, dir).map(|_| ()),
            }
        };
        let run = |grid: &mut GridBuilder, y, mut u, stop| -> Result<(), LayoutError> {
            while u < stop {
                if u + 4 <= stop
                    && self
                        .groups
                        .iter()
                        .any(|g| g.column == u + 1 && g.crossings.is_empty() && g.spans(y))
                {
                    let (entry, exit) = if self.output { (u, u + 3) } else { (u + 3, u) };
                    grid.place_underground_spec(spec, x(entry), y, East, "input")?;
                    grid.place_underground_spec(spec, x(exit), y, East, "output")?;
                    u += 4;
                } else {
                    belt(grid, u, y, East)?;
                    u += 1;
                }
            }
            Ok(())
        };
        for g in &self.groups {
            let y0 = g.first();
            if g.rows.len() == 1 {
                run(grid, y0, 0, self.width)?;
                continue;
            }
            let c = g.column;
            for &y in &g.rows {
                run(grid, y, 0, c)?;
            }
            let segment =
                |grid: &mut GridBuilder, u, mut start, end, dir| -> Result<(), LayoutError> {
                    for &y in &g.crossings {
                        if y < start || y >= end {
                            continue;
                        }
                        for row in start..y - 1 {
                            belt(grid, u, row, dir)?;
                        }
                        let dy = if dir == North { -1 } else { 1 };
                        grid.place_underground_spec(spec, x(u), y - dy, dir, "input")?;
                        grid.place_underground_spec(spec, x(u), y + dy, dir, "output")?;
                        start = y + 2;
                    }
                    for row in start..end {
                        belt(grid, u, row, dir)?;
                    }
                    Ok(())
                };
            // When a first tap consumes more than half of the inlet,
            // a fair split would leave it short until a whole trunk backs up.
            let priority = |e: &mut crate::schema::BlueprintEntity| {
                if g.prioritize_first {
                    e.output_priority = Some("left".into());
                }
            };
            let (mut trunk, mut start) = if g.turned {
                // Enter from the side two tiles above the first tap, sharing
                // the turn with the first splitter to save a column.
                run(grid, y0 - 2, c + 1, self.width)?;
                if !self.output {
                    belt(grid, c, y0 - 2, South)?;
                }
                grid.place_rect(
                    &spec.splitter_name,
                    x(c).min(x(c + 1)),
                    y0 - 1,
                    2,
                    1,
                    Some(vertical),
                    priority,
                )?;
                belt(grid, c, y0, if self.output { North } else { East })?;
                belt(grid, c + 1, y0, vertical)?;
                (c + 1, y0 + 1)
            } else {
                run(grid, y0, c + 2, self.width)?;
                grid.place_rect(
                    &spec.splitter_name,
                    x(c + 1),
                    y0,
                    1,
                    2,
                    Some(East),
                    priority,
                )?;
                belt(grid, c, y0, East)?;
                belt(grid, c, y0 + 1, if self.output { East } else { South })?;
                (c, y0 + 2)
            };
            if g.paired.is_some() {
                // Reversing every arrow changes a 3-to-2 collector into a
                // 2-to-3 feeder. Two facing trunks meet at the middle row.
                let mid = g.rows[1];
                let end = g.last();
                run(grid, end, c + 2, self.width)?;
                grid.place_rect(
                    &spec.splitter_name,
                    x(c + 1),
                    end - 1,
                    1,
                    2,
                    Some(East),
                    |_| {},
                )?;
                grid.place_rect(&spec.splitter_name, x(c), mid, 1, 2, Some(East), |_| {})?;
                belt(grid, c, end, East)?;
                belt(grid, c, end - 1, if self.output { East } else { North })?;
                segment(grid, c, y0 + 2, mid - 1, vertical)?;
                segment(
                    grid,
                    c,
                    mid + 3,
                    end - 1,
                    if self.output { South } else { North },
                )?;
                for (y, dy, toward) in [(mid, -1, North), (mid + 1, 1, South)] {
                    let away = if dy < 0 { South } else { North };
                    belt(
                        grid,
                        c,
                        y + dy,
                        if self.output { toward } else { Direction::West },
                    )?;
                    belt(
                        grid,
                        c + 1,
                        y + dy,
                        if self.output { Direction::West } else { away },
                    )?;
                    belt(grid, c + 1, y, if self.output { toward } else { East })?;
                }
                continue;
            }
            for &y in &g.rows[1..g.rows.len() - 1] {
                segment(grid, trunk, start, y - 1, vertical)?;
                grid.place_rect(
                    &spec.splitter_name,
                    x(c).min(x(c + 1)),
                    y - 1,
                    2,
                    1,
                    Some(vertical),
                    |_| {},
                )?;
                belt(grid, c, y, if self.output { North } else { East })?;
                trunk = c + 1;
                belt(grid, trunk, y, vertical)?;
                start = y + 1;
            }
            segment(grid, trunk, start, g.last(), vertical)?;
            belt(
                grid,
                trunk,
                g.last(),
                if self.output { North } else { East },
            )?;
            if trunk != c {
                belt(grid, c, g.last(), East)?;
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::LayoutOptions;

    #[test]
    fn both_sides_route_interleaved_materials_inside_their_strip() {
        let spec = LayoutOptions::default().effective_belt_spec();
        for output in [false, true] {
            let tap = |item, y| {
                (
                    Port {
                        item,
                        rate: 4.,
                        output,
                        upper: 2.,
                        tip: 0,
                    },
                    y,
                )
            };
            let taps = [tap("a", 0), tap("b", 4), tap("a", 8), tap("b", 12)];
            let side = Side::plan(&taps, 15., output, 3).unwrap();
            let mut grid = GridBuilder::new();
            side.place(&mut grid, &spec, if output { 0 } else { side.width })
                .unwrap();
            assert_eq!(
                side.terminals()
                    .map(|(p, y)| (p.item, p.rate, y))
                    .collect::<Vec<_>>(),
                [("a", 8., 0), ("b", 8., 4)]
            );
            assert_eq!(
                grid.entities
                    .iter()
                    .filter(|e| e.name == spec.underground_name)
                    .count(),
                if output { 2 } else { 4 }
            );
            assert!(
                grid.entities
                    .iter()
                    .all(|e| (0.0..f64::from(side.width)).contains(&e.position.x)
                        && (0.0..13.).contains(&e.position.y))
            );
        }
    }

    #[test]
    fn congested_head_gets_priority_in_either_orientation() {
        let spec = LayoutOptions::default().effective_belt_spec();
        for first in [0, 3] {
            let tap = |rate, y| {
                (
                    Port {
                        item: "ore",
                        rate,
                        output: false,
                        upper: 0.,
                        tip: 1,
                    },
                    y,
                )
            };
            let side = Side::plan(&[tap(9., first), tap(6., 9)], 15., false, 3).unwrap();
            let mut grid = GridBuilder::new();
            side.place(&mut grid, &spec, side.width).unwrap();
            let head = grid
                .entities
                .iter()
                .find(|e| e.name == spec.splitter_name)
                .unwrap();
            assert_eq!(head.output_priority.as_deref(), Some("left"));
            assert_eq!(
                head.direction,
                Some(if first == 0 { East } else { South }.as_u8())
            );
        }
    }
}
