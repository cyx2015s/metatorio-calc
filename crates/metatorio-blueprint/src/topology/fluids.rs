//! Check actual fluid networks independently of routing decisions. A pump is a
//! one-way edge. Crafting machines have separate fluid boxes, not a common
//! node connecting all ingredients to all products.
use super::{Geometry, Graph, Port, Tile, fluid_face};
use crate::{
    Blueprint, BusPlan, FluidPortKind, FluidPortRegistry, LayoutReport, schema::Direction,
};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

#[derive(Default)]
struct Terminals {
    sources: Vec<(Port, String, f64)>,
    sinks: Vec<(Port, String, f64)>,
}

type Links = HashMap<Port, Vec<Port>>;

fn reachable(start: &[(Port, String, f64)], graph: &Links) -> HashSet<Port> {
    let mut stack: Vec<_> = start.iter().map(|(p, ..)| *p).collect();
    let mut seen = HashSet::new();
    while let Some(node) = stack.pop() {
        if seen.insert(node) {
            stack.extend(graph.get(&node).into_iter().flatten().copied());
        }
    }
    seen
}

pub(super) fn verify(
    bp: &Blueprint,
    geometry: &Geometry,
    pipes: &Graph,
    generated: Option<(&BusPlan, &LayoutReport)>,
    ports: &FluidPortRegistry,
    machines: &super::machines::Machines<'_>,
) -> Vec<String> {
    let mut errors = Vec::new();
    let mut terminals: BTreeMap<&str, Terminals> = BTreeMap::new();
    let mut at = HashMap::<Tile, _>::new();
    let mut forward = Links::new();
    let mut backward = Links::new();
    let mut paired = HashSet::new();
    // An underground pipe passes fluid between its two ends. Multiple
    // inlets of a crafter feed one storage but cannot bridge pipelines.
    let mut canonical = HashMap::new();
    let mut storages = HashMap::new();
    let mut connections = Links::new();
    let mut pumps = Vec::new();
    for e in &bp.entities {
        let id = e.entity_number;
        let (x, y, w, h) = geometry.rect(e);
        if matches!(e.name.as_str(), "pipe" | "pipe-to-ground" | "pump") {
            for tx in x..x + w {
                for ty in y..y + h {
                    at.insert((tx, ty), e);
                }
            }
            if e.name == "pump" {
                pumps.push((Port(id, 3), Port(id, 2)));
            } else if e.name == "pipe-to-ground" {
                canonical.insert(Port(id, 4), Port(id, 1));
            }
            continue;
        }
        let Some(branch) = machines.get(&id) else {
            continue;
        };
        for (inputs, list) in [(true, &branch.fluid_inputs), (false, &branch.fluid_outputs)] {
            for (i, (fluid, rate)) in list.iter().enumerate() {
                if *rate <= 1e-9 {
                    continue;
                }
                let kind = if inputs {
                    FluidPortKind::Input
                } else {
                    FluidPortKind::Output
                };
                let selected = ports.recipe_ports(&e.name, &branch.recipe, fluid, kind, i);
                let label = if inputs { "入口" } else { "出口" };
                let Some(&index) = selected.first() else {
                    errors.push(format!(
                        "{} #{id} ({x},{y}) 缺少 {fluid} {label}",
                        branch.recipe
                    ));
                    continue;
                };
                let port = Port(id, 16 + index as u16);
                for physical in selected {
                    if storages
                        .insert(Port(id, 16 + physical as u16), port)
                        .is_some()
                    {
                        errors.push(format!(
                            "{} #{id} 的流体接口 {} 重复分配",
                            branch.recipe,
                            physical + 1
                        ));
                    }
                }
                let origin = format!("{} #{id} ({x},{y}) {label} {}", branch.recipe, index + 1);
                let group = terminals.entry(fluid).or_default();
                let rate = *rate / branch.machine_count.max(1) as f64;
                if inputs {
                    group.sinks.push((port, origin, rate));
                } else {
                    group.sources.push((port, origin, rate));
                }
            }
        }
    }
    for &(a, b) in &pipes.edges {
        if a.1 == 4 && b.1 == 4 {
            paired.insert(a.0);
        }
        let a = *canonical.get(&a).unwrap_or(&a);
        let b = *canonical.get(&b).unwrap_or(&b);
        if a.1 >= 16 || b.1 >= 16 {
            // Physical machine edges are stored in both directions. Ignore
            // unassigned prototype boxes, e.g. unused basic refinery ports.
            if let Some(&storage) = storages.get(&a) {
                connections.entry(storage).or_default().push(b);
            }
            continue;
        }
        forward.entry(a).or_default().push(b);
        backward.entry(b).or_default().push(a);
    }
    for e in &bp.entities {
        if e.name == "pipe-to-ground" && !paired.contains(&e.entity_number) {
            errors.push(format!(
                "地下管 #{} ({},{}) 未配对",
                e.entity_number, e.position.x, e.position.y
            ));
        }
    }
    if let Some((plan, layout)) = generated {
        let mut sources = BTreeMap::new();
        let mut sinks = BTreeMap::new();
        for (name, rate) in &plan.external_fluids {
            *sources.entry(name.as_str()).or_insert(0.) += rate;
        }
        for (name, rate) in plan
            .overflow_fluids
            .iter()
            .chain(&plan.terrain_demand_fluids)
        {
            *sinks.entry(name.as_str()).or_insert(0.) += rate;
        }
        for (key, rate) in &plan.target_outputs {
            if let Some(name) = key.strip_prefix("fluid:") {
                *sinks.entry(name).or_insert(0.) += rate;
            }
        }
        for (input, names) in [(true, sources), (false, sinks)] {
            for (name, rate) in names {
                if rate <= 1e-6 {
                    continue;
                }
                let label = if input {
                    "总线入口"
                } else {
                    "总线出口"
                };
                let lanes: Vec<_> = layout
                    .bus_fluid_lanes
                    .iter()
                    .filter(|l| l.fluid == name)
                    .collect();
                if lanes.is_empty() {
                    errors.push(format!("缺少 {name} {label}"));
                    continue;
                }
                // A composed plan only splits wholly external fluids.
                // Each physically isolated supply must cover its own line,
                // and the sum must match the original solved boundary.
                let separate = input && !plan.bus_opt.lines.is_empty();
                if separate
                    && (lanes.iter().map(|l| l.rate_per_sec).sum::<f64>() - rate).abs()
                        > 1e-6 * rate.max(1.)
                {
                    errors.push(format!("{name} 各分区的入口流量合计与求解值不符"));
                }
                for lane in lanes {
                    let rate = if separate { lane.rate_per_sec } else { rate };
                    let (tile, face) = if input {
                        (
                            lane.path.first().copied().unwrap_or((lane.x_start, lane.y)),
                            lane.inlet_side.unwrap_or(Direction::West),
                        )
                    } else {
                        (
                            lane.path.last().copied().unwrap_or((lane.x_end, lane.y)),
                            lane.outward(),
                        )
                    };
                    if input && layout.dense {
                        let valid = match face {
                            Direction::West => tile.0 == 0,
                            Direction::North => tile.1 == 0,
                            Direction::South => {
                                tile.1 > 0
                                    && !layout
                                        .branch_layouts
                                        .iter()
                                        .filter_map(|r| r.machine_rows)
                                        .any(|(_, end)| end > tile.1)
                            }
                            Direction::East => false,
                        };
                        if !valid || tile != (lane.x_start, lane.y) {
                            errors.push(format!("{name} 入口 {tile:?} 与登记的接驳边不符"));
                            continue;
                        }
                    }
                    let port = at
                        .get(&tile)
                        .and_then(|e| fluid_face(e, face).map(|p| Port(e.entity_number, p)));
                    let Some(port) = port else {
                        errors.push(format!("{name} {label} {tile:?} 未连接管道"));
                        continue;
                    };
                    let group = terminals.entry(name).or_default();
                    let desc = format!("{label} {tile:?}");
                    if input {
                        group.sources.push((port, desc, rate));
                    } else {
                        group.sinks.push((port, desc, rate));
                    }
                }
            }
        }
    }

    if generated.is_some() {
        check_capacity(
            &forward,
            &connections,
            &pumps,
            ports.pump_capacity(),
            &terminals,
            &mut errors,
        );
    }
    for t in terminals.values() {
        for (input, flows) in [(true, &t.sinks), (false, &t.sources)] {
            for &(port, ..) in flows {
                for &pipe in connections.get(&port).into_iter().flatten() {
                    let (a, b) = if input { (pipe, port) } else { (port, pipe) };
                    forward.entry(a).or_default().push(b);
                    backward.entry(b).or_default().push(a);
                }
            }
        }
    }
    for (inlet, outlet) in pumps {
        forward.entry(inlet).or_default().push(outlet);
        backward.entry(outlet).or_default().push(inlet);
    }
    let mut owner = HashMap::new();
    for (fluid, t) in terminals {
        let supplied = reachable(&t.sources, &forward);
        let drained = reachable(&t.sinks, &backward);
        for (port, label, _) in &t.sinks {
            if !supplied.contains(port) {
                errors.push(format!("{label} 无法从任何来源获得 {fluid}"));
            }
        }
        for (port, label, _) in &t.sources {
            if !drained.contains(port) {
                errors.push(format!("{label} 的 {fluid} 无法到达用料机器或出口"));
            }
        }
        // Detect shared pipes even if the connected consumers and producers
        // individually have a valid path. Report one stable ID per fluid.
        let conflict = supplied
            .union(&drained)
            .filter_map(|p| {
                let previous = *owner.entry(*p).or_insert(fluid);
                (previous != fluid).then_some((p.0, previous))
            })
            .min();
        if let Some((id, other)) = conflict {
            errors.push(format!("#{id} 管网混接 {other} 与 {fluid}"));
        }
    }
    errors.sort_unstable();
    errors.dedup();
    errors
}

