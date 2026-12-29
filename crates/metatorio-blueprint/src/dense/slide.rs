//! Compact one axis of a routed, powered factory. Distances here are
//! spare tiles, not costs for changing the production or routing plan.
//! Only the untapped middle of a straight belt or pipe can disappear. All other
//! rectangles translate intact, including machines, arms and splitters.
use super::{Candidate, MAX_AREA};
use crate::schema::Direction;
use crate::topology::{Geometry, Tile, dir, fluid_face, step};
use crate::{FluidPortRegistry, LayoutOptions};
use std::collections::{HashMap, HashSet};

mod electrical;
pub(super) use electrical::lift as lift_poles;
mod spacing;
#[cfg(test)]
mod tests;
use spacing::{DIRECTIONS, Faces, Lines, Slack, Tunnels};

#[derive(Clone, Copy)]
struct Axis {
    vertical: bool,
}

impl Axis {
    fn xy(self, (x, y): Tile) -> Tile {
        if self.vertical { (y, x) } else { (x, y) }
    }

    fn rect(self, (x, y, w, h): (i32, i32, i32, i32)) -> Rect {
        let (x, y) = self.xy((x, y));
        let (w, h) = self.xy((w, h));
        Rect { x, y, w, h }
    }
}

#[derive(Clone, Copy)]
struct Rect {
    x: i32,
    y: i32,
    w: i32,
    h: i32,
}

impl Rect {
    fn cells(self) -> impl Iterator<Item = Tile> {
        (self.y..self.y + self.h).flat_map(move |y| (self.x..self.x + self.w).map(move |x| (x, y)))
    }
    fn end(self) -> i32 {
        self.x + self.w
    }
    fn center2(self) -> i32 {
        2 * self.x + self.w
    }
}

fn preserve_fields(g: &mut Slack, rects: &[Rect], towers: &[(usize, i32)], machines: &[usize]) {
    for &(i, r) in towers {
        let a = rects[i];
        for &j in machines {
            let b = rects[j];
            if a.y + a.h + r <= b.y || b.y + b.h + r <= a.y {
                continue;
            }
            if a.end() + r <= b.x {
                g.limit(i, j, b.x - a.end() - r);
            } else if b.end() + r <= a.x {
                g.limit(j, i, a.x - b.end() - r);
            } else {
                g.limit(j, i, a.end() + r - b.x - 1);
                g.limit(i, j, b.end() + r - a.x - 1);
            }
        }
    }
}

fn pin_ports(
    g: &mut Slack,
    open: &mut [bool],
    body: &Lines,
    c: &Candidate,
    axis: Axis,
) -> Option<Vec<usize>> {
    let ports = c.layout.item_ports.iter().chain(&c.layout.fluid_ports);
    let mut owners = Vec::new();
    let mut access = Lines::default();
    for p in ports {
        let i = body.at(axis.xy(p.tile()))?;
        owners.push(i);
        open[i] = false;
        for d in 1..=3 {
            let point = axis.xy(step(p.tile(), p.side, d));
            body.pin(g, i, point);
            access.add(point, i);
        }
    }
    access.sort();
    for row in access.0.values() {
        for pair in row.windows(2) {
            let (x, i) = pair[0];
            let (y, j) = pair[1];
            // Keep neighbouring feeds apart, including the sandbox loaders.
            g.limit(i, j, (y - x - 3).max(0));
        }
    }
    Some(owners)
}

fn protect_wiring(c: &Candidate, g: &mut Slack, open: &mut [bool], rects: &[Rect]) -> Option<()> {
    let ids: HashMap<_, _> = c
        .blueprint
        .entities
        .iter()
        .enumerate()
        .map(|(i, e)| (e.entity_number, i))
        .collect();
    for &[a, _, b, _] in &c.blueprint.wires {
        let (&i, &j) = (ids.get(&a)?, ids.get(&b)?);
        open[i] = false;
        open[j] = false;
        let dx = rects[j].center2() - rects[i].center2();
        // Either end may pass the other, but the wire may not lengthen.
        g.limit(i, j, dx.max(0));
        g.limit(j, i, (-dx).max(0));
    }
    for m in &c.layout.mixed_loops {
        for t in &m.tiles {
            open[*ids.get(t)?] = false;
        }
    }
    Some(())
}

struct Move {
    delta: Vec<i32>,
    remove: Vec<bool>,
    rects: Vec<Rect>,
    owners: Vec<usize>,
    machines: Vec<usize>,
}

