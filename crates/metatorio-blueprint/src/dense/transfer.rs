//! Share an inventory between physical chutes. Work in local perimeter
//! coordinates so identically shaped sources can face any of the four
//! directions, including on different sides of a rectangular inventory.
use super::{Assembly, Candidate, Demand, Parts, pack::Row};
use crate::{
    BeltSpec, LayoutError,
    extract::TransferInventory,
    fluid_ports::transfer::Setting,
    schema::Direction::{self, East, North, South, West},
    topology::{Tile, step},
};
use metatorio_core::planet::surface_properties_of;
use metatorio_data::store::PrototypeStore;
use metatorio_runtime::document::FactoryDocument;
use std::{cell::Cell, collections::BTreeSet};

/// Start at an inventory corner. Walk along the edge in feed order,
/// or radially outwards by a given number of tiles.
#[derive(Debug, Clone, Copy)]
struct Edge {
    corner: Tile,
    normal: Direction,
    along: Direction,
    span: i32,
    // Offset of the physical landing tile from the start of a source.
    bias: i32,
}
impl Edge {
    fn tile(self, u: i32, radius: i32) -> Tile {
        step(step(self.corner, self.along, u), self.normal, radius)
    }
    fn corner_of_source(self, u: i32, (depth, pitch): Tile) -> Tile {
        let a = self.tile(u, 1);
        let b = self.tile(u + pitch - 1, depth);
        (a.0.min(b.0), a.1.min(b.1))
    }
    fn new(
        (width, height): Tile,
        node: &super::demand::Node,
        ports: &crate::FluidPortRegistry,
    ) -> Option<[Self; 4]> {
        let corners = [
            (0, 0),
            (0, height - 1),
            (width - 1, height - 1),
            (width - 1, 0),
        ];
        let normals = [West, South, East, North];
        let mut edges: [Self; 4] = std::array::from_fn(|i| Self {
            corner: corners[i],
            normal: normals[i],
            along: normals[(i + 1) % 4],
            span: if i % 2 == 0 { height } else { width },
            bias: 0,
        });
        for e in &mut edges {
            let dir = e.normal.opposite();
            let (x, y) = e.corner_of_source(0, node.footprint);
            let (w, h) = crate::topology::oriented_size(node.footprint, true, dir);
            let center = (x as f64 + w as f64 * 0.5, y as f64 + h as f64 * 0.5);
            let (dx, dy) = ports.direct_drop_tile(&node.machine, center, dir)?;
            let project = |d: Direction| {
                let v = d.delta();
                (dx - e.corner.0) * v.0 + (dy - e.corner.1) * v.1
            };
            e.bias = project(e.along);
            // Check the axis perpendicular to the edge too. A chute can
            // jump past a thin inventory despite hitting its projection.
            let depth = if e.normal.delta().0 == 0 {
                height
            } else {
                width
            };
            if !(0..node.footprint.1).contains(&e.bias)
                || !((1 - depth)..=0).contains(&project(e.normal))
            {
                e.bias = -1;
            }
        }
        Some(edges)
    }
    /// Allow a machine corner to overhang the end of the wall, but
    /// require the actual drop tile of every source to be in bounds.
    fn available(self, machines: i32, pitch: i32, before: bool) -> i32 {
        if machines == 0 {
            return self.span;
        }
        let overhang = if before {
            pitch - 1 - self.bias
        } else {
            self.bias
        };
        (self.span + overhang - machines * pitch).max(0)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
struct Shape {
    area: i64,
    turns: usize,
    cost: i32,
    start: usize,
    sources: [i32; 4],
    exits: [i32; 4],
}

struct Station<'a> {
    name: &'a str,
    footprint: Tile,
    setting: Setting<'a>,
    input: (&'a str, i32),
    output: &'a str,
    batch: Option<u32>,
    belt: BeltSpec,
    edges: [Edge; 4],
}

fn err(e: LayoutError) -> String {
    e.to_string()
}

impl Station<'_> {
    /// Enumerate counts rather than permutations of identical sources.
    /// A single feed follows an open arc of the perimeter. Only an
    /// intermediate face may need to bridge the entire block of outputs.
    fn shapes(&self, n: i32, k: i32, (depth, pitch): Tile, bound: i64) -> Vec<Shape> {
        let radius = depth + 2;
        let (w, h) = self.footprint;
        let max = self.edges.map(|e| {
            if e.bias < 0 {
                0
            } else {
                1 + (e.span - 1) / pitch
            }
        });
        let mut shapes = vec![];
        for a in (n - max[1] - max[2] - max[3]).max(0)..=n.min(max[0]) {
            for b in (n - a - max[2] - max[3]).max(0)..=(n - a).min(max[1]) {
                for c in (n - a - b - max[3]).max(0)..=(n - a - b).min(max[2]) {
                    let sources = [a, b, c, n - a - b - c];
                    let caps: [i32; 4] = std::array::from_fn(|i| {
                        let edge = self.edges[i];
                        edge.available(sources[i], pitch, true)
                            .max(edge.available(sources[i], pitch, false))
                    });
                    if caps.iter().sum::<i32>() < k {
                        continue;
                    }
                    for start in 0..4 {
                        if sources[start] == 0 {
                            continue;
                        }
                        let turns = (0..4)
                            .rev()
                            .find(|&t| sources[(start + t) % 4] > 0)
                            .unwrap();
                        let mut free = caps;
                        for step in 1..turns {
                            let i = (start + step) % 4;
                            free[i] = free[i].min(self.belt.max_underground_gap);
                        }
                        let runs = |i: usize| (4 + i - start) % 4 <= turns;
                        for mask in 1..16 {
                            let enabled = |i: usize| (mask >> i) & 1 != 0;
                            let mut exits: [i32; 4] =
                                std::array::from_fn(|i| i32::from(enabled(i)));
                            let occupied = exits.iter().sum::<i32>();
                            if occupied > k
                                || (0..4).any(|i| exits[i] > free[i])
                                || (0..4).filter(|&i| enabled(i)).map(|i| free[i]).sum::<i32>() < k
                            {
                                continue;
                            }
                            let out = |i| {
                                if sources[i] > 0 {
                                    radius
                                } else if runs(i) || exits[i] > 0 {
                                    2
                                } else {
                                    0
                                }
                            };
                            let area =
                                i64::from(w + out(0) + out(2)) * i64::from(h + out(1) + out(3));
                            if area > bound {
                                continue;
                            }
                            for _ in occupied..k {
                                let i = (0..4)
                                    .filter(|&i| enabled(i) && exits[i] < free[i])
                                    .min_by_key(|&i| (exits[i] + sources[i] * pitch, runs(i)))
                                    .unwrap();
                                exits[i] += 1;
                            }
                            let cost = (0..4)
                                .map(|i| {
                                    let filled = sources[i] * pitch + exits[i];
                                    filled * filled
                                        + i32::from(sources[i] > 0 && exits[i] > 0) * pitch
                                })
                                .sum();
                            shapes.push(Shape {
                                area,
                                turns,
                                cost,
                                start,
                                sources,
                                exits,
                            });
                        }
                    }
                    if shapes.len() > 1024 {
                        shapes.select_nth_unstable(64);
                        shapes.truncate(64);
                    }
                }
            }
        }
        shapes.sort_unstable();
        shapes.truncate(64);
        shapes
    }

    fn place(
        &self,
        name: &str,
        demand: &Demand,
        parts: &Parts<'_>,
        shape: Shape,
        align: i32,
        bend: i32,
    ) -> Result<Candidate, String> {
        let node = &demand.nodes[0];
        let (depth, pitch) = node.footprint;
        // Where no source needs a feeder the bend can hug the output
        // arms. Only overhanging machines may require a wider arc.
        let depth_at = |i: usize| {
            if shape.sources[i % 4] > 0 {
                depth + 2
            } else {
                bend
            }
        };
        let (w, h) = self.footprint;
        let mut a = Assembly::new(name, demand);
        let id = a
            .grid
            .place_rect(self.name, 0, 0, w, h, None, |e| {
                e.recipe = self.setting.recipe.map(str::to_owned);
                e.recipe_quality = self.setting.quality.map(str::to_owned);
            })
            .map_err(err)?;
        a.plan.transfer_inventories.insert(
            id,
            TransferInventory {
                footprint: self.footprint,
                items: node.outputs.iter().map(|v| v.0.clone()).collect(),
            },
        );
        let (arm, hands) = self.input;
        let mut products = demand.outputs.iter();
        for j in 0..4 {
            let i = (shape.start + j) % 4;
            let e = self.edges[i];
            let radius = depth_at(i);
            let count = shape.sources[i];
            let k = shape.exits[i];
            let dir = e.normal.opposite();
            let mut before = j == 0 || (j != shape.turns && align == 2);
            if k > e.available(count, pitch, before) {
                before = !before;
            }
            let outlets = if count == 0 {
                (e.span - k) * align / 2
            } else if before {
                0
            } else {
                e.span - k
            };
            let mut lo = -e.bias;
            let mut hi = e.span - 1 - e.bias - (count - 1) * pitch;
            if count > 0 && k > 0 {
                if before {
                    lo = lo.max(k);
                } else {
                    hi = hi.min(outlets - count * pitch);
                }
            }
            if count > 0 && lo > hi {
                return Err("insufficient edge length".into());
            }
            let origin = lo + (hi - lo) * align / 2;
            let mut first = i32::MAX;
            let mut last = i32::MIN;
            for source in 0..count {
                let u = origin + source * pitch;
                let (x, y) = e.corner_of_source(u, node.footprint);
                a.group(
                    &Row {
                        node,
                        x: vec![x],
                        y,
                        share: 1. / node.machine_count as f64,
                    },
                    0,
                    Some(dir),
                    false,
                )?;
                let pickup = u + (-u).clamp(0, pitch - hands);
                first = first.min(pickup);
                last = last.max(pickup + hands);
                for d in pickup..pickup + hands {
                    let (x, y) = e.tile(d, radius - 1);
                    a.grid
                        .place_rect(arm, x, y, 1, 1, Some(e.normal), |_| {})
                        .map_err(err)?;
                }
            }
            let mut crosses = false;
            if j <= shape.turns {
                // The following edge owns the bend. An intermediate
                // side without sources still carries the original feed.
                let mut begin = if j == 0 { first } else { -depth_at(i + 3) };
                let end = if j == shape.turns {
                    last
                } else {
                    e.span - 1 + depth_at(i + 1)
                };
                crosses = k > 0 && outlets < end && outlets + k > begin;
                let lower = outlets - 1;
                let upper = outlets + k;
                if crosses {
                    if k > self.belt.max_underground_gap || lower < begin || upper >= end {
                        return Err("insufficient span below output arms".into());
                    }
                    if j == 0 && lower == begin {
                        begin -= 1;
                    }
                }
                if j == 0 {
                    let (item, input) = &demand.inputs[0];
                    a.connector(item, *input, false, e.tile(begin, radius), e.along);
                }
                for d in begin..end {
                    let (x, y) = e.tile(d, radius);
                    if crosses && (lower..=upper).contains(&d) {
                        if d == lower || d == upper {
                            a.grid
                                .place_underground_spec(
                                    &self.belt,
                                    x,
                                    y,
                                    e.along,
                                    if d == lower { "input" } else { "output" },
                                )
                                .map_err(err)?;
                        }
                    } else {
                        a.grid
                            .place_belt_spec(&self.belt, x, y, e.along)
                            .map_err(err)?;
                    }
                }
            }
            for d in outlets..outlets + k {
                let (item, rate) = products.next().ok_or("missing transfer product")?;
                let (x, y) = e.tile(d, 1);
                a.grid
                    .place_rect(self.output, x, y, 1, 1, Some(dir), |arm| {
                        super::feedback::filter(arm, item);
                        arm.filters[0]
                            .quality
                            .get_or_insert_with(|| "normal".into());
                        arm.override_stack_size = self.batch;
                    })
                    .map_err(err)?;
                let distance = if crosses { radius } else { 2 };
                for r in 2..=distance {
                    let (x, y) = e.tile(d, r);
                    a.grid
                        .place_belt_spec(&self.belt, x, y, e.normal)
                        .map_err(err)?;
                }
                a.connector(item, *rate, true, e.tile(d, distance), e.normal);
            }
        }
        a.finish(
            demand,
            parts,
            w + depth_at(0) + depth_at(2),
            h + depth_at(1) + depth_at(3),
        )
    }
}

pub(super) fn search(
    factory: &FactoryDocument,
    demand: &Demand,
    parts: &Parts<'_>,
    store: &PrototypeStore,
    bound: &Cell<i64>,
    consider: &mut dyn FnMut(Result<Candidate, String>),
) {
    let [node] = demand.nodes.as_slice() else {
        return;
    };
    let [(input, rate)] = demand.inputs.as_slice() else {
        return;
    };
    let ports = parts.ports;
    let opts = parts.options;
    if !node.is_direct_drop
        || !node.is_furnace
        || node.machine_count == 0
        || !node.fluid_inputs.is_empty()
        || !node.catalyst_items.is_empty()
        || node.has_return()
        || ports.machine_changes_quality(&node.machine, &node.machine_modules)
        || demand.outputs.len() < 2
        || node.outputs.len() != demand.outputs.len()
        || *rate > parts.speed + crate::boundary::EPS
    {
        return;
    }
    let (_, mh) = node.footprint;
    let Some(feed) = parts.hands(1, false, input, rate / node.machine_count as f64) else {
        return;
    };
    if feed.1 > mh {
        return;
    }
    let batch = opts.belt_stack_size.max(1);
    let output = opts
        .output_inserter_name
        .as_ref()
        .unwrap_or(&opts.inserter_name);
    let hand = ports.waits_for_hand(output).then_some(batch);
    if !ports.can_filter(output)
        || ports.inserter_reach(output) != Some(1)
        || batch > 1
            && (hand.is_none() || ports.arm_delivery_stack(output, opts.tech_bonuses, hand) < batch)
    {
        return;
    }
    let items: BTreeSet<_> = node.outputs.iter().map(|v| v.0.clone()).collect();
    if !ports.transfer_items(&items, batch)
        || node.outputs.iter().any(|(k, r)| {
            let cap = ports.stacked_arm_rate(
                output,
                opts.tech_bonuses,
                ports.hand_limit_for_item(k, hand),
                batch,
                parts.speed,
            );
            *r > cap.min(parts.speed / 2.) + crate::boundary::EPS
        })
    {
        return;
    }
    let settings = &factory.settings;
    let surface = surface_properties_of(
        store,
        settings.planet.as_deref(),
        settings.surface.as_deref(),
    );
    let n = node.machine_count as i32;
    let k = demand.outputs.len() as i32;
    let belt = opts.effective_belt_spec();
    let mut tried = BTreeSet::new();
    for (name, inventory) in &ports.transfer.inventories {
        let (w, h) = inventory.size;
        let max = 2 * (1 + (h - 1) / mh) + 2 * (1 + (w - 1) / mh);
        if k > 2 * (w + h)
            || n > max
            || w > 64
            || h > 64
            || !inventory.fits_surface(store, name, surface.as_ref())
            || !inventory.has_room(store, name, &items, batch)
        {
            continue;
        }
        let Some(setting) = ports.transfer.setting(name, &items) else {
            continue;
        };
        // Same geometry and inventory semantics imply the same search.
        if !tried.insert((inventory.size, setting.recipe.is_some())) {
            continue;
        }
        let Some(edges) = Edge::new(inventory.size, node, ports) else {
            continue;
        };
        let station = Station {
            edges,
            name,
            footprint: inventory.size,
            setting,
            input: feed,
            output,
            batch: hand,
            belt: belt.clone(),
        };
        for shape in station.shapes(n, k, node.footprint, bound.get()) {
            if shape.area > bound.get() {
                break;
            }
            let bend = (1..shape.turns).any(|j| shape.sources[(shape.start + j) % 4] == 0);
            for align in [0, 2, 1] {
                // Keep the wide fallback when a neighbouring machine
                // projects over the position of the short corner.
                let max_bend = if bend {
                    mh.min(node.footprint.0 + 2).max(2)
                } else {
                    2
                };
                for offset in 2..=max_bend {
                    if let Ok(c) = station.place(&factory.name, demand, parts, shape, align, offset)
                    {
                        consider(Ok(c));
                        break;
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests;
