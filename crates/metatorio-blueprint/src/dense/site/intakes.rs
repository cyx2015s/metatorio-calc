//! Search from each existing mouth towards its selected edge. The search
//! graph points in the intake direction. For an output, reverse the actual
//! steps after finding the path, including both ends of every tunnel.
use super::*;
use crate::{BeltSpec, belt_routing::BeltPort};
use std::{cmp::Reverse, collections::BinaryHeap};

fn index(d: Direction) -> usize {
    d.as_u8() as usize / 4
}
fn bit(d: Direction) -> u8 {
    1 << index(d)
}
fn axis(d: Direction) -> u8 {
    1 << (index(d) % 2)
}

#[derive(Default, Clone, Copy)]
struct Cell {
    occupied: bool,
    reserved: bool,
    discharge: bool,
    wet: u8,
    tunnels: [u8; 2],
    fluid_pin: bool,
}

struct Board {
    bounds: Bounds,
    base: Bounds,
    width: usize,
    cells: Vec<Cell>,
    spans: [i32; 2],
}

#[derive(Clone, Copy)]
struct Step {
    at: Tile,
    direction: Direction,
    // Zero is a surface tile. Nonzero is the distance to the other mouth.
    span: i32,
}

impl Board {
    fn id(&self, p: Tile) -> usize {
        (p.1 - self.bounds.1) as usize * self.width + (p.0 - self.bounds.0) as usize
    }
    fn cell(&self, p: Tile) -> &Cell {
        &self.cells[self.id(p)]
    }
    fn change(&mut self, p: Tile, f: impl FnOnce(&mut Cell)) {
        if self.bounds.contains(p) {
            let i = self.id(p);
            f(&mut self.cells[i]);
        }
    }
    fn pin(&mut self, p: Tile) {
        self.change(p, |c| c.fluid_pin = true);
        for d in DIRECTIONS {
            self.change(advance(p, d, 1), |c| c.fluid_pin = true);
        }
    }
    fn opening(&mut self, p: Tile, d: Direction) {
        self.change(advance(p, d, 1), |c| c.wet |= bit(d.opposite()));
    }
    fn tunnel(&mut self, p: Tile, d: Direction, fluid: bool, span: i32) {
        for i in 0..=span {
            self.change(advance(p, d, i), |c| c.tunnels[fluid as usize] |= axis(d));
        }
    }
    fn new(
        c: &Candidate,
        opts: &LayoutOptions,
        ports: &FluidPortRegistry,
        bounds: Bounds,
        edges: Edges,
        spec: &BeltSpec,
    ) -> Self {
        let mut b = Self {
            bounds,
            base: Bounds::of(&c.layout),
            width: bounds.rect().2 as usize,
            cells: vec![Cell::default(); bounds.area() as usize],
            spans: [spec.max_underground_span(), ports.underground_pipe_span()],
        };
        let geom = Geometry::new(&c.plan, opts);
        let mut mouths = std::collections::HashSet::new();
        let mut rays = vec![];
        for e in &c.blueprint.entities {
            let d = dir(e);
            let r = geom.rect(e);
            let kind = BeltPort::from_entity(e, spec);
            let machine = ports.crafting_entity(&e.name).is_some();
            for p in cells(r) {
                b.change(p, |c| c.occupied = true);
                if let Some(t) = kind {
                    if t != BeltPort::UndergroundInput {
                        b.change(advance(p, d, 1), |c| c.discharge = true);
                    }
                    if matches!(t, BeltPort::UndergroundInput | BeltPort::UndergroundOutput) {
                        mouths.insert((p, false, d));
                        if t == BeltPort::UndergroundInput {
                            rays.push((p, d, false, d));
                        }
                    }
                }
                if ports.pipes.is_underground(&e.name) {
                    b.opening(p, d);
                    mouths.insert((p, true, d));
                    rays.push((p, d.opposite(), true, d.opposite()));
                } else if machine || ports.pipes.contains(&e.name) {
                    for face in DIRECTIONS {
                        b.opening(p, face);
                    }
                }
            }
        }
        for (p, d, fluid, mate) in rays {
            let length = b.spans[fluid as usize];
            let span = (1..=length)
                .find(|&k| mouths.contains(&(advance(p, d, k), fluid, mate)))
                .unwrap_or(length);
            b.tunnel(p, d, fluid, span);
        }
        for (fluid, list) in [(false, &c.layout.item_ports), (true, &c.layout.fluid_ports)] {
            for p in list {
                let at = p.tile();
                let fixed = edges
                    .goal(p, fluid)
                    .is_none_or(|edge| bounds.aligned(p, edge));
                if fixed && fluid {
                    b.pin(at);
                    // No new exposed pipe may touch an outside supply or drain.
                    for d in DIRECTIONS {
                        b.opening(advance(at, p.side, 1), d);
                    }
                }
                let n = if fixed {
                    bounds.distance(at, p.side).max(3)
                } else {
                    1
                };
                for k in 1..=n {
                    b.change(advance(at, p.side, k), |q| q.reserved = true);
                }
            }
        }
        b
    }

