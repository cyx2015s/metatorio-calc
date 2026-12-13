//! Remove redundant poles only after choosing a complete factory.
//! A removable pole must have backup coverage for every consumer, and
//! all its live neighbours must remain connected without it.
use super::{
    Point,
    coverage::{Coverage, consumers},
    forest, links,
};
use crate::schema::WIRE_CONNECTOR_POLE_COPPER as CU;
use crate::topology::Geometry;
use crate::{
    Blueprint, FluidPortRegistry, GeneratedBlueprint, LayoutOptions, encode_blueprint_string,
    verify_generated,
};
use metatorio_data::store::PrototypeStore;
use std::collections::{HashMap, HashSet, VecDeque};

struct Network {
    contacts: Vec<Vec<(usize, i64)>>,
    loads: Vec<Vec<usize>>,
    demand: Vec<usize>,
    fixed: Vec<bool>,
}

// Stop as soon as all neighbours have been found. In a typical bus
// section most candidates need to explore only two or three hops.
struct Bypass {
    queue: VecDeque<usize>,
    seen: Vec<usize>,
    neighbours: Vec<usize>,
}

impl Bypass {
    fn new(n: usize) -> Self {
        Self {
            queue: VecDeque::new(),
            seen: vec![usize::MAX; n],
            neighbours: vec![usize::MAX; n],
        }
    }
    fn connected(&mut self, g: &Network, active: &[bool], omit: usize) -> bool {
        self.queue.clear();
        self.seen[omit] = omit;
        let mut left = 0;
        for &(v, _) in &g.contacts[omit] {
            if !active[v] {
                continue;
            }
            self.neighbours[v] = omit;
            if self.queue.is_empty() {
                self.seen[v] = omit;
                self.queue.push_back(v);
            } else {
                left += 1;
            }
        }
        if left == 0 {
            return true;
        }
        while let Some(u) = self.queue.pop_front() {
            for &(v, _) in &g.contacts[u] {
                if !active[v] || self.seen[v] == omit {
                    continue;
                }
                self.seen[v] = omit;
                if self.neighbours[v] == omit {
                    left -= 1;
                    if left == 0 {
                        return true;
                    }
                }
                self.queue.push_back(v);
            }
        }
        false
    }
}

impl Network {
    fn thin(&self, weighted: bool) -> (usize, Vec<bool>) {
        let n = self.loads.len();
        let mut todo: Vec<_> = (0..n).filter(|&i| !self.fixed[i]).collect();
        // A rare backup for a consumer is worth retaining. Try a second
        // order with equal weights since one well-placed relay can also
        // replace several coverage poles.
        todo.sort_by_cached_key(|&i| {
            let value: usize = if weighted {
                self.loads[i].iter().map(|&k| 1024 / self.demand[k]).sum()
            } else {
                self.loads[i].len()
            };
            (value, self.contacts[i].len(), i)
        });
        let mut active = vec![true; n];
        let mut count = n;
        let mut supply = self.demand.clone();
        let mut search = Bypass::new(n);
        for i in todo {
            if count <= 1 {
                break;
            }
            if self.loads[i].iter().all(|&k| supply[k] > 1) && search.connected(self, &active, i) {
                active[i] = false;
                count -= 1;
                for &k in &self.loads[i] {
                    supply[k] -= 1;
                }
            }
        }
        (count, active)
    }
}

