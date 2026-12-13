//! Synthesize one small solved group, then reuse its physical contacts.
//! The split is over the *whole* production chain. Seam logistics, fluids
//! and power are always solved on the assembled factory.
use super::{
    Assembly, Candidate, Demand, MAX_AREA, MAX_CELL, Parts,
    demand::Node,
    faces, manifold,
    pack::{Port, Row},
    pipes,
};
use crate::{
    catalog,
    schema::Direction::{self, *},
    verify_generated,
};
use metatorio_data::store::PrototypeStore;
use std::{
    cell::Cell,
    collections::{BTreeMap, BTreeSet},
};

const EPS: f64 = 1e-8;

fn ceil(n: f64) -> usize {
    (n - 1e-9).ceil().max(1.) as usize
}

struct Division {
    share: f64,
    copies: usize,
    tail: f64,
}

// Breakpoints for a whole extra machine. A division must preserve every
// installed count, even when the last copy runs at a different load.
fn divisions(nodes: &[Node]) -> Vec<Division> {
    let mut candidates: Vec<_> = nodes
        .iter()
        .flat_map(|n| {
            (1..=n.machine_count.min(MAX_CELL)).flat_map(move |k| {
                [
                    k as f64 / n.machine_count as f64,
                    k as f64 / n.exact_machines,
                ]
            })
        })
        .filter(|&s| s.is_finite() && s > 0. && s <= 1. + EPS)
        .collect();
    candidates.sort_by(f64::total_cmp);
    candidates.dedup_by(|a, b| (*a - *b).abs() < 1e-10);
    let mut result = vec![];
    for share in candidates {
        let copies = (share.recip() + 1e-9).floor() as usize;
        let tail = (1. - copies as f64 * share).max(0.);
        if copies < 1 {
            continue;
        }
        let tail = if tail < 1e-10 { 0. } else { tail };
        let mut full_count = 0;
        if !nodes.iter().all(|n| {
            let unit = ceil(n.exact_machines * share);
            full_count += unit;
            let rem = if tail > 0. {
                ceil(n.exact_machines * tail)
            } else {
                0
            };
            unit * copies + rem == n.machine_count
        }) || full_count > MAX_CELL
        {
            continue;
        }
        result.push(Division {
            share,
            copies,
            tail,
        });
    }
    result.sort_by_key(|d| (d.tail > 0., std::cmp::Reverse(d.copies)));
    result
}

fn portion(d: &Demand, share: f64) -> Demand {
    let mut sub = d.clone();
    for n in &mut sub.nodes {
        n.exact_machines *= share;
        n.machine_count = ceil(n.exact_machines);
        for (_, rate) in n
            .inputs
            .iter_mut()
            .chain(&mut n.outputs)
            .chain(&mut n.fluid_inputs)
        {
            *rate *= share;
        }
    }
    for (_, rate) in sub
        .inputs
        .iter_mut()
        .chain(&mut sub.outputs)
        .chain(&mut sub.fluids)
    {
        *rate *= share;
    }
    sub
}

struct Site {
    node: usize,
    x: i32,
    y: i32,
    direction: Direction,
    mirror: bool,
    can_mirror: bool,
}

struct Tile {
    name: String,
    x: i32,
    y: i32,
    direction: Direction,
    limit: Option<u32>,
    underground: Option<String>,
}

struct Tap {
    item: String,
    output: bool,
    y: i32,
    rate: f64,
    upper: f64,
    tip: i32,
}

// A reusable cell deliberately has no entity numbers, copper wires,
// utility poles, pipe network, or external source and drain infrastructure.
struct Stamp {
    width: i32,
    height: i32,
    sites: Vec<Site>,
    tiles: Vec<Tile>,
    taps: Vec<Tap>,
    through: bool,
}

fn flip(dir: Direction, reflect: bool) -> Direction {
    if reflect && matches!(dir, North | South) {
        dir.opposite()
    } else {
        dir
    }
}