fn solve(
    c: &Candidate,
    opts: &LayoutOptions,
    ports: &FluidPortRegistry,
    axis: Axis,
) -> Option<Move> {
    use crate::belt_routing::BeltPort;
    let es = &c.blueprint.entities;
    if es.len() > MAX_AREA as usize || c.layout.area() > MAX_AREA {
        return None;
    }
    let geom = Geometry::new(&c.plan, opts);
    let shapes: Vec<_> = es.iter().map(|e| geom.rect(e)).collect();
    let rects: Vec<_> = shapes.iter().map(|&r| axis.rect(r)).collect();
    let spec = opts.effective_belt_spec();
    let mut body = Lines::default();
    let mut belts = Faces::default();
    let mut pipes = Faces::default();
    let mut belt_pairs = Tunnels::default();
    let mut pipe_pairs = Tunnels::default();
    let branches: HashSet<_> = c.plan.branches.iter().map(|b| b.machine.as_str()).collect();
    let fields: HashMap<_, _> = c
        .plan
        .branches
        .iter()
        .filter_map(|b| {
            let field = b.beacon.as_ref()?;
            Some((
                (field.beacon.as_str(), field.quality.as_str()),
                field.geometry?.radius,
            ))
        })
        .collect();
    let mut machines = vec![];
    let mut towers = vec![];
    let mut poles = vec![];
    let mut loads = vec![];
    let mut open = vec![false; es.len()];
    for (i, e) in es.iter().enumerate() {
        let r = rects[i];
        let name = e.name.as_str();
        for pos in r.cells() {
            body.add(pos, i);
        }
        let (dx, dy) = axis.xy(dir(e).delta());
        let along = dx != 0;
        let sign = dx + dy;
        if let Some(kind) = BeltPort::from_entity(e, &spec) {
            belts.register(r, i, |d| BeltPort::Surface.connects_to(d, kind, dir(e)));
            if matches!(
                kind,
                BeltPort::UndergroundInput | BeltPort::UndergroundOutput
            ) {
                let ray = if c.layout.underground_terminals.contains(&e.entity_number) {
                    0
                } else if kind == BeltPort::UndergroundInput {
                    sign
                } else {
                    -sign
                };
                belt_pairs.add(along, (r.x, r.y), i, ray);
            }
            open[i] = along && name == spec.belt_name && e.control_behavior.is_none();
            continue;
        }
        if ports.pipes.contains(name) {
            pipes.register(r, i, |d| fluid_face(ports, e, d.opposite()).is_some());
            open[i] = ports.pipes.is_pipe(name) && e.control_behavior.is_none();
            if ports.pipes.is_underground(name) {
                pipe_pairs.add(along, (r.x, r.y), i, -sign);
            }
        }
        if name == opts.pole_name {
            poles.push(i);
        } else if branches.contains(name) {
            machines.push(i);
            if super::power::machine_load(ports, name) {
                loads.push(i);
            }
        } else if let Some(&radius) = fields.get(&(name, e.quality.as_deref().unwrap_or("normal")))
        {
            towers.push((i, radius));
            loads.push(i);
        } else if ports.inserter_reach(name).is_some()
            || crate::verify::requires_electricity(name, None, ports)
        {
            loads.push(i);
        }
    }
    body.sort();
    belts.sort();
    pipes.sort();
    let mut g = Slack::new(es.len());
    let owners = pin_ports(&mut g, &mut open, &body, c, axis)?;
    protect_wiring(c, &mut g, &mut open, &rects)?;
    if machines.len().saturating_mul(towers.len()) > 8_000_000 {
        return None;
    }
    preserve_fields(&mut g, &rects, &towers, &machines);
    if !poles.is_empty() {
        electrical::constrain(&mut g, &rects, &poles, &loads, axis, opts)?;
    }
    if spec.max_underground_span() > 256 || ports.underground_pipe_span() > 256 {
        return None;
    }
    belt_pairs.protect(&mut g, spec.max_underground_span());
    pipe_pairs.protect(&mut g, ports.underground_pipe_span());
    for (i, e) in es.iter().enumerate() {
        let r = rects[i];
        let (x, y, w, h) = shapes[i];
        let d = dir(e);
        if let Some(kind) = BeltPort::from_entity(e, &spec) {
            if kind == BeltPort::UndergroundInput {
                continue;
            }
            let (dx, dy) = axis.xy(d.delta());
            // The neighbours can be a splitter, a tunnel mouth or even
            // the next bend. Removing a straight step does not change
            // the side from which the successor receives the belt.
            let targets = belts.get(d);
            if open[i] {
                open[i] = body.at((r.x - dx, r.y)).is_some_and(|j| {
                    dir(&es[j]) == d
                        && BeltPort::from_entity(&es[j], &spec)
                            .is_some_and(|prev| prev.connects_to(d, kind, d))
                }) && targets.at((r.x + dx, r.y)).is_some();
            }
            for (u, v) in r.cells() {
                let p = (u + dx, v + dy);
                if dx != 0
                    && let Some(j) = targets.at(p)
                {
                    // Do not open a gap. Surface order below limits how
                    // much this step can shrink, independent of travel.
                    if dx > 0 {
                        g.limit(j, i, 0);
                    } else {
                        g.limit(i, j, 0);
                    }
                } else if let Some(j) = targets.pin(&mut g, i, p) {
                    open[j] = false;
                }
            }
            continue;
        }
        if let Some(reach) = ports.inserter_reach(&e.name) {
            for t in [-reach, reach] {
                let j = body.at(axis.xy(step((x, y), d, t)))?;
                g.link(i, j);
                open[j] = false;
            }
        }
        if let Some(tile) = ports.direct_drop_tile(&e.name, (e.position.x, e.position.y), d)
            && let Some(j) = body.pin(&mut g, i, axis.xy(tile))
        {
            open[j] = false;
        }
        if ports.pipes.contains(&e.name) {
            let mut straight = 0;
            for face in DIRECTIONS {
                if fluid_face(ports, e, face).is_none() {
                    continue;
                }
                let (dx, dy) = axis.xy(face.delta());
                let row = pipes.get(face);
                for (u, v) in r.cells() {
                    let p = (u + dx, v + dy);
                    if dx != 0
                        && let Some(j) = row.at(p)
                    {
                        if i != j {
                            straight += 1;
                        }
                        if dx > 0 {
                            g.limit(j, i, 0);
                        } else {
                            g.limit(i, j, 0);
                        }
                    } else if dx == 0
                        && row.at(p).is_none()
                        && ports.pipes.is_pipe(&e.name)
                        && [-1, 1].into_iter().all(|k| {
                            body.at((u + k, v))
                                .is_some_and(|j| ports.pipes.is_pipe(&es[j].name))
                        })
                    {
                        // The two ends already protect the whole continuous
                        // pipe run from side connections. An interior tile
                        // can disappear right up to a pinned tee.
                        continue;
                    } else if let Some(j) = row.pin(&mut g, i, p) {
                        open[i] = false;
                        open[j] = false;
                    }
                }
            }
            open[i] &= straight == 2;
        }
        for port in ports.ports_for(&e.name) {
            let (tile, face) = crate::fluid_ports::external_pipe_tile_mirrored(
                x,
                y,
                w,
                h,
                d,
                e.mirror == Some(true),
                port,
            );
            if let Some(j) = pipes.get(face).pin(&mut g, i, axis.xy(tile)) {
                open[j] = false;
            }
        }
    }

    // A deletable tile can coincide with its immediate right neighbour.
    // That neighbour may do the same, ending at an undeletable contact.
    let mut next = vec![None; es.len()];
    for row in body.0.values() {
        for pair in row.windows(2) {
            let (x, i) = pair[0];
            let (y, j) = pair[1];
            if i == j {
                continue;
            }
            if x >= y {
                return None;
            }
            g.limit(i, j, y - x - 1 + i32::from(open[i]));
            if open[i] {
                next[i] = Some(j);
            }
        }
    }
    let delta = g.solve(&rects)?;
    let remove = next
        .iter()
        .enumerate()
        .map(|(i, n)| n.is_some_and(|j| delta[j] > delta[i]))
        .collect();
    Some(Move {
        delta,
        remove,
        rects,
        owners,
        machines,
    })
}

