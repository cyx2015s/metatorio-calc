//! Produce local intermediates in the strip west of the combined taps.
//! Machines share their raw belt. Each product turns towards its own tap,
//! with the longest runs outermost so that product paths do not cross.

use super::{
    Assembly,
    demand::Node,
    pack::{Parts, Row},
};
use crate::{
    BeltSpec,
    schema::Direction::{self, East, North, South, West},
};

type Tile = (i32, i32);

#[derive(PartialEq)]
enum Bank {
    Horizontal,
    Vertical,
    Facing,
}

struct Batch<'a> {
    node: &'a Node,
    tap: i32,
    pickup: (&'a str, i32),
    drop: (&'a str, i32),
    limit: Option<u32>,
}

struct Strip<'a> {
    groups: Vec<Batch<'a>>,
    imports: Vec<(&'a str, f64, i32)>,
    edge: i32,
    height: i32,
    depth: i32,
    length: i32,
    spec: BeltSpec,
}

struct Draft<'a> {
    edge: i32,
    occupied: Vec<bool>,
    machines: Vec<(&'a Node, Tile)>,
    arms: Vec<(&'a str, Tile, Direction, Option<u32>)>,
    belts: Vec<(Tile, Direction, Option<&'static str>)>,
    entry: i32,
}

impl Draft<'_> {
    fn index(&self, (x, y): Tile) -> Option<usize> {
        if !(0..self.edge).contains(&x) || y < 0 {
            return None;
        }
        let i = (y * self.edge + x) as usize;
        (i < self.occupied.len()).then_some(i)
    }

    fn claim(&mut self, p: Tile) -> Option<()> {
        let i = self.index(p)?;
        (!std::mem::replace(&mut self.occupied[i], true)).then_some(())
    }

    fn belt(&mut self, p: Tile, d: Direction) -> Option<()> {
        self.claim(p)?;
        self.belts.push((p, d, None));
        Some(())
    }

    // Keep an ordinary east-facing belt at x=0. Pass under a machine
    // bank or one or more product rails without reserving a surface row.
    fn through(&mut self, y: i32, span: i32) -> Option<()> {
        let start = self.index((0, y))?;
        let row = &self.occupied[start..start + self.edge as usize];
        let first = row.iter().position(|&used| used);
        let last = row.iter().rposition(|&used| used);
        let mut x = 0;
        while x < self.edge {
            if let (Some(a), Some(b)) = (first, last)
                && x + 1 == a as i32
            {
                let end = b as i32 + 1;
                if x == 0 || end - x > span {
                    return None;
                }
                self.claim((x, y))?;
                self.claim((end, y))?;
                self.belts.push(((x, y), East, Some("input")));
                self.belts.push(((end, y), East, Some("output")));
                x = end + 1;
            } else {
                self.belt((x, y), East)?;
                x += 1;
            }
        }
        Some(())
    }
}

impl<'a> Strip<'a> {
    // s follows the shared feed, t points from that feed across the
    // machines to their outputs. Reverse the feed or reflect the bank
    // without rotating the individual square crafting machines.
    fn layout(&self, bank: Bank, sign: i32, origin: Tile, shift: i32) -> Option<Draft<'a>> {
        let vertical = bank == Bank::Vertical;
        let (ox, oy) = origin;
        let at = |s, t| {
            if vertical {
                (ox + t, oy + sign * s)
            } else {
                (ox + s, oy + sign * t)
            }
        };
        let hand = if vertical {
            West
        } else if sign > 0 {
            North
        } else {
            South
        };
        let along = if sign > 0 { South } else { North };
        let mut draft = Draft {
            edge: self.edge,
            occupied: vec![false; (self.edge * self.height) as usize],
            machines: vec![],
            arms: vec![],
            belts: vec![],
            entry: oy,
        };
        let mut pos = 0;
        let mut end = 0;
        for i in 0..self.groups.len() {
            let forward = bank == Bank::Facing || vertical == (sign > 0);
            let g = &self.groups[if forward {
                i
            } else {
                self.groups.len() - 1 - i
            }];
            let w = self.depth;
            let reflect = bank == Bank::Facing && i == 0;
            let at = |s, t: i32| at(s, if reflect { -t } else { t });
            let hand = if reflect { hand.opposite() } else { hand };
            if bank == Bank::Facing {
                // Leave a return column to the right and allow the short
                // bank to straddle a transverse underground belt.
                pos = (self.edge - 1 - w * g.node.machine_count as i32).clamp(0, 2);
            }
            let offset = shift.min(w - g.drop.1);
            let start = pos + offset;
            for _ in 0..g.node.machine_count {
                let (x, y) = at(pos, 2);
                let bottom = at(pos + w - 1, w + 1).1;
                draft.machines.push((g.node, (x, y.min(bottom))));
                for s in pos..pos + w {
                    for t in 2..w + 2 {
                        draft.claim(at(s, t))?;
                    }
                }
                for (t, off, (name, n), limit) in [
                    (1, shift.min(w - g.pickup.1), g.pickup, None),
                    (w + 2, offset, g.drop, g.limit),
                ] {
                    for k in 0..n {
                        let p = at(pos + off + k, t);
                        draft.claim(p)?;
                        draft.arms.push((name, p, hand, limit));
                        if t == 1 {
                            end = end.max(pos + off + k);
                        }
                    }
                }
                pos += w;
            }
            let last = pos - w + offset + g.drop.1 - 1;
            let (x, y) = at(start, w + 3);
            let (ex, ey) = at(last, w + 3);
            let (turn, bend) = if vertical {
                // Gather a product onto one side. If its tap lies beyond
                // the next group, continue in a parallel outer column.
                let bend = g.tap.clamp(y.min(ey), y.max(ey));
                for ty in y.min(ey)..=y.max(ey) {
                    if ty != bend {
                        draft.belt((x, ty), if ty < bend { South } else { North })?;
                    }
                }
                let crosses = (i + 1 < self.groups.len() && (g.tap - oy) * sign >= pos)
                    || (i > 0 && (g.tap - oy) * sign < start - offset);
                if crosses {
                    draft.belt((x, bend), East)?;
                }
                (x + i32::from(crosses), bend)
            } else {
                let turn = if bank == Bank::Facing {
                    self.edge - 1
                } else {
                    (ox + pos - 1).min(self.edge - 2).max(ex)
                };
                for tx in x..turn {
                    draft.belt((tx, y), East)?;
                }
                (turn, y)
            };
            let mut ty = bend;
            while ty != g.tap {
                let d = if ty < g.tap { South } else { North };
                draft.belt((turn, ty), d)?;
                ty += d.delta().1;
            }
            for tx in turn..self.edge {
                draft.belt((tx, g.tap), East)?;
            }
        }
        for x in 0..ox {
            draft.belt((x, oy), East)?;
        }
        for s in 0..=end {
            draft.belt(at(s, 0), if vertical { along } else { East })?;
        }
        for &(_, _, y) in &self.imports {
            draft.through(y, self.spec.max_underground_span())?;
        }
        // No accidental side-loading from the last tile of the raw feed.
        let spill = at(end + 1, 0);
        if spill.0 == self.edge || draft.belts.iter().any(|&(p, _, _)| p == spill) {
            return None;
        }
        Some(draft)
    }

    fn find(&self) -> Option<Draft<'a>> {
        let min_y = self.groups.first()?.tap;
        let max_y = self.groups.last()?.tap;
        let margin = self.depth + 3;
        if self.length <= self.edge {
            for (sign, near, far) in [
                (1, min_y - margin, 0),
                (-1, max_y + margin, self.height - 1),
            ] {
                if !(0..self.height).contains(&near) {
                    continue;
                }
                for y in [near, far] {
                    for x in [self.edge - self.length, 0] {
                        for shift in 0..self.depth {
                            if let Some(d) = self.layout(Bank::Horizontal, sign, (x, y), shift) {
                                return Some(d);
                            }
                        }
                    }
                }
            }
        }
        if self.groups.len() == 2 && self.height > 2 * margin && self.length <= self.edge * 2 {
            let high = self.height - 1 - margin;
            let mid = ((min_y + max_y) / 2).clamp(margin, high);
            for y in [mid, margin, high] {
                for shift in 0..self.depth {
                    if let Some(d) = self.layout(Bank::Facing, 1, (0, y), shift) {
                        return Some(d);
                    }
                }
            }
        }
        if self.length <= self.height && self.edge >= margin + 2 {
            let limit = self.height - self.length;
            for anchor in [min_y - 1, max_y - self.length + 2, 0, limit] {
                let top = anchor.clamp(0, limit);
                for (sign, y) in [(1, top), (-1, top + self.length - 1)] {
                    for x in 1..=2.min(self.edge - margin - 1) {
                        for shift in 0..self.depth {
                            if let Some(d) = self.layout(Bank::Vertical, sign, (x, y), shift) {
                                return Some(d);
                            }
                        }
                    }
                }
            }
        }
        None
    }
}