impl Stamp {
    fn capture(
        c: &Candidate,
        sub: &Demand,
        store: &PrototypeStore,
        parts: &Parts<'_>,
    ) -> Option<Self> {
        let (left, top, right, bottom) = c.layout.bounding_box;
        let (width, height) = (right - left + 1, bottom - top + 1);
        let nodes: Vec<_> = sub
            .nodes
            .iter()
            .enumerate()
            .flat_map(|(i, n)| std::iter::repeat_n(i, n.machine_count))
            .collect();
        let spec = parts.options.effective_belt_spec();
        let mut sites = vec![];
        let mut tiles = vec![];
        let mut through = true;
        for e in &c.blueprint.entities {
            let direction = Direction::from_u8(e.direction.unwrap_or_default())?;
            if e.recipe.is_some() {
                let node = *nodes.get(sites.len())?;
                let n = &sub.nodes[node];
                if e.recipe.as_ref() != Some(&n.recipe) || e.name != n.machine {
                    return None;
                }
                let (x, y, _, _) = crate::verify::top_left(e, n.footprint);
                sites.push(Site {
                    node,
                    x: x - left,
                    y: y - top,
                    direction,
                    mirror: e.mirror.unwrap_or_default(),
                    can_mirror: catalog::can_mirror_machine(store, &n.machine),
                });
            } else if e.name == spec.belt_name
                || e.name == spec.underground_name
                || parts.ports.inserter_reach(&e.name).is_some()
            {
                let (x, y, _, _) = crate::verify::top_left(e, (1, 1));
                if e.name == spec.belt_name || e.name == spec.underground_name {
                    through &= direction == East
                }
                tiles.push(Tile {
                    name: e.name.clone(),
                    x: x - left,
                    y: y - top,
                    direction,
                    limit: e.override_stack_size,
                    underground: e.io_type.clone(),
                });
            }
        }
        if sites.len() != nodes.len() {
            return None;
        }
        let mut taps = vec![];
        let mut rows = BTreeSet::new();
        for l in &c.layout.bus_item_lanes {
            let output = sub.outputs.iter().any(|(k, _)| k == &l.item);
            let y = l.y - top;
            through &= rows.insert(y);
            let mut tip = if output { width - 1 } else { 0 };
            for t in &tiles {
                if t.y != y {
                    continue;
                }
                through &= t.name == spec.belt_name || t.name == spec.underground_name;
                tip = if output { tip.min(t.x) } else { tip.max(t.x) };
            }
            through &= !sites
                .iter()
                .any(|s| (s.y..s.y + sub.nodes[s.node].footprint.1).contains(&y));
            // With a straight rail the side follows the machine. A turn
            // may swap it. The global lane audit checks all actual drops.
            let mut upper = 0.;
            if output {
                for s in &sites {
                    let n = &sub.nodes[s.node];
                    if n.outputs[0].0 == l.item && s.y < y {
                        upper += n.outputs[0].1 / n.machine_count as f64
                    }
                }
            }
            taps.push(Tap {
                item: l.item.clone(),
                output,
                y,
                rate: l.rate_per_sec,
                upper: upper.min(l.rate_per_sec),
                tip,
            });
        }
        Some(Self {
            width,
            height,
            sites,
            tiles,
            taps,
            through,
        })
    }
}

// Keep both the smallest standalone solution and a possibly different
// solution with open horizontal rails for adjoining copies.
#[derive(Default)]
struct Stock {
    compact: Option<Stamp>,
    open: Option<Stamp>,
}

