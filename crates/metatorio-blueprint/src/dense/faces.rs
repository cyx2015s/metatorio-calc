//! A machine exposes sites on its entire perimeter. Select one physical
//! connection for every material and direct transfer. A site is exclusive
//! even when two arms would reach different tiles on the same belt.
use super::{
    Assembly, Candidate, Demand, Parts,
    demand::Node,
    pack, pipes,
    placements::{self, Point},
};
use crate::{
    FluidPortKind, catalog,
    fluid_ports::external_pipe_tile_mirrored,
    schema::Direction::{self, *},
};
use metatorio_data::store::PrototypeStore;
use std::cell::Cell;

const SIDES: [Direction; 4] = [West, East, North, South];
// A long hand needs three tiles, a turn needs one more, and up to
// four extra rows or columns are searched for fluid manifolds.
const MARGIN: i32 = 8;

#[derive(Clone, Copy)]
struct Machine<'a> {
    node: &'a Node,
    at: Point,
}

fn step((x, y): Point, d: Direction, r: i32) -> Point {
    let (dx, dy) = d.delta();
    (x + dx * r, y + dy * r)
}

impl Machine<'_> {
    fn contains(&self, (x, y): Point) -> bool {
        let (u, v) = self.at;
        let (w, h) = self.node.footprint;
        (u..u + w).contains(&x) && (v..v + h).contains(&y)
    }

    fn sites(&self, side: Direction) -> impl Iterator<Item = Point> + use<> {
        let (x, y) = self.at;
        let (w, h) = self.node.footprint;
        let len = if matches!(side, North | South) { w } else { h };
        (0..len).map(move |i| match side {
            North => (x + i, y - 1),
            South => (x + i, y + h),
            West => (x - 1, y + i),
            East => (x + w, y + i),
        })
    }
}

#[derive(Clone, Copy)]
struct Arm<'a> {
    at: Point,
    pickup: Direction,
    name: &'a str,
    limit: Option<u32>,
}

#[derive(Clone, Copy)]
struct Terminal<'a> {
    item: &'a str,
    rate: f64,
    output: bool,
    y: i32,
}

struct Link<'a> {
    terminal: Option<Terminal<'a>>,
    arms: Vec<Arm<'a>>,
    // Extend rays beyond the machines while testing conflicts. They will
    // be cut back to the exact boundary after all routes have been picked.
    belts: Vec<(Point, Direction)>,
    tunnel: Option<(Point, Point)>,
    spill: Option<Point>,
    // Machine indices in order of first access to this input belt.
    order: Vec<usize>,
    bounds: Bounds,
}

#[derive(Clone, Copy, Debug)]
struct Bounds {
    left: i32,
    top: i32,
    right: i32,
    bottom: i32,
}
impl Bounds {
    fn include(&mut self, (x, y): Point) {
        self.left = self.left.min(x);
        self.right = self.right.max(x);
        self.top = self.top.min(y);
        self.bottom = self.bottom.max(y);
    }
    fn union(mut self, b: Self) -> Self {
        self.include((b.left, b.top));
        self.include((b.right, b.bottom));
        self
    }
    fn width(self) -> i32 {
        self.right - self.left + 1
    }
    fn height(self) -> i32 {
        self.bottom - self.top + 1
    }
    fn area(self) -> i64 {
        i64::from(self.width()) * i64::from(self.height())
    }
    fn contains(self, (x, y): Point) -> bool {
        (self.left..=self.right).contains(&x) && (self.top..=self.bottom).contains(&y)
    }
}

impl Link<'_> {
    // A dead-end input can still side-load a different route. Reject that
    // contact before attempting pipe searches or running the full audit.
    fn conflicts(&self, other: &Self) -> bool {
        let leaks = |a: &Self, b: &Self| {
            a.spill
                .is_some_and(|p| b.belts.iter().any(|&(q, _)| q == p))
        };
        if leaks(self, other) || leaks(other, self) {
            return true;
        }
        match (self.tunnel, other.tunnel) {
            (Some((a, b)), Some((c, d))) => {
                let overlap =
                    |i: i32, j: i32, k: i32, l: i32| i.min(j) <= k.max(l) && k.min(l) <= i.max(j);
                (a.0 == b.0 && c.0 == d.0 && a.0 == c.0 && overlap(a.1, b.1, c.1, d.1))
                    || (a.1 == b.1 && c.1 == d.1 && a.1 == c.1 && overlap(a.0, b.0, c.0, d.0))
            }
            _ => false,
        }
    }

    fn tiles(&self) -> impl Iterator<Item = Point> + '_ {
        self.arms
            .iter()
            .map(|a| a.at)
            .chain(self.belts.iter().map(|b| b.0))
    }
}