fn reduce(
    bp: &Blueprint,
    geom: &Geometry,
    ports: &FluidPortRegistry,
    store: &PrototypeStore,
    options: &LayoutOptions,
) -> Option<(Blueprint, usize)> {
    let mut points: Vec<Point> = Vec::new();
    let mut index = HashMap::new();
    let mut fixed = Vec::new();
    for e in bp.entities.iter().filter(|e| e.name == options.pole_name) {
        let (x, y, _, _) = geom.rect(e);
        index.insert(e.entity_number, points.len());
        fixed.push(e.control_behavior.is_some());
        points.push((e.entity_number, x, y));
    }
    if points.len() < 2 {
        return None;
    }
    let mut wires = Vec::new();
    for &wire @ [a, u, b, v] in &bp.wires {
        if u == CU && v == CU && index.contains_key(&a) && index.contains_key(&b) {
            continue;
        }
        wires.push(wire);
        for id in [a, b] {
            if let Some(&i) = index.get(&id) {
                fixed[i] = true;
            }
        }
    }

    let mut network = Network {
        contacts: links(&points, options.pole_wire_reach),
        loads: vec![Vec::new(); points.len()],
        demand: Vec::new(),
        fixed,
    };
    let supply = Coverage::new(&points, options);
    for rect in consumers(&bp.entities, geom, ports, Some(store)) {
        let mut count = 0;
        for i in supply.suppliers(rect) {
            network.loads[i].push(network.demand.len());
            count += 1;
        }
        if count == 0 {
            return None;
        }
        network.demand.push(count);
    }
    let a = network.thin(true);
    let b = network.thin(false);
    let (count, keep) = if b.0 < a.0 { b } else { a };
    if count == points.len() {
        return None;
    }
    let mut removed = HashSet::new();
    points.retain(|&(id, _, _)| {
        let live = keep[index[&id]];
        if !live {
            removed.insert(id);
        }
        live
    });
    wires.extend(forest(&points, options.pole_wire_reach, CU));
    let mut candidate = bp.clone();
    candidate
        .entities
        .retain(|e| !removed.contains(&e.entity_number));
    candidate.wires = wires;
    Some((candidate, count))
}

/// Try the same grid entirely within the footprint of the equipment.
/// Reuse the poles from the outer margin for missing loads and relays.
/// Keep the original if the smaller boundary needs any additional poles.
fn tuck(
    bp: &Blueprint,
    geom: &Geometry,
    ports: &FluidPortRegistry,
    options: &LayoutOptions,
) -> Option<(Blueprint, usize)> {
    let pole = &options.pole_name;
    let (pw, ph) = options.pole_size();
    let (l, t, r, b) = bp
        .entities
        .iter()
        .filter(|e| &e.name != pole)
        .map(|e| {
            let (x, y, w, h) = geom.rect(e);
            (x, y, x + w - 1, y + h - 1)
        })
        .reduce(|(a, b, c, d), (x, y, u, v)| (a.min(x), b.min(y), c.max(u), d.max(v)))?;
    let inside = |(x, y)| l <= x && t <= y && x + pw - 1 <= r && y + ph - 1 <= b;
    let mut points = Vec::new();
    let mut spare = Vec::new();
    let mut outer = HashSet::new();
    let mut ids = HashSet::new();
    for e in bp.entities.iter().filter(|e| &e.name == pole) {
        let (x, y, _, _) = geom.rect(e);
        ids.insert(e.entity_number);
        if inside((x, y)) {
            points.push((e.entity_number, x, y));
        } else {
            if e.control_behavior.is_some() {
                return None;
            }
            spare.push(e);
            outer.insert(e.entity_number);
        }
    }
    if spare.is_empty() {
        return None;
    }
    let mut wires = Vec::new();
    for &w @ [a, u, b, v] in &bp.wires {
        if u == CU && v == CU && ids.contains(&a) && ids.contains(&b) {
            continue;
        }
        if outer.contains(&a) || outer.contains(&b) {
            return None;
        }
        wires.push(w);
    }
    let mut occupied = HashSet::new();
    for e in &bp.entities {
        let (x, y, w, h) = geom.rect(e);
        for tx in x..x + w {
            for ty in y..y + h {
                occupied.insert((tx, ty));
            }
        }
    }
    let clear = |occ: &HashSet<(i32, i32)>, (x, y)| {
        inside((x, y)) && (x..x + pw).all(|i| (y..y + ph).all(|j| !occ.contains(&(i, j))))
    };
    let mut sites = super::missing(&bp.entities, &points, geom, ports, options, |p| {
        !occupied.contains(&p) && p.0 >= l && p.0 <= r && p.1 >= t && p.1 <= b
    });
    let mut replacements = Vec::new();
    loop {
        for (x, y) in sites {
            if !clear(&occupied, (x, y)) {
                return None;
            }
            let mut e = spare.pop()?.clone();
            e.position.x = f64::from(x) + f64::from(pw) / 2.;
            e.position.y = f64::from(y) + f64::from(ph) / 2.;
            for i in x..x + pw {
                for j in y..y + ph {
                    occupied.insert((i, j));
                }
            }
            points.push((e.entity_number, x, y));
            replacements.push(e);
        }
        sites = super::bridge(&points, options.pole_wire_reach, (pw, ph), |p| {
            clear(&occupied, p)
        });
        if sites.is_empty() {
            break;
        }
    }
    let tree = forest(&points, options.pole_wire_reach, CU);
    if tree.len() + 1 != points.len() {
        return None;
    }
    wires.extend(tree);
    let mut result = bp.clone();
    result
        .entities
        .retain(|e| !outer.contains(&e.entity_number));
    result.entities.extend(replacements);
    result.wires = wires;
    Some((result, points.len()))
}