fn stock(sub: &Demand, store: &PrototypeStore, parts: &Parts<'_>) -> Stock {
    let mut stock = Stock::default();
    let mut scores = [(i64::MAX, usize::MAX); 2];
    let bound = Cell::new(MAX_AREA);
    let mut consider = |c: Candidate| {
        let score = (c.layout.area(), c.layout.total_entities);
        if scores.iter().all(|s| *s <= score) {
            return;
        }
        let Some(stamp) = Stamp::capture(&c, sub, store, parts) else {
            return;
        };
        let slot = usize::from(stamp.through);
        if score >= scores[slot] {
            return;
        }
        if !verify_generated(
            &c.blueprint,
            parts.options,
            &c.plan,
            &c.layout,
            store,
            parts.ports,
        )
        .passed
        {
            return;
        }
        scores[slot] = score;
        if slot == 0 {
            stock.compact = Some(stamp)
        } else {
            stock.open = Some(stamp)
        }
        bound.set(
            scores[1]
                .0
                .min((scores[0].0.saturating_mul(2)).min(MAX_AREA)),
        );
    };
    super::bridge::search("", sub, parts, &mut consider);
    faces::search("", sub, parts, store, &bound, |c| {
        if let Ok(c) = c {
            consider(c)
        }
    });
    stock
}

#[derive(Clone, Copy)]
struct Strip<'a> {
    cell: &'a Stamp,
    share: f64,
    copies: usize,
    reflect: bool,
    y: i32,
}

impl<'a> Strip<'a> {
    fn width(&self) -> i32 {
        self.copies as i32 * self.cell.width
    }
    fn row(&self, y: i32, h: i32) -> i32 {
        self.y
            + if self.reflect {
                self.cell.height - y - h
            } else {
                y
            }
    }
    fn ports(&self) -> impl Iterator<Item = (Port<'a>, i32)> + use<'a, '_> {
        let factor = self.copies as f64;
        self.cell.taps.iter().map(move |t| {
            let upper = if self.reflect {
                t.rate - t.upper
            } else {
                t.upper
            };
            (
                Port {
                    item: &t.item,
                    rate: t.rate * factor,
                    upper: upper * factor,
                    output: t.output,
                    tip: if t.output {
                        t.tip
                    } else {
                        self.width() - self.cell.width + t.tip
                    },
                },
                self.row(t.y, 1),
            )
        })
    }
    fn draw<'d>(
        &self,
        assembly: &mut Assembly,
        d: &'d Demand,
        left: i32,
        right: i32,
        parts: &Parts<'_>,
        consumers: &mut Vec<pipes::Consumer<'d>>,
    ) -> Option<()> {
        let spec = parts.options.effective_belt_spec();
        let c = self.cell;
        for i in 0..self.copies {
            let dx = left + i as i32 * c.width;
            for s in &c.sites {
                let n = &d.nodes[s.node];
                let (x, y) = (dx + s.x, self.row(s.y, n.footprint.1));
                let count = c.sites.iter().filter(|q| q.node == s.node).count();
                let row = Row {
                    node: n,
                    share: self.share / count as f64,
                    x: vec![x],
                    y,
                };
                let dir = flip(s.direction, self.reflect);
                let mirror =
                    s.mirror ^ (self.reflect && s.can_mirror && !n.fluid_inputs.is_empty());
                assembly.group(&row, 0, Some(dir), mirror).ok()?;
                if !n.fluid_inputs.is_empty() {
                    consumers.push(pipes::Consumer {
                        node: n,
                        x,
                        y,
                        direction: dir,
                        mirror,
                    });
                }
            }
            for t in &c.tiles {
                let (x, y) = (dx + t.x, self.row(t.y, 1));
                let dir = flip(t.direction, self.reflect);
                if t.name == spec.underground_name {
                    assembly
                        .grid
                        .place_underground_spec(&spec, x, y, dir, t.underground.as_deref()?)
                        .ok()?;
                } else if t.name == spec.belt_name {
                    assembly.grid.place_belt_spec(&spec, x, y, dir).ok()?;
                } else {
                    assembly
                        .grid
                        .place_rect(&t.name, x, y, 1, 1, Some(dir), |e| {
                            e.override_stack_size = t.limit
                        })
                        .ok()?;
                }
            }
            for t in &c.taps {
                let y = self.row(t.y, 1);
                let gap = if t.output {
                    if i == 0 { 0..0 } else { dx..dx + t.tip }
                } else if i + 1 < self.copies {
                    dx + t.tip + 1..dx + c.width
                } else {
                    0..0
                };
                for x in gap {
                    assembly.grid.place_belt_spec(&spec, x, y, East).ok()?;
                }
            }
        }
        for t in c.taps.iter().filter(|t| t.output) {
            for x in left + self.width()..right {
                assembly
                    .grid
                    .place_belt_spec(&spec, x, self.row(t.y, 1), East)
                    .ok()?;
            }
        }
        Some(())
    }
}