// Machine indices are global. A producer can serve machines on different
// faces, and a downstream machine can simultaneously consume several
// intermediates. Only fully internal products can use direct transfers.
struct Transfer {
    from: usize,
    to: usize,
    count: i32,
}

fn dependencies(demand: &Demand, parts: &Parts<'_>) -> Option<Vec<Transfer>> {
    let mut edges = vec![];
    let mut offset = 0;
    for a in &demand.nodes {
        let (component, rate) = &a.outputs[0];
        let mut target = 0;
        for b in &demand.nodes {
            for (item, used) in &b.inputs {
                if item == component {
                    if (used - rate).abs() > rate * 1e-8 {
                        return None;
                    }
                    for (i, j, count) in
                        pack::allocation(a.machine_count, b.machine_count, *rate, parts)?
                    {
                        edges.push(Transfer {
                            from: offset + i,
                            to: target + j,
                            count,
                        });
                    }
                }
            }
            target += b.machine_count;
        }
        offset += a.machine_count;
    }
    Some(edges)
}

fn transfers<'a>(
    machines: &[Machine<'a>],
    edges: &[Transfer],
    parts: &Parts<'a>,
    bounds: Bounds,
) -> Option<Vec<Vec<Link<'a>>>> {
    if edges.is_empty() {
        return Some(vec![]);
    }
    let name = parts.hands(1, false, 0.)?.0;
    let mut groups = vec![];
    for &Transfer {
        from: i,
        to: j,
        count,
    } in edges
    {
        let (from, to) = (machines[i], machines[j]);
        let mut choices = vec![];
        for side in SIDES {
            let sites: Vec<_> = from
                .sites(side)
                .filter(|&p| {
                    to.contains(step(p, side, 1)) && !machines.iter().any(|m| m.contains(p))
                })
                .collect();
            for set in sites.windows(count as usize) {
                let arms = set
                    .iter()
                    .map(|&at| Arm {
                        at,
                        name,
                        pickup: side.opposite(),
                        limit: None,
                    })
                    .collect();
                choices.push(Link {
                    arms,
                    bounds,
                    terminal: None,
                    belts: vec![],
                    tunnel: None,
                    spill: None,
                    order: vec![],
                });
            }
        }
        if choices.is_empty() {
            return None;
        }
        groups.push(choices);
    }
    Some(groups)
}

// Each possible hand points at a specific pickup tile. Group choices by
// the coordinate of a rail through those tiles, independent of machine rows.
#[derive(Clone, Copy)]
struct Tap<'a> {
    arm: Arm<'a>,
    tile: Point,
    count: usize,
}

fn taps<'a>(
    m: Machine<'a>,
    rate: f64,
    output: bool,
    parts: &Parts<'a>,
    machines: &[Machine<'_>],
) -> Vec<Tap<'a>> {
    let mut taps = vec![];
    for reach in 1..=2 {
        let Some((name, count)) = parts.hands(reach, output, rate) else {
            continue;
        };
        let limit = parts.hand_limit(name, output, count, rate);
        for side in SIDES {
            let pickup = if output { side.opposite() } else { side };
            for at in m.sites(side) {
                let tile = step(at, side, reach);
                if m.contains(step(at, side.opposite(), reach))
                    && !machines
                        .iter()
                        .any(|other| other.contains(at) || other.contains(tile))
                {
                    taps.push(Tap {
                        arm: Arm {
                            at,
                            pickup,
                            name,
                            limit,
                        },
                        tile,
                        count: count as usize,
                    });
                }
            }
        }
    }
    taps
}