impl<'a> Batch<'a> {
    fn new(node: &'a Node, parts: &Parts<'a>, depth: i32) -> Option<Self> {
        let [(item, rate)] = node.inputs.as_slice() else {
            return None;
        };
        if !node.fluid_inputs.is_empty()
            || node.footprint != (depth, depth)
            || node.machine_count == 0
        {
            return None;
        }
        let n = node.machine_count as f64;
        let per_machine = node.outputs[0].1 / n;
        let pickup = parts.hands(1, false, item, rate / n)?;
        let drop = parts.hands(1, true, &node.outputs[0].0, per_machine)?;
        if pickup.1 > depth || drop.1 > depth {
            return None;
        }
        Some(Self {
            node,
            tap: 0,
            pickup,
            drop,
            limit: parts.hand_limit(drop.0, true, drop.1, per_machine),
        })
    }
}

// Exclude impossible cuts before they take a slot in the search budget.
pub(super) fn compatible(producers: &[Node], parts: &Parts<'_>) -> bool {
    producers.first().is_some_and(|first| {
        producers
            .iter()
            .all(|n| Batch::new(n, parts, first.footprint.0).is_some())
    })
}

pub(super) fn place(
    assembly: &mut Assembly,
    producers: &[Node],
    ports: &[(&str, f64, i32)],
    edge: i32,
    width: i32,
    height: i32,
    parts: &Parts<'_>,
) -> Option<()> {
    let first = producers.first()?;
    let raw = &first.inputs.first()?.0;
    let depth = first.footprint.0;
    if edge < 2 || edge >= width || height <= 0 || depth < 1 || edge.checked_mul(height)? > 160_000
    {
        return None;
    }
    let mut strip = Strip {
        groups: vec![],
        imports: ports.to_vec(),
        edge,
        height,
        depth,
        length: 0,
        spec: parts.options.effective_belt_spec(),
    };
    let mut rate = 0.;
    for node in producers {
        let [(input, in_rate)] = node.inputs.as_slice() else {
            return None;
        };
        let [(output, out_rate)] = node.outputs.as_slice() else {
            return None;
        };
        if input != raw {
            return None;
        }
        let index = strip
            .imports
            .iter()
            .position(|&(key, _, _)| key == output)?;
        let (_, flow, tap) = strip.imports.remove(index);
        if (flow - out_rate).abs() > 1e-8 * flow.max(1.) {
            return None;
        }
        strip.groups.push(Batch {
            tap,
            ..Batch::new(node, parts, depth)?
        });
        strip.length += i32::try_from(node.machine_count).ok()?.checked_mul(depth)?;
        rate += in_rate;
    }
    if rate > parts.speed + 1e-8 || strip.imports.iter().any(|&(name, _, _)| name == raw) {
        return None;
    }
    strip.groups.sort_by_key(|g| g.tap);
    let d = strip.find()?;
    let g = &assembly.grid;
    if d.occupied.iter().enumerate().any(|(i, &used)| {
        let k = i as i32;
        used && !g.belt_tile_is_free(k % edge, k / edge)
    }) {
        return None;
    }
    for (node, (x, y)) in d.machines {
        let row = Row {
            node,
            x: vec![x],
            y,
            share: 1. / node.machine_count as f64,
        };
        assembly.group(&row, 0, None, false).ok()?;
    }
    let g = &mut assembly.grid;
    for (name, (x, y), dir, limit) in d.arms {
        g.place_rect(name, x, y, 1, 1, Some(dir), |e| {
            e.override_stack_size = limit
        })
        .ok()?;
    }
    for ((x, y), dir, io) in d.belts {
        if let Some(io) = io {
            g.place_underground_spec(&strip.spec, x, y, dir, io).ok()?;
        } else {
            g.place_belt_spec(&strip.spec, x, y, dir).ok()?;
        }
    }
    assembly.terminal(raw, rate, false, width, d.entry);
    for (name, amount, y) in strip.imports {
        assembly.terminal(name, amount, false, width, y);
    }
    Some(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dense::demand::{
        extract,
        tests::{DATA, scenario},
    };
    use crate::{Blueprint, LayoutOptions, topology::verify_transport};

    #[test]
    fn three_machines_share_one_feed_and_supply_separate_taps() {
        let (store, ports) = &*DATA;
        let (factory, status) = scenario(
            "assembling-machine-1",
            &[("iron-gear-wheel", 1.), ("pipe", 2.)],
        );
        let d = extract(&factory, &status, store, ports, &Default::default()).unwrap();
        let options = LayoutOptions::default();
        let spec = options.effective_belt_spec();
        let parts = Parts {
            options: &options,
            ports,
            speed: spec.items_per_sec,
        };
        let taps: Vec<_> = d
            .outputs
            .iter()
            .map(|(name, rate)| (name.as_str(), *rate, if name == "pipe" { 10 } else { 7 }))
            .collect();
        for edge in [7, 9] {
            let mut a = Assembly::new("local feed", &d);
            for &(_, _, y) in &taps {
                a.grid.place_belt_spec(&spec, edge, y, East).unwrap();
            }
            place(&mut a, &d.nodes, &taps, edge, edge + 1, 15, &parts).unwrap();
            assert_eq!(a.machines.len(), 3);
            assert_eq!(a.report.bus_item_lanes.len(), 1);
            assert_eq!(a.report.bus_item_lanes[0].item, "iron-plate");
            // Simulate a downstream consumer exactly at each tap by
            // treating the original east-facing belt as the sink.
            for &(name, amount, y) in &taps {
                a.terminal(name, amount, true, edge + 1, y);
            }
            let mut bp = Blueprint::new("local feed", None, vec![]);
            bp.entities = a.grid.entities;
            let check = verify_transport(&bp, Some((&a.plan, &a.report)), ports, &options);
            assert!(check.items.is_empty(), "{:?}", check.items);
        }
    }
}