struct Plant<'a> {
    name: &'a str,
    full: &'a Demand,
    core: &'a Demand,
    suppliers: &'a [Node],
    parts: &'a Parts<'a>,
    bound: &'a Cell<i64>,
    budget: usize,
    bend_budget: usize,
}

impl Plant<'_> {
    fn splice(
        &mut self,
        strips: &[Strip<'_>],
        height: i32,
        consider: &mut impl FnMut(Result<Candidate, String>),
    ) {
        let width = strips.iter().map(Strip::width).max().unwrap();
        let mut ports: Vec<_> = strips.iter().flat_map(Strip::ports).collect();
        ports.sort_by_key(|&(_, y)| y);
        let Some(inputs) = manifold::Side::plan(&ports, self.parts.speed, false, width) else {
            return;
        };
        let mut bend = false;
        let outputs = manifold::Side::plan(&ports, self.parts.speed, true, width).or_else(|| {
            // At a bend, the machines' vertical positions need not correspond
            // to the receiving sides. Try a relaxed packing in that case.
            // Only a complete verification of the actual lanes can accept it.
            if self.bend_budget == 0 || strips.iter().all(|s| s.cell.through) {
                return None;
            }
            bend = true;
            let mut relaxed = ports.clone();
            for (port, _) in &mut relaxed {
                if port.output {
                    port.upper = port.rate / 2.;
                }
            }
            manifold::Side::plan(&relaxed, self.parts.speed, true, width)
        });
        let Some(outputs) = outputs else {
            return;
        };
        let spec = self.parts.options.effective_belt_spec();
        let has_feed = !self.suppliers.is_empty();
        let west: &[i32] = if has_feed {
            &[6, 7, 8, 9, 10, 12, 14]
        } else if self.full.fluids.is_empty() {
            &[0]
        } else {
            &[0, 1, 2, 3]
        };
        // Speculative bend layouts must not crowd out straight rails.
        let budget = if bend {
            &mut self.bend_budget
        } else {
            &mut self.budget
        };
        for &padding in west {
            let left = padding + inputs.width;
            let right = left + width;
            let total = right + outputs.width;
            if i64::from(total) * i64::from(height) > self.bound.get() || *budget == 0 {
                break;
            }
            *budget -= 1;
            let make = || -> Option<Candidate> {
                let mut a = Assembly::new(self.name, self.full);
                let mut consumers = vec![];
                for s in strips {
                    s.draw(&mut a, self.core, left, right, self.parts, &mut consumers)?;
                }
                inputs.place(&mut a.grid, &spec, left).ok()?;
                outputs.place(&mut a.grid, &spec, right).ok()?;
                if has_feed {
                    let ports: Vec<_> = inputs
                        .terminals()
                        .map(|(t, y)| (t.item, t.rate, y))
                        .collect();
                    super::feed::place(
                        &mut a,
                        self.suppliers,
                        &ports,
                        padding,
                        total,
                        height,
                        self.parts,
                    )?;
                } else {
                    for (p, y) in inputs.terminals() {
                        for x in 0..padding {
                            a.grid.place_belt_spec(&spec, x, y, East).ok()?;
                        }
                        a.terminal(p.item, p.rate, false, total, y);
                    }
                }
                for (p, y) in outputs.terminals() {
                    a.terminal(p.item, p.rate, true, total, y);
                }
                a.report.bus_fluid_lanes = pipes::route(
                    &mut a.grid,
                    &consumers,
                    total,
                    height,
                    &self.full.fluids,
                    self.parts.ports,
                    self.parts.options,
                )?;
                let c = a
                    .finish(self.full, self.parts.options, total, height)
                    .ok()?;
                Some(c)
            };
            if let Some(c) = make() {
                consider(Ok(c));
            }
        }
    }

    fn fit(
        &mut self,
        mut strips: Vec<Strip<'_>>,
        consider: &mut impl FnMut(Result<Candidate, String>),
    ) {
        let n = strips.len();
        let multiple = !self.suppliers.is_empty();
        for gap in [0, 1] {
            if gap > 0 && (self.core.fluids.is_empty() || n == 1) {
                break;
            }
            let plain: i32 =
                strips.iter().map(|s| s.cell.height).sum::<i32>() + gap * (n as i32 - 1);
            if i64::from(plain) * i64::from(strips.iter().map(Strip::width).max().unwrap())
                > self.bound.get()
            {
                break;
            }
            for orientation in 0..if n == 1 { 1 } else { 4 } {
                for &head in if multiple { &[0, 6, 7][..] } else { &[0][..] } {
                    let mut y = head;
                    for (i, s) in strips.iter_mut().enumerate() {
                        s.y = y;
                        y += s.cell.height + gap;
                        s.reflect = match orientation {
                            0 => false,
                            1 => i % 2 == 1,
                            2 => i % 2 == 0,
                            _ => i >= n.div_ceil(2),
                        };
                    }
                    self.splice(&strips, y - gap, consider);
                }
            }
        }
    }
}