    fn free(&self, p: Tile, fluid: bool) -> bool {
        if !self.bounds.contains(p) {
            return false;
        }
        let c = self.cell(p);
        !c.occupied && !c.reserved && (fluid || !c.discharge)
    }

    fn penalty(&self, p: Tile) -> u32 {
        // The outer margin is a search domain. Prefer interior crossings
        // and reuse an already occupied strip before growing the factory.
        let cost = self.base.add((p.0, p.1, 1, 1)).area() - self.base.area();
        cost.min(2_000) as u32
    }

    fn find(
        &self,
        first: Tile,
        travel: Direction,
        fluid: bool,
        edge: Direction,
    ) -> Option<Vec<Step>> {
        if !self.free(first, fluid) {
            return None;
        }
        let id = |p, d| self.id(p) * 4 + index(d);
        let start = id(first, travel);
        let mut cost = vec![u32::MAX; self.cells.len() * 4];
        let mut parent = vec![usize::MAX; cost.len()];
        let mut queue = BinaryHeap::new();
        cost[start] = 0;
        queue.push(Reverse((0u32, 0u32, start)));
        let decode = |k: usize| {
            (
                (
                    (k / 4 % self.width) as i32 + self.bounds.0,
                    (k / 4 / self.width) as i32 + self.bounds.1,
                ),
                DIRECTIONS[k % 4],
            )
        };
        let goal = loop {
            let Reverse((_, g, i)) = queue.pop()?;
            if g != cost[i] {
                continue;
            }
            let (p, d) = decode(i);
            let cell = self.cell(p);
            let surface = !fluid || cell.wet == 0 || (p == first && cell.wet & !bit(travel) == 0);
            if surface
                && d == edge.opposite()
                && self.bounds.distance(p, edge) == 0
                && !(fluid && cell.fluid_pin)
            {
                break i;
            }
            let mut offer = |q: Tile, dir: Direction, value: u32| {
                if !self.free(q, fluid) {
                    return;
                }
                let k = id(q, dir);
                let next = g.saturating_add(value).saturating_add(self.penalty(q));
                if next < cost[k] {
                    cost[k] = next;
                    parent[k] = i;
                    let lower = self.bounds.distance(q, edge) as u32 * 4;
                    queue.push(Reverse((next.saturating_add(lower), next, k)));
                }
            };
            if surface {
                for a in DIRECTIONS {
                    if a != d.opposite() {
                        offer(advance(p, a, -1), a, 10 + u32::from(a != d) * 3);
                    }
                }
            }
            let kind = fluid as usize;
            if cell.tunnels[kind] & axis(d) != 0 || fluid && p != first && cell.wet & bit(d) != 0 {
                continue;
            }
            for len in 1..=self.spans[kind] {
                let q = advance(p, d, -len);
                if !self.bounds.contains(q) || self.cell(q).tunnels[kind] & axis(d) != 0 {
                    break;
                }
                if !self.free(q, fluid) || fluid && self.cell(q).wet & bit(d.opposite()) != 0 {
                    continue;
                }
                // Enter straight. A bend into an underground belt can
                // collapse a full feed onto one side of its output.
                offer(
                    advance(q, d, -1),
                    d,
                    (4 * len as u32 + 26).saturating_add(self.penalty(q)),
                );
            }
        };
        let mut path = vec![];
        let mut k = goal;
        let mut prev = None;
        loop {
            let (at, direction) = decode(k);
            let span = prev.map_or(0, |(x, y): Tile| (at.0 - x).abs() + (at.1 - y).abs() - 1);
            path.push(Step {
                at,
                direction,
                span,
            });
            if k == start {
                break;
            }
            prev = Some(at);
            k = parent[k];
        }
        Some(path)
    }