fn rails<'a>(
    t: Terminal<'a>,
    machines: &[Machine<'a>],
    parts: &Parts<'a>,
    base: Bounds,
) -> Vec<Link<'a>> {
    let mut sets = vec![];
    for &m in machines {
        let node = m.node;
        let ports = if t.output {
            &node.outputs
        } else {
            &node.inputs
        };
        if let Some((_, r)) = ports.iter().find(|(k, _)| k == t.item) {
            sets.push(taps(
                m,
                *r / node.machine_count as f64,
                t.output,
                parts,
                machines,
            ));
        }
    }
    let Some(first) = sets.first() else {
        return vec![];
    };
    let mut choices = vec![];
    for vertical in [false, true] {
        let axis = |(x, y): Point| if vertical { (x, y) } else { (y, x) };
        let mut lines = first.iter().map(|p| axis(p.tile).0).collect::<Vec<_>>();
        lines.sort_unstable();
        lines.dedup();
        for line in lines {
            let mut groups = vec![];
            for set in &sets {
                let taps: Vec<_> = set.iter().filter(|p| axis(p.tile).0 == line).collect();
                if taps.is_empty() {
                    break;
                }
                groups.push(taps);
            }
            if groups.len() != sets.len() {
                continue;
            }
            let offsets = groups.iter().map(Vec::len).max().unwrap();
            'offset: for offset in 0..offsets {
                let mut lo = i32::MAX;
                let mut hi = i32::MIN;
                let mut arms = vec![];
                let mut bounds = base;
                let mut stops = vec![];
                for group in &groups {
                    let tap = group[offset % group.len()];
                    let mut left = tap.count;
                    // Keep a second drop site at the downstream end of a
                    // saturated lane. The final batch must fill any gaps
                    // left in the belt by the preceding machines.
                    if t.output
                        && !vertical
                        && t.rate + 1e-8 >= parts.speed
                        && !groups.iter().any(|g| {
                            let other = g[offset % g.len()];
                            other.arm.pickup == tap.arm.pickup && other.tile.0 > tap.tile.0
                        })
                    {
                        left = left.max(2);
                    }

                    for p in group
                        .iter()
                        .cycle()
                        .skip(offset % group.len())
                        .take(group.len())
                    {
                        if p.arm.pickup != tap.arm.pickup || p.arm.name != tap.arm.name {
                            continue;
                        }
                        let k = axis(p.tile).1;
                        stops.push(k);
                        lo = lo.min(k);
                        hi = hi.max(k);
                        bounds.include(p.tile);
                        arms.push(p.arm);
                        left -= 1;
                        if left == 0 {
                            break;
                        }
                    }
                    if left != 0 {
                        continue 'offset;
                    }
                }
                if vertical && lo == hi {
                    continue;
                }
                // On a cold start, feeding opposite ends first can fill
                // both machine buffers with complementary ingredients.
                // Keep the priority of equal-sized groups consistent.
                let mut order = vec![];
                if !t.output && groups.len() > 1 && groups.len() == arms.len() {
                    order.extend(0..stops.len());
                    order.sort_by_key(|&i| stops[i]);
                    if order
                        .windows(2)
                        .any(|pair| stops[pair[0]] == stops[pair[1]])
                    {
                        order.clear(); // two arms at the same belt tile
                    }
                }
                stops.sort_unstable();
                let span = if machines.len() == machines[0].node.machine_count {
                    0
                } else {
                    parts.options.effective_belt_spec().max_underground_span()
                };
                let gap = stops
                    .windows(2)
                    .map(|pair| (pair[0] + 1, pair[1] - 1))
                    .filter(|&(a, b)| b - a >= 2 && b - a <= span)
                    .max_by_key(|&(a, b)| b - a);
                let edge = if t.output {
                    base.right + MARGIN
                } else {
                    -MARGIN
                };
                let mut add =
                    |tip: i32, y: i32, mut belts: Vec<(Point, Direction)>, bounds: Bounds| {
                        for x in edge.min(tip)..=edge.max(tip) {
                            belts.push(((x, y), East));
                        }
                        // The interval between two consecutive taps may pass
                        // under other belts or machines. Leave surface tiles
                        // at both taps, and never put an entrance on a bend.
                        let spill = (!t.output).then(|| {
                            if !vertical {
                                return (hi + 1, line);
                            }
                            if y <= lo {
                                (line, hi + 1)
                            } else {
                                (line, lo - 1)
                            }
                        });
                        for buried in [false, true] {
                            let mut run = belts.clone();
                            let tunnel = if buried {
                                let Some((a, b)) = gap else { break };
                                let point = |k| if vertical { (line, k) } else { (k, line) };
                                run.retain(|&(p, _)| {
                                    let (l, k) = axis(p);
                                    l != line || k <= a || k >= b
                                });
                                let dir = run.iter().find(|&&(p, _)| p == point(a)).unwrap().1;
                                Some(if dir == North {
                                    (point(b), point(a))
                                } else {
                                    (point(a), point(b))
                                })
                            } else {
                                None
                            };
                            if run.iter().any(|&(p, _)| {
                                machines.iter().any(|m| m.contains(p))
                                    || arms.iter().any(|a| a.at == p)
                            }) {
                                continue;
                            }
                            choices.push(Link {
                                arms: arms.clone(),
                                terminal: Some(Terminal { y, ..t }),
                                belts: run,
                                bounds,
                                tunnel,
                                spill,
                                order: if vertical && y > lo {
                                    order.iter().rev().copied().collect()
                                } else {
                                    order.clone()
                                },
                            });
                        }
                    };
                if !vertical {
                    add(if t.output { lo } else { hi }, line, vec![], bounds);
                    continue;
                }
                // The end facing the factory boundary stays straight for
                // the external feed, even if the next tile is a corner.
                let sign = if t.output { 1 } else { -1 };
                bounds.include((line + sign, lo));
                for down in [false, true] {
                    let dir = if down == t.output { North } else { South };
                    let end = if down { hi } else { lo };
                    for extra in 0..=2 {
                        let y = if down { lo - extra } else { hi + extra };
                        let mut b = bounds;
                        b.include((line, y));
                        let mut belts = vec![];
                        for k in y.min(end)..=y.max(end) {
                            if k != y || !t.output {
                                belts.push(((line, k), dir))
                            }
                        }
                        add(if t.output { line } else { line - 1 }, y, belts, b);
                    }
                }
            }
        }
    }
    choices.sort_by_key(|l| (l.bounds.area(), l.belts.len(), l.arms.len()));
    choices
}