// Different strip lengths allow prime numbers of machines and a lightly
// loaded tail without ever rounding the repeated groups independently.
fn lengths(d: &Demand, speed: f64, div: &Division) -> Vec<Vec<usize>> {
    let limit = d
        .inputs
        .iter()
        .chain(&d.outputs)
        .map(|(_, rate)| ((speed + EPS) / (rate * div.share)).floor() as usize)
        .min()
        .unwrap_or(div.copies)
        .min(div.copies);
    if limit == 0 {
        return vec![];
    }
    let mut result = vec![];
    let mut seen = BTreeSet::new();
    let first = div.copies.div_ceil(limit);
    let mut add = |v: Vec<usize>| {
        if v.len() <= 48 && seen.insert(v.clone()) {
            result.push(v)
        }
    };
    for count in (first..=div.copies.min(first + 3)).chain([first * 2, div.copies]) {
        if count > div.copies || count > 48 {
            continue;
        }
        let small = div.copies / count;
        let large = div.copies % count;
        add((0..count).map(|i| small + usize::from(i < large)).collect());
    }
    for span in [limit, 12, 10, 8, 6, 4, 3, 2] {
        if span > limit || div.copies.div_ceil(span) > 48 {
            continue;
        }
        add((0..div.copies)
            .step_by(span)
            .map(|k| (div.copies - k).min(span))
            .collect());
    }
    result
}