fn apply(c: &Candidate, axis: Axis, mv: Move) -> Option<Candidate> {
    let mut out = c.clone();
    let Move {
        delta,
        remove,
        rects,
        owners,
        machines,
    } = mv;
    let mut start = i32::MAX;
    let mut end = i32::MIN;
    let mut index = 0;
    out.blueprint.entities.retain_mut(|e| {
        let i = index;
        index += 1;
        if remove[i] {
            return false;
        }
        let (dx, dy) = axis.xy((delta[i], 0));
        e.position.x -= f64::from(dx);
        e.position.y -= f64::from(dy);
        start = start.min(rects[i].x - delta[i]);
        end = end.max(rects[i].end() - delta[i] - 1);
        true
    });
    // Factorio wire, gate and machine references use stable entity IDs.
    // As for a pole replacing a belt, deleted IDs are never reassigned.
    let l = &mut out.layout;
    l.total_entities = out.blueprint.entities.len();
    let b = &mut l.bounding_box;
    if axis.vertical {
        (b.1, b.3) = (start, end);
    } else {
        (b.0, b.2) = (start, end);
    }
    for (port, i) in l
        .item_ports
        .iter_mut()
        .chain(&mut l.fluid_ports)
        .zip(owners)
    {
        let (dx, dy) = axis.xy((delta[i], 0));
        port.x -= dx;
        port.y -= dy;
    }
    let es = &c.blueprint.entities;
    for row in &mut l.branch_layouts {
        let mut lo = i32::MAX;
        let mut hi = i32::MIN;
        for &i in &machines {
            let e = &es[i];
            if e.name == row.machine && row.contains_machine(e.position.x, e.position.y) {
                lo = lo.min(rects[i].x - delta[i]);
                hi = hi.max(rects[i].end() - delta[i] - 1);
            }
        }
        if lo > hi {
            return None;
        }
        if axis.vertical {
            row.machine_rows = Some((lo, hi));
        } else {
            (row.x_start, row.x_end) = (lo, hi);
        }
    }
    (l.area() < c.layout.area()).then_some(out)
}