pub(crate) fn optimize(
    generated: &mut GeneratedBlueprint,
    store: &PrototypeStore,
    ports: &FluidPortRegistry,
    options: &LayoutOptions,
) {
    if !generated.verification.passed {
        return;
    }
    let geom = Geometry::new(&generated.plan, options);
    let reduced = reduce(&generated.blueprint, &geom, ports, store, options);
    // Keep the per-panel access aisles and the probes attached outside
    // ports free. Neither is represented by a single equipment rectangle.
    if !options.include_sandbox_io
        && !options.include_port_labels
        && generated.layout_report.line_bounds.is_empty()
    {
        let bp = reduced
            .as_ref()
            .map(|(bp, _)| bp)
            .unwrap_or(&generated.blueprint);
        if let Some((smaller, count)) = tuck(bp, &geom, ports, options)
            && install(generated, smaller, count, store, ports, options)
        {
            return;
        }
    }
    if let Some((bp, count)) = reduced {
        install(generated, bp, count, store, ports, options);
    }
}

fn install(
    generated: &mut GeneratedBlueprint,
    bp: Blueprint,
    count: usize,
    store: &PrototypeStore,
    ports: &FluidPortRegistry,
    options: &LayoutOptions,
) -> bool {
    let geom = Geometry::new(&generated.plan, options);
    let mut report = generated.layout_report.clone();
    report.total_poles = count;
    report.total_entities = bp.entities.len();
    report.total_wires = bp.wires.len();
    let bounds = |region: Option<(i32, i32, i32, i32)>| {
        bp.entities
            .iter()
            .filter_map(|e| {
                let (x, y, w, h) = geom.rect(e);
                let right = x + w - 1;
                let bottom = y + h - 1;
                if let Some((l, t, r, b)) = region
                    && (x < l || y < t || right > r || bottom > b)
                {
                    return None;
                }
                Some((x, y, right, bottom))
            })
            .reduce(|(l, t, r, b), (x, y, u, v)| (l.min(x), t.min(y), r.max(u), b.max(v)))
    };
    if let Some(b) = bounds(None) {
        report.bounding_box = b;
    }
    for region in &mut report.line_bounds {
        if let Some(b) = bounds(Some(*region)) {
            *region = b;
        }
    }
    let verification = verify_generated(&bp, options, &generated.plan, &report, store, ports);
    if !verification.passed {
        return false;
    }
    let Ok(encoded) = encode_blueprint_string(&bp) else {
        return false;
    };
    generated.blueprint = bp;
    generated.verification = verification;
    generated.layout_report = report;
    generated.blueprint_string = encoded;
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn a_required_relay_and_a_signal_endpoint_both_survive() {
        let points = [(2, 0, 0), (3, 5, 0), (4, 10, 0), (5, 10, 3), (6, 11, 3)];
        let net = Network {
            contacts: links(&points, 5.),
            loads: vec![vec![0], vec![], vec![1], vec![1], vec![1]],
            demand: vec![1, 3],
            fixed: vec![false, false, false, false, true],
        };
        for weighted in [true, false] {
            let (n, keep) = net.thin(weighted);
            assert_eq!(n, 4);
            assert_eq!(keep, [true, true, true, false, true]);
        }
    }
}