#[derive(Debug)]
struct Pose {
    direction: Direction,
    mirror: bool,
    // Alternative pipe tiles are grouped by storage, relative to top left.
    ports: Vec<Vec<Point>>,
}

fn poses(node: &Node, parts: &Parts<'_>, store: &PrototypeStore) -> Vec<Pose> {
    if node.fluid_inputs.is_empty() {
        return vec![Pose {
            direction: North,
            mirror: false,
            ports: vec![],
        }];
    }
    let meta = parts.ports;
    let (w, h) = node.footprint;
    let can_mirror = catalog::can_mirror_machine(store, &node.machine);
    let mut options: Vec<Pose> = vec![];
    for direction in SIDES {
        for mirror in [false, true].into_iter().take(1 + usize::from(can_mirror)) {
            let ports = node
                .fluid_inputs
                .iter()
                .enumerate()
                .map(|(i, (fluid, _))| {
                    meta.recipe_ports(&node.machine, &node.recipe, fluid, FluidPortKind::Input, i)
                        .into_iter()
                        .map(|j| {
                            external_pipe_tile_mirrored(
                                0,
                                0,
                                w,
                                h,
                                direction,
                                mirror,
                                &meta.ports_for(&node.machine)[j],
                            )
                            .0
                        })
                        .collect::<Vec<_>>()
                })
                .collect::<Vec<_>>();
            if !options.iter().any(|p| p.ports == ports) {
                options.push(Pose {
                    direction,
                    mirror,
                    ports,
                });
            }
        }
    }
    options
}

struct Scene<'a> {
    name: &'a str,
    demand: &'a Demand,
    machines: Vec<Machine<'a>>,
    poses: &'a [Vec<Pose>],
    parts: &'a Parts<'a>,
    bound: &'a Cell<i64>,
    stride: i32,
    align_feeds: bool,
}