fn contract(
    c: &Candidate,
    opts: &LayoutOptions,
    ports: &FluidPortRegistry,
    first: bool,
) -> Option<Candidate> {
    let mut current = None;
    for (k, vertical) in [first, !first, first].into_iter().enumerate() {
        let axis = Axis { vertical };
        let base = current.as_ref().unwrap_or(c);
        if let Some(q) = solve(base, opts, ports, axis).and_then(|mv| apply(base, axis, mv)) {
            current = Some(q);
        } else if k > 0 {
            break;
        }
    }
    current
}

pub(super) fn compact(
    c: &Candidate,
    opts: &LayoutOptions,
    store: &metatorio_data::store::PrototypeStore,
    ports: &FluidPortRegistry,
) -> Option<(Candidate, crate::VerificationReport)> {
    for q in placements(c, opts, ports) {
        let v = crate::verify_generated(&q.blueprint, opts, &q.plan, &q.layout, store, ports);
        if v.routing_passed() {
            return Some((q, v));
        }
    }
    None
}

// The stock controller uses the same placements, attaching its local
// windows *after* contraction so their wires cannot freeze spare tiles.
pub(super) fn placements(
    c: &Candidate,
    opts: &LayoutOptions,
    ports: &FluidPortRegistry,
) -> Vec<Candidate> {
    // In a perishable catalyst loop, transit time and on-belt stock
    // affect which receiver gets the next seed. Even shortening a feed
    // *upstream* of the loop can change that phase. Preserve the whole
    // routed schedule until the new delays can be certified as well.
    if !c.layout.segmented_inputs.is_empty()
        || c.plan.branches.iter().any(|b| {
            b.catalyst_items
                .iter()
                .any(|k| ports.spoil_ticks(k).is_some())
        })
    {
        return Vec::new();
    }
    let (width, height) = c.layout.dimensions();
    let first = height > width;
    let mut candidates = Vec::new();
    if let Some(q) = contract(c, opts, ports, first) {
        candidates.push(q);
    }
    if let Some(lifted) = electrical::lift(c, opts) {
        let mut shapes = Vec::new();
        for start in [first, !first] {
            if let Some(q) = contract(&lifted, opts, ports, start) {
                shapes.push(q);
            }
        }
        shapes.sort_by_key(|q| q.layout.compact_score());
        for mut q in shapes {
            if q.layout.area() >= candidates.first().unwrap_or(c).layout.area() {
                break;
            }
            if electrical::repower(&mut q, opts, ports).is_some() {
                let (w, h) = q.layout.dimensions();
                if w <= width && h <= height && q.layout.area() < c.layout.area() {
                    candidates.push(q);
                    break;
                }
            }
        }
    }
    candidates.sort_by_key(|q| q.layout.compact_score());
    candidates
}