fn arrange(
    plant: &mut Plant<'_>,
    store: &PrototypeStore,
    consider: &mut impl FnMut(Result<Candidate, String>),
) {
    let core = plant.core;
    let mut cache = BTreeMap::<u64, Stock>::new();
    let key = |s: f64| (s * 1e12).round() as u64;
    for div in divisions(&core.nodes).into_iter().take(3) {
        let previous = plant.bound.get();
        if plant.budget == 0 {
            break;
        }
        if div.tail > 0. {
            cache
                .entry(key(div.tail))
                .or_insert_with(|| stock(&portion(core, div.tail), store, plant.parts));
        }
        // A primitive repeat is cheap to tile, and it can cover a long
        // run even when all larger groups exhaust their search budget.
        cache
            .entry(key(div.share))
            .or_insert_with(|| stock(&portion(core, div.share), store, plant.parts));
        let capacity = if !plant.suppliers.is_empty() && cache[&key(div.share)].open.is_some() {
            2
        } else {
            8
        };
        let size: usize = core
            .nodes
            .iter()
            .map(|n| ceil(n.exact_machines * div.share))
            .sum();
        for spans in lengths(core, plant.parts.speed, &div) {
            if plant.budget == 0 {
                break;
            }
            for &span in &spans {
                // Reuse the same rail across as many tiles as the port
                // capacity allows. The expensive search stays local.
                for unit in (1..=span.min(MAX_CELL / size))
                    .rev()
                    .filter(|k| span % k == 0)
                    .take(3)
                {
                    let s = unit as f64 * div.share;
                    let sub = portion(core, s);
                    if sub.nodes.iter().map(|n| n.machine_count).sum::<usize>() != size * unit {
                        continue;
                    }
                    if cache.len() >= capacity {
                        break;
                    }
                    cache
                        .entry(key(s))
                        .or_insert_with(|| stock(&sub, store, plant.parts));
                }
            }
            let mut proposals = vec![];
            for &span in &spans {
                let mut choices = vec![];
                for unit in 1..=span.min(MAX_CELL / size) {
                    if span % unit != 0 {
                        continue;
                    }
                    let share = unit as f64 * div.share;
                    if let Some(stock) = cache.get(&key(share)) {
                        for cell in stock.open.iter().chain(&stock.compact) {
                            if unit < span && !cell.through {
                                continue;
                            }
                            choices.push(Strip {
                                cell,
                                share,
                                copies: span / unit,
                                reflect: false,
                                y: 0,
                            });
                        }
                    }
                }
                proposals.push(choices);
            }
            if div.tail > 0. {
                let t = &cache[&key(div.tail)];
                proposals.push(
                    t.compact
                        .iter()
                        .chain(&t.open)
                        .map(|cell| Strip {
                            cell,
                            share: div.tail,
                            copies: 1,
                            reflect: false,
                            y: 0,
                        })
                        .collect(),
                );
            }
            if proposals.iter().any(Vec::is_empty) {
                continue;
            }
            let mut seen = BTreeSet::new();
            for mode in 0..4 {
                let indices: Vec<_> = proposals
                    .iter()
                    .map(|choices| {
                        choices
                            .iter()
                            .enumerate()
                            .min_by_key(|(_, s)| match mode {
                                0 => s.width() * s.cell.height,
                                1 => s.cell.height,
                                2 => s.width(),
                                _ => -(s.copies as i32),
                            })
                            .unwrap()
                            .0
                    })
                    .collect();
                if !seen.insert(indices.clone()) {
                    continue;
                }
                let strips = indices
                    .iter()
                    .enumerate()
                    .map(|(i, &k)| proposals[i][k])
                    .collect();
                plant.fit(strips, consider);
            }
        }
        if plant.bound.get() < previous {
            break;
        }
    }
}