impl<'a> Scene<'a> {
    fn index(&self, (x, y): Point) -> usize {
        ((y + MARGIN) * self.stride + x + MARGIN) as usize
    }

    fn emit(&self, links: &[&Link<'a>], b: Bounds, orientations: &[&Pose]) -> Option<Candidate> {
        let mut a = Assembly::new(self.name, self.demand);
        let (width, height) = (b.width(), b.height());
        let spec = self.parts.options.effective_belt_spec();
        let mut consumers = vec![];
        for (m, pose) in self.machines.iter().zip(orientations) {
            let (x, y) = (m.at.0 - b.left, m.at.1 - b.top);
            let row = pack::Row {
                node: m.node,
                x: vec![x],
                y,
                share: 1. / m.node.machine_count as f64,
            };
            a.group(&row, 0, Some(pose.direction), pose.mirror).ok()?;
            if !m.node.fluid_inputs.is_empty() {
                consumers.push(pipes::Consumer {
                    node: m.node,
                    x,
                    y,
                    direction: pose.direction,
                    mirror: pose.mirror,
                });
            }
        }
        for link in links {
            if let Some(t) = link.terminal {
                a.terminal(t.item, t.rate, t.output, width, t.y - b.top);
            }
            for arm in &link.arms {
                a.grid
                    .place_rect(
                        arm.name,
                        arm.at.0 - b.left,
                        arm.at.1 - b.top,
                        1,
                        1,
                        Some(arm.pickup),
                        |e| e.override_stack_size = arm.limit,
                    )
                    .ok()?;
            }
            for &(p, d) in &link.belts {
                if b.contains(p) {
                    let (x, y) = (p.0 - b.left, p.1 - b.top);
                    match link.tunnel {
                        Some((start, _)) if p == start => {
                            a.grid.place_underground_spec(&spec, x, y, d, "input")
                        }
                        Some((_, end)) if p == end => {
                            a.grid.place_underground_spec(&spec, x, y, d, "output")
                        }
                        _ => a.grid.place_belt_spec(&spec, x, y, d),
                    }
                    .ok()?;
                }
            }
        }
        a.report.bus_fluid_lanes = pipes::route(
            &mut a.grid,
            &consumers,
            width,
            height,
            &self.demand.fluids,
            self.parts.ports,
            self.parts.options,
        )?;
        a.finish(self.demand, self.parts.options, width, height)
            .ok()
    }

    fn complete(
        &self,
        links: &[&Link<'a>],
        tight: Bounds,
        taken: &[bool],
        budget: &mut usize,
        consider: &mut impl FnMut(Result<Candidate, String>),
    ) {
        let mut boxes = vec![tight];
        if !self.demand.fluids.is_empty() {
            // Leave space only where the pipe search actually needs it.
            for k in 1..=if self.demand.fluids.len() > 1 { 4 } else { 3 } {
                boxes.extend([
                    Bounds {
                        top: tight.top - k,
                        ..tight
                    },
                    Bounds {
                        bottom: tight.bottom + k,
                        ..tight
                    },
                    Bounds {
                        left: tight.left - k,
                        ..tight
                    },
                    Bounds {
                        right: tight.right + k,
                        ..tight
                    },
                ]);
            }
            boxes.sort_by_key(|b| b.area());
        }
        'envelope: for b in boxes {
            if b.area() > self.bound.get() || *budget == 0 {
                break;
            }
            let mut valid = Vec::with_capacity(self.machines.len());
            for (m, poses) in self.machines.iter().zip(self.poses) {
                let options: Vec<_> = poses
                    .iter()
                    .filter(|p| {
                        p.ports.iter().all(|ports| {
                            ports.iter().any(|&(x, y)| {
                                let at = (x + m.at.0, y + m.at.1);
                                b.contains(at) && !taken[self.index(at)]
                            })
                        })
                    })
                    .collect();
                if options.is_empty() {
                    continue 'envelope;
                }
                valid.push(options);
            }
            // Uniform, alternating and mixed orientations. Test repeated
            // mirror pairs first, so two adjacent plants can share a pipe.
            let count = valid.iter().fold(1usize, |n, v| (n * v.len()).min(24));
            let mut previous = vec![];
            for attempt in 0..(count + 4) {
                let mut k = attempt.saturating_sub(4);
                let mut key = 0u64;
                let orientation: Vec<_> = valid
                    .iter()
                    .enumerate()
                    .map(|(i, v)| {
                        let j = match attempt {
                            0 => 0,
                            1 => i % 2,
                            2 => 1 - i % 2,
                            3 => 1,
                            _ => {
                                let index = k % v.len();
                                k /= v.len();
                                index
                            }
                        } % v.len();
                        key = key * 8 + j as u64;
                        v[j]
                    })
                    .collect();
                if previous.contains(&key) {
                    continue;
                }
                previous.push(key);
                *budget -= 1;
                if let Some(candidate) = self.emit(links, b, &orientation) {
                    consider(Ok(candidate));
                    if self.bound.get() <= b.area() {
                        break;
                    }
                }
                if *budget == 0 {
                    break;
                }
            }
        }
    }

    fn combine<'b>(
        &self,
        groups: &'b [Vec<Link<'a>>],
        links: &mut Vec<&'b Link<'a>>,
        bounds: Bounds,
        taken: &mut [bool],
        budget: &mut usize,
        visits: &mut usize,
        consider: &mut impl FnMut(Result<Candidate, String>),
    ) {
        let Some((first, rest)) = groups.split_first() else {
            self.complete(links, bounds, taken, budget, consider);
            return;
        };
        for link in first {
            if *budget == 0 || *visits == 0 || link.bounds.area() > self.bound.get() {
                break;
            }
            *visits -= 1;
            let b = bounds.union(link.bounds);
            if b.area() > self.bound.get()
                || link.tiles().any(|p| taken[self.index(p)])
                || links.iter().any(|q| {
                    q.conflicts(link)
                        || self.align_feeds
                            && link.order.len() == q.order.len()
                            && link.order != q.order
                })
            {
                continue;
            }
            for p in link.tiles() {
                taken[self.index(p)] = true
            }
            links.push(link);
            self.combine(rest, links, b, taken, budget, visits, consider);
            links.pop();
            for p in link.tiles() {
                taken[self.index(p)] = false
            }
        }
    }
}