    fn draw(
        &mut self,
        steps: &[Step],
        fluid: bool,
        spec: &BeltSpec,
        pipes: &crate::PipeFamily,
        bp: &mut Blueprint,
        serial: &mut u32,
    ) -> Option<()> {
        for &Step {
            at,
            direction: d,
            span,
        } in steps
        {
            let buried = span != 0;
            let name = match (fluid, buried) {
                (false, false) => spec.belt_name.as_str(),
                (false, true) => spec.underground_name.as_str(),
                (true, false) => pipes.pipe_name()?,
                (true, true) => pipes.underground_pipe_name()?,
            };
            if buried {
                if (0..=span)
                    .any(|i| self.cell(advance(at, d, -i)).tunnels[fluid as usize] & axis(d) != 0)
                {
                    return None;
                }
                self.tunnel(at, d.opposite(), fluid, span);
            }
            for end in 0..=usize::from(buried) {
                let p = advance(at, d, -span * end as i32);
                if !self.free(p, fluid) {
                    return None;
                }
                self.change(p, |c| c.occupied = true);
                let mut e = BlueprintEntity::new(*serial, name, p.0 as f64 + 0.5, p.1 as f64 + 0.5);
                *serial += 1;
                if fluid {
                    if buried {
                        let face = if end == 0 { d } else { d.opposite() };
                        self.opening(p, face);
                        e.direction = Some(face.as_u8());
                    } else {
                        for face in DIRECTIONS {
                            self.opening(p, face);
                        }
                    }
                } else {
                    e.direction = Some(d.as_u8());
                    if buried {
                        e.io_type = Some(if end == 0 { "output" } else { "input" }.into());
                    }
                }
                bp.entities.push(e);
                self.base = self.base.add((p.0, p.1, 1, 1));
            }
        }
        if fluid {
            self.pin(steps.first()?.at);
        }
        Some(())
    }
}

pub(super) fn route(
    c: &Candidate,
    opts: &LayoutOptions,
    ports: &FluidPortRegistry,
    edges: Edges,
    depth: i32,
    order: u8,
) -> Option<Candidate> {
    let base = Bounds::of(&c.layout);
    let mut bounds = edges.expand(base, depth);
    let n = edges.requests(&c.layout).count() as i32;
    let pad = n.min(128) * 2 + 4;
    for d in DIRECTIONS {
        if !edges.contains(d) {
            bounds = bounds.expand(d, pad);
        }
    }
    if bounds.area() > MAX_AREA * 2 {
        return None;
    }
    let spec = opts.effective_belt_spec();
    let mut board = Board::new(c, opts, ports, bounds, edges, &spec);
    let mut next = c.clone();
    let mut serial = next_id(&next.blueprint);
    let mut todo = vec![];
    for (fluid, list) in [
        (false, &mut next.layout.item_ports),
        (true, &mut next.layout.fluid_ports),
    ] {
        for p in list {
            if let Some(edge) = edges.goal(p, fluid)
                && !bounds.aligned(p, edge)
            {
                todo.push((p, fluid, edge));
            }
        }
    }
    todo.sort_by_key(|(p, fluid, edge)| {
        let dist = bounds.distance(p.tile(), *edge);
        let corner = if matches!(edge, North | South) {
            (p.x - base.0).min(base.2 - p.x)
        } else {
            (p.y - base.1).min(base.3 - p.y)
        };
        match order {
            1 => (!fluid, -dist, -corner),
            2 => (*fluid, dist, corner),
            3 => (*fluid, -dist, corner),
            _ => (!fluid, dist, corner),
        }
    });
    for (p, fluid, edge) in todo {
        let first = advance(p.tile(), p.side, 1);
        board.change(first, |c| {
            c.reserved = false;
            if p.output {
                // This is the intended continuation of the old outlet.
                c.discharge = false;
            }
        });
        let mut path = board.find(first, p.side.opposite(), fluid, edge)?;
        if p.output {
            // Each search step points to its predecessor. Replace that
            // direction with the next tile towards the external consumer.
            let mut travel = edge;
            for step in &mut path {
                let incoming = step.direction.opposite();
                if step.span != 0 {
                    if travel != incoming {
                        return None;
                    }
                    step.at = advance(step.at, incoming, step.span);
                }
                step.direction = travel;
                travel = incoming;
            }
        }
        board.draw(
            &path,
            fluid,
            &spec,
            &ports.pipes,
            &mut next.blueprint,
            &mut serial,
        )?;
        if fluid {
            next.layout
                .fluid_intake_anchors
                .insert(p.resource.clone(), p.tile());
        }
        (p.x, p.y) = path[0].at;
        p.side = edge;
    }
    if !board.base.fits(opts) {
        return None;
    }
    board.base.set(&mut next);
    Some(next)
}