pub(super) fn search(
    name: &str,
    full: &Demand,
    parts: &Parts<'_>,
    store: &PrototypeStore,
    bound: &Cell<i64>,
    mut consider: impl FnMut(Result<Candidate, String>),
) {
    let count: usize = full.nodes.iter().map(|n| n.machine_count).sum();
    if !(MAX_CELL + 1..=256).contains(&count)
        || full.outputs.len() != 1
        || full.fluids.len() > 2
        || full.nodes.len() > 8
        || full
            .nodes
            .iter()
            .any(|n| n.footprint.0 != n.footprint.1 || n.footprint.0 > 9)
    {
        return;
    }
    let mut plant = Plant {
        name,
        full,
        core: full,
        suppliers: &[],
        parts,
        bound,
        budget: 240,
        bend_budget: 32,
    };
    arrange(&mut plant, store, &mut consider);
    if full.nodes.len() < 2 {
        return;
    }
    // The factory graph has one target here. Use its inter-zone cost
    // for deciding which edges to cut, but retain exact quality keys
    // and the physical belt tier from this demand.
    let weight = metatorio_runtime::cluster::SplitCostConfig::default();
    let mut groups = Vec::new();
    for (raw, rate) in &full.inputs {
        if *rate > parts.speed + EPS {
            continue;
        }
        let (suppliers, core_nodes): (Vec<_>, Vec<_>) = full
            .nodes
            .iter()
            .cloned()
            .partition(|node| node.inputs.iter().any(|(k, _)| k == raw));
        if core_nodes.is_empty() || !super::feed::compatible(&suppliers, parts) {
            continue;
        }
        let mut core = full.clone();
        core.nodes = core_nodes;
        let mut cut = 0.;
        core.inputs.retain(|(k, _)| k != raw);
        for n in &suppliers {
            let (key, rate) = &n.outputs[0];
            if *rate > parts.speed / 2. + EPS
                || core
                    .inputs
                    .iter()
                    .chain(&core.outputs)
                    .any(|(k, _)| k == key)
                || core.nodes.iter().any(|n| &n.outputs[0].0 == key)
            {
                cut = f64::INFINITY;
                break;
            }
            cut += weight.inter_zone_type_cost + weight.inter_zone_flow_cost * rate / parts.speed;
            core.inputs.push((key.clone(), *rate));
        }
        if cut.is_finite() && !divisions(&core.nodes).is_empty() {
            groups.push((cut, suppliers, core));
        }
    }
    groups.sort_by(|a, b| a.0.total_cmp(&b.0));
    for (_, suppliers, core) in groups.into_iter().take(2) {
        let mut shared = Plant {
            name,
            full,
            core: &core,
            suppliers: &suppliers,
            parts,
            bound,
            budget: 320,
            bend_budget: 32,
        };
        arrange(&mut shared, store, &mut consider);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dense::demand::{
        extract,
        tests::{DATA, scenario},
    };

    fn demand(recipes: &[(&str, f64)]) -> Demand {
        let (store, ports) = &*DATA;
        let (factory, status) = scenario("assembling-machine-3", recipes);
        extract(&factory, &status, store, ports, &Default::default()).unwrap()
    }

    #[test]
    fn fractional_load_uses_a_smaller_final_cell() {
        let full = demand(&[("copper-cable", 9.75), ("electronic-circuit", 6.5)]);
        let d = divisions(&full.nodes).into_iter().next().unwrap();
        let group = portion(&full, d.share);
        let tail = portion(&full, d.tail);
        let machines = |d: &Demand| d.nodes.iter().map(|n| n.machine_count).collect::<Vec<_>>();
        assert_eq!(d.copies, 3);
        assert_eq!(machines(&group), [3, 2]);
        assert_eq!(machines(&tail), [1, 1]);
        for (i, n) in full.nodes.iter().enumerate() {
            let a = &group.nodes[i];
            let b = &tail.nodes[i];
            assert_eq!(
                d.copies * a.machine_count + b.machine_count,
                n.machine_count
            );
            assert!(
                (d.copies as f64 * a.outputs[0].1 + b.outputs[0].1 - n.outputs[0].1).abs() < EPS
            );
        }
    }

    #[test]
    fn never_copies_a_single_shared_supplier_for_each_pair() {
        let full = demand(&[
            ("iron-gear-wheel", 1.),
            ("engine-unit", 20.),
            ("electric-engine-unit", 20.),
        ]);
        assert!(divisions(&full.nodes).is_empty());
        let pairs = divisions(&full.nodes[1..]);
        assert_eq!(pairs[0].copies, 20);
        assert_eq!(pairs[0].tail, 0.);
    }
}