pub(super) fn search(
    name: &str,
    demand: &Demand,
    parts: &Parts<'_>,
    store: &PrototypeStore,
    bound: &Cell<i64>,
    mut consider: impl FnMut(Result<Candidate, String>),
) {
    if demand.nodes.iter().map(|n| n.machine_count).sum::<usize>() > super::MAX_CELL
        || demand
            .nodes
            .iter()
            .any(|n| n.footprint.0 != n.footprint.1 || n.footprint.0 > 9)
        || demand.inputs.len() > 5
        || demand.outputs.len() != 1
        || demand.fluids.len() > 2
        || demand
            .inputs
            .iter()
            .chain(&demand.outputs)
            .any(|(_, rate)| *rate > parts.speed + 1e-8)
    {
        return;
    }
    let nodes: Vec<_> = demand
        .nodes
        .iter()
        .flat_map(|n| std::iter::repeat_n(n, n.machine_count))
        .collect();
    let poses: Vec<_> = nodes.iter().map(|n| poses(n, parts, store)).collect();
    let mut remaining = 6500;
    let Some(edges) = dependencies(demand, parts) else {
        return;
    };
    let mut patterns = if demand.nodes.len() <= 2 {
        placements::patterns(demand)
    } else {
        let sizes: Vec<_> = nodes.iter().map(|n| n.footprint.0).collect();
        let pairs: Vec<_> = edges.iter().map(|t| (t.from, t.to)).collect();
        placements::tree_patterns(&sizes, &pairs)
    };
    // A shared transverse channel plus outer rails can carry five or
    // more items when neither stage has enough room on one face.
    if demand.inputs.len() >= 4 && demand.nodes.len() == 2 {
        let n = demand.nodes[0].machine_count;
        patterns.sort_by_key(|p| {
            let spread = p[..n].iter().map(|p| p.1).max().unwrap()
                - p[..n].iter().map(|p| p.1).min().unwrap();
            !(p[0].0 < p[n].0 && spread >= demand.nodes[0].footprint.1 + 3)
        });
    }
    // An ordering preference must never rule out the only feasible layout.
    let align = demand.inputs.len() > 1 && demand.nodes.iter().any(|n| n.machine_count > 1);
    for align_feeds in [true, false].into_iter().skip(usize::from(!align)) {
        for positions in &patterns {
            if remaining == 0 {
                break;
            }
            let mut base = Bounds {
                left: 0,
                right: 0,
                top: 0,
                bottom: 0,
            };
            let machines: Vec<_> = nodes
                .iter()
                .zip(positions)
                .map(|(&node, &at)| {
                    base.include((at.0 + node.footprint.0 - 1, at.1 + node.footprint.1 - 1));
                    Machine { node, at }
                })
                .collect();
            if base.area() > bound.get() {
                continue;
            }
            let Some(mut groups) = transfers(&machines, &edges, parts, base) else {
                continue;
            };
            for (output, ports) in [(true, &demand.outputs), (false, &demand.inputs)] {
                for (item, rate) in ports {
                    groups.push(rails(
                        Terminal {
                            item,
                            rate: *rate,
                            output,
                            y: 0,
                        },
                        &machines,
                        parts,
                        base,
                    ));
                }
            }
            if groups.iter().any(Vec::is_empty) {
                continue;
            }
            groups.sort_by_key(Vec::len);
            let stride = base.width() + 2 * MARGIN;
            let mut taken = vec![false; (stride * (base.height() + 2 * MARGIN)) as usize];
            let scene = Scene {
                name,
                demand,
                machines,
                poses: &poses,
                parts,
                bound,
                stride,
                align_feeds,
            };
            for m in &scene.machines {
                for dx in 0..m.node.footprint.0 {
                    for dy in 0..m.node.footprint.1 {
                        taken[scene.index((m.at.0 + dx, m.at.1 + dy))] = true
                    }
                }
            }
            let initial = remaining.min(if demand.fluids.is_empty() { 100 } else { 400 });
            let mut budget = initial;
            let mut visits = if demand.inputs.len() >= 4 {
                400_000
            } else {
                40_000
            };
            scene.combine(
                &groups,
                &mut vec![],
                base,
                &mut taken,
                &mut budget,
                &mut visits,
                &mut consider,
            );
            remaining -= initial - budget;
        }
        if bound.get() < 200_000 {
            break;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dense::demand::tests::{DATA, scenario};

    #[test]
    fn contacts_use_each_cardinal_face_for_load_unload_and_handoff() {
        let (store, meta) = &*DATA;
        let (factory, solve) = scenario(
            "assembling-machine-3",
            &[("copper-cable", 1.), ("electronic-circuit", 1.)],
        );
        let d = super::super::demand::extract(&factory, &solve, store, meta, &Default::default())
            .unwrap();
        let options = crate::LayoutOptions::default();
        let parts = Parts {
            options: &options,
            ports: meta,
            speed: options.effective_belt_spec().items_per_sec,
        };
        let a = Machine {
            node: &d.nodes[0],
            at: (4, 4),
        };
        let bounds = Bounds {
            left: 0,
            top: 0,
            right: 10,
            bottom: 10,
        };
        for side in SIDES {
            for output in [false, true] {
                let choices = taps(a, 1., output, &parts, &[a]);
                let arm = choices
                    .iter()
                    .find(|t| t.tile == step((5, 5), side, 3))
                    .unwrap()
                    .arm;
                assert_eq!(arm.pickup, if output { side.opposite() } else { side });
            }
            let b = Machine {
                node: &d.nodes[1],
                at: step(a.at, side, 4),
            };
            let edge = Transfer {
                from: 0,
                to: 1,
                count: 1,
            };
            let choices = transfers(&[a, b], &[edge], &parts, bounds).unwrap();
            assert_eq!(choices[0].len(), 3);
            for link in &choices[0] {
                assert!(link.belts.is_empty() && link.terminal.is_none());
                let arm = link.arms[0];
                assert!(a.contains(step(arm.at, arm.pickup, 1)));
                assert!(b.contains(step(arm.at, arm.pickup.opposite(), 1)));
            }
        }
    }
}
