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
    // A direct transfer has no terminal. A multi-product source still
    // needs a filter so that a different result never enters the hand.
    direct_filter: Option<&'a str>,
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
    output: usize,
    to: usize,
    count: i32,
}

fn dependencies(demand: &Demand, parts: &Parts<'_>) -> Option<Vec<Transfer>> {
    let mut edges = vec![];
    let mut offset = 0;
    for a in &demand.nodes {
        for (output, (component, rate)) in a.outputs.iter().enumerate() {
            let mut target = 0;
            let mut assigned = false;
            for b in &demand.nodes {
                for (item, used) in &b.inputs {
                    if item != component {
                        continue;
                    }
                    // Shared byproducts may leave on one common rail. A
                    // handoff instead pairs one complete recipe output
                    // with a single consuming recipe. Partial handoffs
                    // require a priority split and a physical overflow.
                    if assigned
                        || (used - rate).abs() > rate * 1e-8
                        || demand
                            .inputs
                            .iter()
                            .chain(&demand.outputs)
                            .any(|(k, _)| k == item)
                        || demand
                            .nodes
                            .iter()
                            .filter(|n| n.outputs.iter().any(|(k, _)| k == item))
                            .count()
                            != 1
                    {
                        return None;
                    }
                    assigned = true;
                    for (i, j, count) in
                        pack::allocation(component, a.machine_count, b.machine_count, *rate, parts)?
                    {
                        edges.push(Transfer {
                            from: offset + i,
                            output,
                            to: target + j,
                            count,
                        });
                    }
                }
                target += b.machine_count;
            }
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
    // allocation() already checked reach and capacity for this hand.
    let name = parts.options.inserter_name.as_str();
    let mut groups = vec![];
    for &Transfer {
        from: i,
        output,
        to: j,
        count,
    } in edges
    {
        let (from, to) = (machines[i], machines[j]);
        let direct_filter =
            (from.node.outputs.len() > 1).then(|| from.node.outputs[output].0.as_str());
        if direct_filter.is_some() && !parts.ports.can_filter(name) {
            return None;
        }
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
                    direct_filter,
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
    item: &str,
    rate: f64,
    output: bool,
    parts: &Parts<'a>,
    machines: &[Machine<'_>],
) -> Vec<Tap<'a>> {
    let mut taps = vec![];
    for reach in 1..=2 {
        let Some((name, count)) = parts.hands(reach, output, item, rate) else {
            continue;
        };
        let limit = parts.hand_limit(name, output, count, rate);
        for side in SIDES {
            let pickup = if output { side.opposite() } else { side };
            // Long hands can stand one tile farther out, reaching back to
            // the rim of the machine. A short inner belt may then end just
            // before this arm, leaving room for a third independent feed.
            let outer = !output && reach == 2 && crowded(machines) && matches!(side, North | South);
            for at in m
                .sites(side)
                .flat_map(|p| std::iter::once(p).chain(outer.then(|| step(p, side, 1))))
            {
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
    if let [m] = machines
        && t.output
        // Even below half-belt speed, a small inventory stack can
        // require more unloading arms than will fit on one face.
        && (t.rate > parts.speed / 2. + crate::boundary::EPS
            || parts.hands(1, true, t.item, t.rate)
                .is_some_and(|(_, n)| n > m.node.footprint.1))
    {
        return opposed_drops(t, *m, parts, base);
    }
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
                t.item,
                if machines.len() == 1 {
                    t.rate
                } else {
                    *r / node.machine_count as f64
                },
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
                // An east-side pickup needs a turn around the machine.
                // This is also useful for a single hand on a crowded face.
                let around = vertical
                    && !t.output
                    && line > base.right
                    && machines.len() == 1
                    && (machines[0].node.inputs.len() > 5
                        || machines[0]
                            .node
                            .inputs
                            .iter()
                            .any(|(_, r)| *r > parts.speed));
                if vertical && lo == hi && !around {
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
                                direct_filter: None,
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
                    let max_extra = if around { base.height() + 3 } else { 2 };
                    for extra in 0..=max_extra {
                        let y = if down { lo - extra } else { hi + extra };
                        if around
                            && !(base.top - 4..base.top).contains(&y)
                            && !(base.bottom + 1..=base.bottom + 4).contains(&y)
                        {
                            continue;
                        }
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
    if !t.output && crowded(machines) {
        // Avoid exhausting the completion budget on equivalent permutations
        // of a solid wall of west-facing arms: a middle arm may have no
        // place for a pole in range. Try leaving evenly spaced holes first.
        // All sites remain candidates if another route needs one of them.
        let h = base.height();
        let span = 2 * parts.options.supply_distance().clamp(0., f64::from(h)) as i32 + 1;
        let poles = if h > span { (h + span - 1) / span } else { 0 };
        choices.sort_by_key(|l| {
            let first = l.arms[0];
            let rank = match first.pickup {
                West if l.arms.len() == 1 => {
                    let row = first.at.1 - base.top;
                    if (1..=poles).any(|k| row == k * h / (poles + 1)) {
                        3
                    } else {
                        0
                    }
                }
                North | South => 1,
                West => 2,
                East => 4,
            };
            (rank, l.bounds.area(), l.belts.len(), l.arms.len())
        });
    } else {
        choices.sort_by_key(|l| (l.bounds.area(), l.belts.len(), l.arms.len()));
    }
    choices
}

fn crowded(machines: &[Machine<'_>]) -> bool {
    matches!(machines, [m] if m.node.inputs.len() >= 6.max(m.node.footprint.1 as usize))
}

// Adjacent inserters on a single straight belt unload onto the same
// half, regardless of their count. Run the two discharge banks towards
// one another instead. At the east-facing T both feeds side-load, onto
// distinct lanes. Each bank must independently carry its half of the load.
fn opposed_drops<'a>(
    t: Terminal<'a>,
    m: Machine<'a>,
    parts: &Parts<'a>,
    base: Bounds,
) -> Vec<Link<'a>> {
    let rate = t.rate / 2.;
    let Some((name, count)) = parts.hands(1, true, t.item, rate) else {
        return vec![];
    };
    let limit = parts.hand_limit(name, true, count, rate);
    let mut choices = vec![];
    let (w, h) = m.node.footprint;
    if count > w.max(h) {
        return choices;
    }
    let mut add =
        |x: i32, y: i32, arms: Vec<Arm<'a>>, mut belts: Vec<(Point, Direction)>, tunnel| {
            let mut bounds = base;
            for &(p, _) in &belts {
                bounds.include(p);
            }
            for u in x..=base.right + MARGIN {
                belts.push(((u, y), East));
            }
            choices.push(Link {
                terminal: Some(Terminal { y, ..t }),
                direct_filter: None,
                arms,
                belts,
                tunnel,
                spill: None,
                order: vec![],
                bounds,
            });
        };
    for y in base.top + count..=base.bottom - count {
        let x = base.right + 2;
        let mut arms = vec![];
        let mut belts = vec![];
        for (sign, dir) in [(-1, South), (1, North)] {
            for i in 1..=count {
                let row = y + sign * i;
                arms.push(Arm {
                    at: (x - 1, row),
                    pickup: West,
                    name,
                    limit,
                });
                belts.push(((x, row), dir));
            }
        }
        add(x, y, arms, belts, None);
    }
    // Where an entire face is too short for two banks, opposing
    // faces each get a rail. The columns meet outside the machine.
    // With two output belts, use the same two faces for a second T
    // surrounding the east-facing one. Pass under its central outlet.
    let dual = m
        .node
        .outputs
        .iter()
        .any(|(item, rate)| item == t.item && *rate > parts.speed + crate::boundary::EPS);
    let crossing =
        dual && h >= 5 && parts.options.effective_belt_spec().max_underground_span() >= 2;
    if count <= w && (h < 2 * count + 1 || crossing) {
        let x = base.right + if crossing { 3 } else { 1 };
        let mid = base.top + h / 2;
        let y = if crossing { base.top } else { mid };
        let tunnel = crossing.then_some(((x, mid + 1), (x, mid - 1)));
        let mut arms = vec![];
        let mut belts = vec![];
        for (row, dir) in [(base.top - 2, South), (base.bottom + 2, North)] {
            for u in base.right + 1 - count..=base.right {
                arms.push(Arm {
                    at: step((u, row), dir, 1),
                    pickup: dir,
                    name,
                    limit,
                });
                belts.push(((u, row), East));
            }
            for u in base.right + 1..x {
                belts.push(((u, row), East));
            }
            for i in 0..(row - y).abs() {
                let p = step((x, row), dir, i);
                if !crossing || p.1 != mid {
                    belts.push((p, dir));
                }
            }
        }
        add(x, y, arms, belts, tunnel);
    }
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
            let filtered = link.direct_filter.or_else(|| {
                let t = link.terminal?;
                let mixed = self.demand.outputs.len() > 1
                    || self.demand.nodes.iter().any(|n| n.outputs.len() > 1);
                (t.output && mixed).then_some(t.item)
            });
            for arm in &link.arms {
                if filtered.is_some() && !self.parts.ports.can_filter(arm.name) {
                    return None;
                }
                a.grid
                    .place_rect(
                        arm.name,
                        arm.at.0 - b.left,
                        arm.at.1 - b.top,
                        1,
                        1,
                        Some(arm.pickup),
                        |e| {
                            e.override_stack_size = arm.limit;
                            if let Some(key) = filtered {
                                let item = crate::layout::parse_item_signal(key);
                                e.use_filters = Some(true);
                                e.filters = vec![crate::schema::ItemFilter {
                                    index: 1,
                                    name: item.name,
                                    quality: item.quality,
                                }];
                            }
                        },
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
            if *budget == 0
                || *visits == 0
                || !crowded(&self.machines) && link.bounds.area() > self.bound.get()
            {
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
    let count = demand.nodes.iter().map(|n| n.machine_count).sum::<usize>();
    if count > super::MAX_CELL
        || demand
            .nodes
            .iter()
            .any(|n| n.footprint.0 != n.footprint.1 || (count > 1 && n.footprint.0 > 9))
        || demand.outputs.is_empty()
        || demand.outputs.len() > 16
        || demand.fluids.len() > 2
        || count > 1
            && demand
                .inputs
                .iter()
                .any(|(_, r)| *r > parts.speed + crate::boundary::EPS)
    {
        return;
    }
    let mut outputs = vec![];
    for (product, rate) in &demand.outputs {
        let outlets = crate::boundary::minimum(*rate, parts.speed);
        if outlets != 1 && !(count == 1 && outlets == 2) {
            return;
        }
        outputs.extend(std::iter::repeat_n(
            (product.as_str(), rate / outlets as f64, true),
            outlets,
        ));
    }
    // A single physical machine can have several independent pickups
    // for a high-rate ingredient. Allocate exactly the boundary minimum,
    // with one share per belt, before reserving perimeter positions.
    let mut inputs = vec![];
    for (item, rate) in &demand.inputs {
        let n = crate::boundary::minimum(*rate, parts.speed);
        if n == 0 || n > 16 - inputs.len() {
            return;
        }
        inputs.extend(std::iter::repeat_n((item.as_str(), rate / n as f64), n));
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
        let mut pairs: Vec<_> = edges.iter().map(|t| (t.from, t.to)).collect();
        if demand.nodes.iter().any(|node| node.outputs.len() > 1) {
            // The same two machines can exchange several materials.
            // They need distinct hands but only one geometric contact.
            pairs.sort_unstable();
            pairs.dedup();
            let mut patterns = placements::tree_patterns(&sizes, &pairs);
            patterns.extend(placements::bank_patterns(&sizes, &pairs));
            patterns
        } else {
            placements::tree_patterns(&sizes, &pairs)
        }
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
            for (item, rate, output) in outputs
                .iter()
                .copied()
                .chain(inputs.iter().map(|&(item, rate)| (item, rate, false)))
            {
                groups.push(rails(
                    Terminal {
                        item,
                        rate,
                        output,
                        y: 0,
                    },
                    &machines,
                    parts,
                    base,
                ));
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

    // Exercise the geometry contract with synthetic machine dimensions and
    // recipe rates. Neither a specific mod nor a local game is required.
    fn single_machine(width: i32, rates: &[f64], output: f64, options: &crate::LayoutOptions) {
        let (store, ports) = &*DATA;
        let (factory, solve) = scenario("assembling-machine-3", &[("copper-cable", 1.)]);
        let mut d =
            super::super::demand::extract(&factory, &solve, store, ports, &Default::default())
                .unwrap();
        d.inputs = rates
            .iter()
            .enumerate()
            .map(|(i, &r)| (format!("part-{i}"), r))
            .collect();
        d.outputs[0].1 = output;
        d.nodes[0].footprint = (width, width);
        d.nodes[0].inputs.clone_from(&d.inputs);
        d.nodes[0].outputs.clone_from(&d.outputs);
        let parts = Parts {
            options,
            ports,
            speed: options.effective_belt_spec().items_per_sec,
        };
        let area = Cell::new(super::super::MAX_AREA);
        search("perimeter", &d, &parts, store, &area, |result| {
            let c = result.unwrap();
            if c.layout.area() >= area.get() {
                return;
            }
            let audit =
                crate::verify_generated(&c.blueprint, options, &c.plan, &c.layout, store, ports);
            if !audit.passed {
                return;
            }
            let budget = crate::boundary::measure(&c.plan, &c.layout, options);
            assert!(budget.is_minimal(), "{budget:?}");
            area.set(c.layout.area());
        });
        assert!(
            area.get() < super::super::MAX_AREA,
            "no verified layout for {width}×{width}, {rates:?} → {output}/s"
        );
    }

    #[test]
    fn single_machine_uses_both_lanes_and_only_required_connections() {
        let mut options = crate::LayoutOptions::default();
        options.tech_bonuses.inserter_stack_size_bonus = 2;
        options.belt_tier = crate::BeltTier::Blue;
        single_machine(9, &[40., 2.], 40., &options);
        single_machine(9, &[8.], 80., &options);
        single_machine(9, &[50., 1., 1., 1.], 1., &options);
        options.belt_tier = crate::BeltTier::Yellow;
        single_machine(3, &[2.], 12., &options);
    }

    #[test]
    fn small_item_stack_can_exhaust_arm_sites_before_lane_capacity() {
        let mut options = crate::LayoutOptions::default();
        options.tech_bonuses.inserter_stack_size_bonus = 2;
        options.belt_tier = crate::BeltTier::Blue;
        let (store, ports) = &*DATA;
        let (factory, solve) = scenario("assembling-machine-3", &[("copper-cable", 1.)]);
        let mut d =
            super::super::demand::extract(&factory, &solve, store, ports, &Default::default())
                .unwrap();
        let parts = Parts {
            options: &options,
            ports,
            speed: 45.,
        };
        d.nodes[0].footprint = (9, 9);
        d.nodes[0].outputs = vec![("light-armor".into(), 20.)];
        let m = Machine {
            node: &d.nodes[0],
            at: (0, 0),
        };
        let base = Bounds {
            left: 0,
            top: 0,
            right: 8,
            bottom: 8,
        };
        let t = Terminal {
            item: "light-armor",
            rate: 20.,
            output: true,
            y: 0,
        };
        let links = rails(t, &[m], &parts, base);
        assert!(links.iter().any(|link| link.arms.len() == 10
            && link.arms.iter().any(|a| a.pickup == South)
            && link.arms.iter().any(|a| a.pickup == North)));
    }

    #[test]
    fn many_ingredients_share_the_perimeter_with_power() {
        let mut options = crate::LayoutOptions::default();
        options.tech_bonuses.inserter_stack_size_bonus = 2;
        single_machine(3, &[1.; 9], 1., &options);
        single_machine(
            9,
            &[8., 8., 4., 4., 0.4, 0.1, 0.1, 0.1, 0.1, 0.1],
            0.1,
            &options,
        );
    }

    #[test]
    fn secondary_product_goes_direct_while_both_machines_export_stone() {
        let (store, ports) = &*DATA;
        let options = crate::LayoutOptions::default();
        let parts = Parts {
            options: &options,
            ports,
            speed: options.effective_belt_spec().items_per_sec,
        };
        let (factory, solve) = scenario(
            "assembling-machine-3",
            &[("copper-cable", 1.), ("electronic-circuit", 1.)],
        );
        let mut d =
            super::super::demand::extract(&factory, &solve, store, ports, &Default::default())
                .unwrap();
        // Synthetic co-products, with the internal transfer deliberately
        // in output slot two and a shared non-target export.
        d.inputs = vec![("copper-plate".into(), 1.)];
        d.nodes[0].inputs.clone_from(&d.inputs);
        d.nodes[0].outputs = vec![("stone".into(), 0.5), ("copper-cable".into(), 1.)];
        d.nodes[1].inputs = vec![("copper-cable".into(), 1.)];
        d.nodes[1].outputs = vec![("stone".into(), 0.25), ("electronic-circuit".into(), 1.)];
        d.surplus = vec![("stone".into(), 0.75)];
        d.outputs = vec![("stone".into(), 0.75), ("electronic-circuit".into(), 1.)];
        let bound = Cell::new(super::super::MAX_AREA);
        let mut best = None;
        search("coproduct", &d, &parts, store, &bound, |result| {
            let c = result.unwrap();
            if c.layout.area() < bound.get()
                && crate::verify_generated(&c.blueprint, &options, &c.plan, &c.layout, store, ports)
                    .passed
            {
                bound.set(c.layout.area());
                best = Some(c);
            }
        });
        let mut c = best.expect("verified transfer with one shared byproduct rail");
        assert_eq!(c.plan.overflow_items, d.surplus);
        let budget = crate::boundary::measure(&c.plan, &c.layout, &options);
        assert_eq!((budget.input_ports, budget.output_ports), (1, 2));
        let filtered = |name: &str| {
            c.blueprint
                .entities
                .iter()
                .filter(|e| e.use_filters == Some(true) && e.filters[0].name == name)
                .count()
        };
        assert_eq!(filtered("stone"), 2);
        assert_eq!(filtered("electronic-circuit"), 1);
        assert_eq!(filtered("copper-cable"), 1);
        let direct = c
            .blueprint
            .entities
            .iter_mut()
            .find(|e| e.filters.first().is_some_and(|f| f.name == "copper-cable"))
            .unwrap();
        direct.filters[0].quality = Some("rare".into());
        assert!(
            !crate::verify_generated(&c.blueprint, &options, &c.plan, &c.layout, store, ports,)
                .passed
        );

        // Taking a portion without a priority split cannot safely supply
        // this consumer; defer it to the explicit routing search.
        d.nodes[1].inputs[0].1 = 0.5;
        d.outputs.push(("copper-cable".into(), 0.5));
        assert!(dependencies(&d, &parts).is_none());
    }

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
                let item = if output {
                    &a.node.outputs[0].0
                } else {
                    &a.node.inputs[0].0
                };
                let choices = taps(a, item, 1., output, &parts, &[a]);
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
                output: 0,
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