// Collapse each bidirectional pipeline to one component *before* connecting
// the pump ports. Cancel local production against local consumption, then
// test whether the remaining transfer can cross the directed pump network.
// This is an upper bound, not a guarantee of in-game throughput.
fn check_capacity(
    pipes: &Links,
    connections: &Links,
    pumps: &[(Port, Port)],
    capacity: f64,
    terminals: &BTreeMap<&str, Terminals>,
    errors: &mut Vec<String>,
) {
    let mut components = HashMap::new();
    let mut count = 0;
    let supplier_and_drain_ports = terminals
        .values()
        .flat_map(|t| t.sources.iter().chain(&t.sinks))
        .map(|&(p, ..)| p)
        .filter(|p| p.1 < 16);
    for port in pumps
        .iter()
        .flat_map(|&(a, b)| [a, b])
        .chain(connections.values().flatten().copied())
        .chain(supplier_and_drain_ports)
    {
        if components.contains_key(&port) {
            continue;
        }
        let mut stack = vec![port];
        while let Some(p) = stack.pop() {
            if components.insert(p, count).is_none() {
                stack.extend(pipes.get(&p).into_iter().flatten().copied());
            }
        }
        count += 1;
    }
    let mut network = vec![BTreeMap::<usize, f64>::new(); count + 2];
    for &(a, b) in pumps {
        let (a, b) = (components[&a], components[&b]);
        if a != b {
            *network[a].entry(b).or_default() += capacity;
        }
    }
    let (source, sink) = (count, count + 1);
    for (&fluid, terms) in terminals {
        let mut net = BTreeMap::<usize, f64>::new();
        let mut residual = network.clone();
        for (sign, flows) in [(1., &terms.sources), (-1., &terms.sinks)] {
            for &(port, _, rate) in flows {
                let mut ids = BTreeSet::new();
                if let Some(&component) = components.get(&port) {
                    ids.insert(component);
                }
                if let Some(attached) = connections.get(&port) {
                    ids.extend(attached.iter().map(|p| components[p]));
                }
                let node = match ids.len() {
                    0 => continue, // Missing connection reported by reachability.
                    1 => *ids.first().unwrap(),
                    _ => {
                        // Sum all ports at one shared limit. No transfer from
                        // one inlet to another is physically possible.
                        let node = residual.len();
                        residual.push(BTreeMap::new());
                        for id in ids {
                            let (a, b) = if sign > 0. { (node, id) } else { (id, node) };
                            residual[a].insert(b, rate);
                        }
                        node
                    }
                };
                *net.entry(node).or_default() += sign * rate;
            }
        }
        let mut demand = 0.;
        for (id, rate) in net {
            if rate > 0. {
                residual[source].insert(id, rate);
            } else {
                residual[id].insert(sink, -rate);
                demand -= rate;
            }
        }
        let supplied = max_transfer(&mut residual, source, sink);
        if supplied + 1e-6 * demand.max(1.) < demand {
            let reason = if pumps.is_empty() {
                "管网供需不平衡"
            } else {
                "泵送能力不足"
            };
            errors.push(format!(
                "{fluid} {reason}，跨管段需要 {demand:.3}/s，最多可输送 {supplied:.3}/s"
            ));
        }
    }
}

// A routing path can consume capacity needed by another path. Reverse
// residual edges allow an earlier choice to be undone on the next pass.
fn max_transfer(edges: &mut [BTreeMap<usize, f64>], source: usize, sink: usize) -> f64 {
    let mut total = 0.;
    loop {
        let mut prev = vec![usize::MAX; edges.len()];
        prev[source] = source;
        let mut queue = std::collections::VecDeque::from([source]);
        'search: while let Some(u) = queue.pop_front() {
            for (&v, &remaining) in &edges[u] {
                if remaining <= 1e-9 || prev[v] != usize::MAX {
                    continue;
                }
                prev[v] = u;
                if v == sink {
                    break 'search;
                }
                queue.push_back(v);
            }
        }
        if prev[sink] == usize::MAX {
            return total;
        }
        let mut amount = f64::INFINITY;
        let mut v = sink;
        while v != source {
            amount = amount.min(edges[prev[v]][&v]);
            v = prev[v];
        }
        total += amount;
        v = sink;
        while v != source {
            let u = prev[v];
            *edges[u].get_mut(&v).unwrap() -= amount;
            *edges[v].entry(u).or_default() += amount;
            v = u;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn shared_inlets_accept_two_sources_but_never_link_two_other_pipelines() {
        let (a, b, sink) = (Port(1, 1), Port(2, 1), Port(3, 16));
        let feeds = Links::from([(sink, vec![a, b])]);
        let check = |left: f64, right: f64, export: f64| {
            let flows = Terminals {
                sources: vec![(a, String::new(), left), (b, String::new(), right)],
                sinks: vec![(sink, String::new(), 7.), (b, String::new(), export)],
            };
            let mut errors = Vec::new();
            check_capacity(
                &Links::new(),
                &feeds,
                &[],
                1200.,
                &BTreeMap::from([("water", flows)]),
                &mut errors,
            );
            errors
        };
        assert!(check(4., 3., 0.).is_empty());
        assert!(check(0., 10., 3.).is_empty());
        assert!(!check(10., 0., 3.).is_empty());
    }
}
