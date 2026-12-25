//! Reconstruct capacity from the actual machine contacts and directed
//! belt lanes. No assumptions about the number of rows served by a port.
use super::machines::Machines;
use super::transport_lanes::{Lanes, Point};
use super::{
    Blueprint, BlueprintEntity, Direction, FactoryPlan, FluidPortRegistry, LayoutOptions, Tile,
};
use crate::LayoutReport;
use crate::belt_lanes::lane_capacity;
use std::collections::{HashMap, VecDeque};

const EPS: f64 = 1e-8;

/// A lane of a splitter can distribute material to either output, but
/// never to the opposite side. Bound both input and both output halves
/// independently. Ordinary entities have just one, always-shared channel.
#[derive(Clone, Copy)]
struct Channel {
    input: [usize; 2],
    output: [usize; 2],
}

impl Channel {
    fn new<'a>(flow: &mut Flow<'a>, item: &'a str, capacity: f64, split: bool) -> Self {
        let head = flow.node(0., item);
        let tail = flow.node(0., item);
        if !split {
            flow.link(head, tail, capacity);
            return Self {
                input: [head; 2],
                output: [tail; 2],
            };
        }
        let input = [head, flow.node(0., item)];
        let output = [tail, flow.node(0., item)];
        let middle = flow.node(0., item);
        for vertex in input {
            flow.link(vertex, middle, capacity);
        }
        for vertex in output {
            flow.link(middle, vertex, capacity);
        }
        Self { input, output }
    }
}

// A max flow may send nothing to a relief outlet even when the real
// splitter would send it everything. Follow both lanes back to the tap
// and require the other output to have priority.
fn check_relief(
    exit: u32,
    lanes: &Lanes,
    by_id: &HashMap<u32, &BlueprintEntity>,
    splitter: &str,
    feed: Option<u32>,
) -> bool {
    lanes.points(exit).all(|mut cursor| {
        let mut seen = std::collections::HashSet::new();
        while seen.insert(cursor) {
            let Some([(prev, (from, _))]) = lanes.incoming.get(&cursor).map(Vec::as_slice) else {
                return false;
            };
            let e = by_id[&prev.0];
            if e.name == splitter {
                return e.filter.is_none()
                    && feed.is_none_or(|gate| {
                        lanes
                            .outgoing
                            .get(prev)
                            .into_iter()
                            .flatten()
                            .any(|(dest, (other, _))| dest.0 == gate && other.1 != from.1)
                    })
                    && matches!(
                        (from.1, e.output_priority.as_deref()),
                        (0, Some("right")) | (1, Some("left"))
                    );
            }
            cursor = *prev;
        }
        false
    })
}

// Both lanes of the export must pass the metering gate. No loading or
// unloading is allowed between a pulse counter and the external drain.
fn on_export(exit: u32, gate: u32, lanes: &Lanes, allowed: &[u32]) -> bool {
    lanes.points(exit).all(|mut cursor| {
        let mut seen = std::collections::HashSet::new();
        while seen.insert(cursor) {
            if lanes
                .outgoing
                .get(&cursor)
                .into_iter()
                .flatten()
                .any(|(to, edge)| {
                    to.1.is_none()
                        && edge.0.1 >= super::INSERTER_CONTACT
                        && (cursor.0 == gate || !allowed.contains(&to.0))
                })
            {
                return false;
            }
            if cursor.0 == gate {
                return true;
            }
            let mut back = lanes.incoming.get(&cursor).into_iter().flatten();
            let Some(&(prev, _)) = back.next() else {
                return false;
            };
            if back.next().is_some() || prev.1.is_none() {
                return false;
            }
            cursor = prev;
        }
        false
    })
}

// A single-output merge cannot protect the local producer if the
// external belt has equal or higher priority. Inspect both physical lanes
// before multi-commodity flow discards splitter priorities.
fn local_first(
    inlet: u32,
    lanes: &Lanes,
    by_id: &HashMap<u32, &BlueprintEntity>,
    splitter: &str,
) -> bool {
    lanes.points(inlet).all(|mut cursor| {
        let mut seen = std::collections::HashSet::new();
        while seen.insert(cursor) {
            let Some([(next, (_, to))]) = lanes.outgoing.get(&cursor).map(Vec::as_slice) else {
                return true;
            };
            if next.1.is_none() {
                return true;
            }
            let e = by_id[&next.0];
            if e.name == splitter {
                let merge = lanes.incoming.get(next).is_some_and(|v| v.len() == 2)
                    && lanes.outgoing.get(next).is_some_and(|v| v.len() == 1);
                return !merge
                    || (e.filter.is_none()
                        && matches!(
                            ((to.1 >> 2) & 1, e.input_priority.as_deref()),
                            (0, Some("right")) | (1, Some("left"))
                        ));
            }
            cursor = *next;
        }
        false
    })
}

// A mixed tap is a diamond in the transport graph. The selected product
// may either turn into the factory or continue with the bypass. A maximum
// flow can choose the factory even when a real splitter prefers the exit.
fn check_mixed_taps(
    bp: &Blueprint,
    tiles: &HashMap<Tile, &BlueprintEntity>,
    spec: &crate::BeltSpec,
) -> Result<(), String> {
    let east =
        |e: &BlueprintEntity| e.name == spec.splitter_name && super::dir(e) == Direction::East;
    for sort in bp.entities.iter().filter(|e| east(e)) {
        // The center of an east-facing splitter rounds down to its
        // right-hand tile. The branch is one row below the sorter.
        let (x, y) = (
            sort.position.x.floor() as i32,
            sort.position.y.floor() as i32,
        );
        let (Some(branch), Some(merge)) = (tiles.get(&(x + 1, y)), tiles.get(&(x + 2, y))) else {
            continue;
        };
        if !east(branch)
            || !east(merge)
            || branch.position.y != sort.position.y + 1.
            || merge.position.y != sort.position.y
            || !tiles
                .get(&(x + 1, y - 1))
                .is_some_and(|e| e.name == spec.belt_name && super::dir(e) == Direction::East)
            || !tiles
                .get(&(x + 2, y + 1))
                .is_some_and(|e| super::dir(e) == Direction::South)
        {
            continue;
        }
        if sort.filter.is_none()
            || sort.output_priority.as_deref() != Some("right")
            || branch.filter.is_some()
            || branch.output_priority.as_deref() != Some("right")
            || merge.filter.is_some()
            || merge.output_priority.as_deref() != Some("left")
            || tiles.contains_key(&(x + 3, y))
        {
            return Err(format!(
                "dense: mixed tap #{} must prioritize the local feed and rejoin the bypass",
                branch.entity_number
            ));
        }
    }
    Ok(())
}

pub(super) fn audit(
    bp: &Blueprint,
    plan: &FactoryPlan,
    layout: &LayoutReport,
    options: &LayoutOptions,
    ports: &FluidPortRegistry,
    machines: &Machines<'_>,
    tiles: &HashMap<Tile, &BlueprintEntity>,
    lanes: &Lanes,
    by_id: &HashMap<u32, &BlueprintEntity>,
) -> Result<(), String> {
    let spec = options.effective_belt_spec();
    if options.belt_stack_size > options.tech_bonuses.max_belt_stack_size() {
        return Err(format!(
            "dense: belt stack {} exceeds researched maximum {}",
            options.belt_stack_size,
            options.tech_bonuses.max_belt_stack_size()
        ));
    }
    crate::dense::feedback::verify(bp, plan, options, ports, tiles)?;
    check_mixed_taps(bp, tiles, &spec)?;
    // A direct drop can form a full stack but also a partial one.
    // Only credit extra layers after checking every full-hand circuit.
    let chute_items: std::collections::HashSet<_> = plan
        .branches
        .iter()
        // A filtered multi-output face can unload several products to
        // the same unstacked belt. Each arm still has its own channel.
        .filter(|b| b.is_direct_drop || b.item_outputs.len() > 1 && options.belt_stack_size == 1)
        .flat_map(|b| b.item_outputs.iter().map(|(item, _)| item.as_str()))
        .collect();
    // Local products can be released in partially filled stacks.
    // They occupy a full belt slot and must be charged as such even
    // when the surrounding ingredients are stacked.
    let singles: std::collections::HashSet<_> = layout
        .mixed_loops
        .iter()
        .flat_map(|m| &m.makers)
        .map(|m| m.release.item.as_str())
        .collect();
    let rings: std::collections::HashSet<_> = layout
        .mixed_loops
        .iter()
        .flat_map(|m| m.tiles.iter().copied())
        .collect();
    let shared = chute_items.len() > 1;
    let controlled = lanes.sorting.all_controlled;
    let unstacked = !controlled && shared && plan.branches.iter().any(|b| !b.is_direct_drop);
    let cap = lane_capacity(spec.items_per_sec);
    let chute_cap = if controlled {
        cap
    } else {
        lane_capacity(spec.items_per_sec / f64::from(options.belt_stack_size.max(1)))
    };
    let mut flow = Flow::default();
    let mut demand = HashMap::new();
    let mut exits = HashMap::new();
    let mut channels = HashMap::new();
    let mut pickups = Vec::new();
    let mut queue = VecDeque::new();
    for e in &bp.entities {
        let id = e.entity_number;
        let Some(b) = machines.get(&id) else { continue };
        if b.item_outputs.is_empty() && b.fluid_outputs.is_empty() {
            return Err(format!("dense: missing products at #{id}"));
        };
        if b.machine_count == 0 {
            return Err(format!("dense: zero machine count at #{id}"));
        }
        let count = b.machine_count as f64;
        for (item, output) in &b.item_outputs {
            let supply = flow.node(output / count, item);
            queue.push_back((Point(id, None), [supply; 2]));
        }
        for (item, input) in &b.item_inputs {
            demand.insert((id, item.as_str()), flow.node(-input / count, item));
        }
    }

    // Start AT each production inlet; stop AT each outlet. Sandbox loaders
    // and stacked feeder banks have their own checks beyond these boundaries.
    for lane in &layout.item_ports {
        let item = lane.resource.as_str();
        let (inlet, rate, tile) = (!lane.output, lane.rate, lane.tile());
        let Some((&(x, y), belt)) = tiles.get_key_value(&tile) else {
            return Err(format!("dense: missing {item} belt at {tile:?}"));
        };
        let id = belt.entity_number;
        let face = Direction::from_u8(belt.direction.unwrap_or_default());
        let (dx, dy) = lane.side.delta();
        let outward = if options.include_sandbox_io && options.belt_stack_size > 1 && inlet {
            // A stacked fixture must lead back to its own corner. Other
            // fixtures can cross the same column farther outside.
            let aligned = |x, y, dir| {
                tiles
                    .get(&(x, y))
                    .is_some_and(|e| e.name == spec.belt_name && super::dir(e) == dir)
            };
            let mut start = (x, y);
            while aligned(start.0 + dx, start.1 + dy, lane.travel()) {
                start = (start.0 + dx, start.1 + dy);
            }
            let tangent = match lane.side {
                Direction::North => Direction::East,
                Direction::East => Direction::South,
                Direction::South => Direction::West,
                Direction::West => Direction::North,
            };
            let (u, v) = tangent.delta();
            start != (x, y) && aligned(start.0 - u, start.1 - v, tangent)
        } else if options.include_sandbox_io && !inlet {
            // A drain physically terminates this belt. An unrelated feeder
            // beyond the drain is outside the production boundary.
            bp.entities.iter().any(|e| {
                e.io_type.as_deref() == Some("input")
                    && super::dir(e) == lane.side
                    && e.position.x == f64::from(x) + 0.5 + 1.5 * f64::from(dx)
                    && e.position.y == f64::from(y) + 0.5 + 1.5 * f64::from(dy)
            })
        } else {
            match lane.side {
                Direction::East | Direction::West if face == Some(Direction::East) => true,
                Direction::North | Direction::South => {
                    !tiles.keys().any(|&(tx, ty)| tx == x && (ty - y) * dy > 0)
                }
                Direction::East | Direction::West => {
                    !tiles.keys().any(|&(tx, ty)| ty == y && (tx - x) * dx > 0)
                }
            }
        };
        // A plain perimeter splitter can itself receive one external
        // belt. Do not credit filtered, biased or output-side splitters.
        let split = inlet
            && belt.name == spec.splitter_name
            && belt.input_priority.is_none()
            && belt.output_priority.is_none()
            && belt.filter.is_none();
        // A tunnel can end directly on the perimeter. Its exterior
        // contact must be open, and the usual pairing check still applies.
        let hood = belt.name == spec.underground_name
            && belt.io_type.as_deref() == Some(if inlet { "input" } else { "output" })
            && !layout.underground_terminals.contains(&id);
        if !(split || hood || belt.name == spec.belt_name)
            || !outward
            || face != Some(lane.travel())
        {
            return Err(format!("dense: unexpected {item} terminal belt #{id}"));
        }
        if rate > spec.items_per_sec + EPS {
            let role = if inlet { "input" } else { "output" };
            return Err(format!(
                "dense: {item} {role} exceeds belt capacity at #{id}"
            ));
        }
        // A single metered transfer arm is bound to its unique machine
        // contact by ExportQuota::verify. Only belt gates require a
        // continuous path to the corresponding boundary.
        let on_arm = |gate: &u32| {
            by_id
                .get(gate)
                .is_some_and(|e| ports.inserter_reach(&e.name).is_some())
        };
        if inlet
            && let Some(q) = &layout.export_quota
            && q.supplies.contains(item)
            && !q.gates.get(item).is_some_and(|g| *g == id || on_arm(g))
        {
            return Err(format!("dense: {item} input bypasses quota"));
        }
        if !inlet
            && let Some(q) = &layout.export_quota
            && let Some(&gate) = q.gates.get(item)
            && !on_arm(&gate)
            && !(if q.diversions.contains(item) {
                check_relief(id, lanes, by_id, &spec.splitter_name, Some(gate))
            } else {
                on_export(id, gate, lanes, &[])
            })
        {
            return Err(format!("dense: {item} bypasses quota gate #{gate}"));
        }
        if !inlet
            && rate == 0.
            && lane.relief()
            && !check_relief(id, lanes, by_id, &spec.splitter_name, None)
        {
            return Err(format!(
                "dense: {item} relief outlet #{id} lacks internal priority"
            ));
        }
        if inlet {
            if plan
                .branches
                .iter()
                .any(|b| b.item_outputs.iter().any(|(k, _)| k == item))
                && !local_first(id, lanes, by_id, &spec.splitter_name)
            {
                return Err(format!(
                    "dense: {item} import #{id} must yield to local production"
                ));
            }
            let source = flow.node(rate, item);
            for point in lanes.points(id) {
                // Feed just the declared half, independently on each lane.
                let ch = Channel::new(&mut flow, item, cap, split);
                let half = usize::from(super::split_half(belt, tile));
                flow.link(source, ch.input[half], cap);
                if channels.insert((point, ""), ch).is_some() {
                    return Err(format!("dense: duplicate {item} input #{id}"));
                }
                queue.push_back((point, ch.output));
            }
        } else if exits.insert(id, flow.node(-rate, item)).is_some() {
            return Err(format!("dense: duplicate {item} exit #{id}"));
        }
    }

    // A box must be reached through its own powered hand. Keep the hand
    // in the network and debit the sink only after its capacity edge.
    let mut boxes = HashMap::new();
    let mut unloaders = Vec::new();
    for d in &layout.output_chests {
        let point = Point(d.entity, None);
        let Some([(from, _)]) = lanes.incoming.get(&point).map(Vec::as_slice) else {
            return Err(format!(
                "dense: missing unique delivery to box #{}",
                d.entity
            ));
        };
        if lanes.outgoing.contains_key(&point)
            || !by_id.get(&from.0).is_some_and(|e| {
                ports.inserter_reach(&e.name).is_some()
                    && (e.control_behavior.is_none()
                        || layout
                            .export_quota
                            .as_ref()
                            .is_some_and(|q| q.gates.get(&d.resource) == Some(&from.0)))
                    && e.use_filters != Some(true)
                    && e.filters.is_empty()
            })
            || boxes
                .insert(d.entity, flow.node(-d.rate, &d.resource))
                .is_some()
        {
            return Err(format!("dense: invalid storage terminal #{}", d.entity));
        }
        unloaders.push(from.0);
    }
    if let Some(q) = &layout.export_quota {
        for (d, &arm) in layout.output_chests.iter().zip(&unloaders) {
            let Some(&gate) = q.gates.get(&d.resource) else {
                continue;
            };
            if q.supplies.contains(&d.resource)
                || by_id
                    .get(&gate)
                    .is_some_and(|e| ports.inserter_reach(&e.name).is_some())
            {
                continue;
            }
            let pickup = lanes
                .incoming
                .get(&Point(arm, None))
                .and_then(|v| v.first())
                .map(|v| v.0.0);
            if !pickup.is_some_and(|id| {
                if q.diversions.contains(&d.resource) {
                    check_relief(id, lanes, by_id, &spec.splitter_name, Some(gate))
                } else {
                    on_export(id, gate, lanes, &unloaders)
                }
            }) {
                return Err(format!(
                    "dense: {} storage bypasses gate #{gate}",
                    d.resource
                ));
            }
        }
    }

    // Each reachable point contributes one capacity bottleneck regardless
    // of how many paths reach it. Keep both pickup sides on a single hand.
    while let Some((point, outputs)) = queue.pop_front() {
        let item = flow.item[outputs[0]];
        let single = singles.contains(item)
            || ports
                .hand_limit_for_item(item, None)
                .is_some_and(|n| n < options.belt_stack_size);
        if let Some(&sink) = exits.get(&point.0) {
            if flow.item[sink] != item {
                return Err(format!(
                    "dense: {item} reached {} exit #{}",
                    flow.item[sink], point.0
                ));
            }
            flow.link(outputs[0], sink, cap);
            continue;
        }
        for &(to, (from_port, to_port)) in lanes.outgoing.get(&point).into_iter().flatten() {
            if !lanes.sorting.allows(item, from_port, to_port, by_id) {
                continue;
            }
            let source = outputs[usize::from(from_port.1 & 1)];
            if let Some(&sink) = boxes.get(&to.0) {
                if flow.item[sink] != item {
                    return Err(format!("dense: unexpected {item} at box #{}", to.0));
                }
                flow.link(source, sink, f64::INFINITY);
                continue;
            }
            if machines.contains_key(&to.0) {
                let Some(&sink) = demand.get(&(to.0, item)) else {
                    return Err(format!("dense: unexpected {item} at machine #{}", to.0));
                };
                flow.link(source, sink, f64::INFINITY);
                continue;
            }
            let e = by_id[&to.0];
            if to.1.is_some()
                && point.1.is_none()
                && !unstacked
                && !single
                && options.belt_stack_size > 1
                && !machines.get(&point.0).is_some_and(|b| b.is_direct_drop)
            {
                let arm = by_id[&point.0];
                let stack = ports.arm_delivery_stack(
                    &arm.name,
                    options.tech_bonuses,
                    ports.hand_limit_for_item(item, arm.override_stack_size),
                );
                if stack < options.belt_stack_size {
                    return Err(format!(
                        "dense: output arm #{} delivers at most {stack} per stack, expected {}",
                        point.0, options.belt_stack_size
                    ));
                }
            }
            // A sorting line legitimately carries several products up to
            // the first matching filter. Route each material independently
            // and account for their combined load on every physical lane.
            // A single arm can fetch both ingredients from opposite belt
            // lanes for one machine. Keep their paths distinct and charge
            // each transfer a fraction of the *same* physical hand below.
            let intake = to.1.is_none()
                && point.1.is_some()
                && lanes.outgoing.get(&to).is_some_and(|edges| {
                    edges.iter().all(|(dst, _)| machines.contains_key(&dst.0))
                });
            let sorter = lanes.sorting.hands.contains_key(&to.0);
            let buffer = lanes.sorting.buffers.contains(&to.0);
            let key = (
                to,
                if intake
                    || sorter
                    || buffer
                    || rings.contains(&to.0)
                    || shared && to.1.is_some() && chute_items.contains(item)
                {
                    item
                } else {
                    ""
                },
            );
            let channel = if let Some(existing) = channels.get(&key) {
                if flow.item[existing.input[0]] != item {
                    return Err(format!(
                        "dense: {item} and {} share entity #{}",
                        flow.item[existing.input[0]], to.0
                    ));
                }
                *existing
            } else {
                let (limit, split) = if buffer {
                    (f64::INFINITY, false)
                } else if to.1.is_none() && lanes.direct_hand(to.0, machines, &layout.output_chests)
                {
                    (
                        ports.direct_arm_rate(
                            &e.name,
                            options.tech_bonuses,
                            ports.hand_limit_for_item(item, e.override_stack_size),
                        ),
                        false,
                    )
                } else if to.1.is_none() {
                    (
                        ports.stacked_arm_rate(
                            &e.name,
                            options.tech_bonuses,
                            ports.hand_limit_for_item(item, e.override_stack_size),
                            if single || unstacked || !controlled && chute_items.contains(item) {
                                1
                            } else {
                                options.belt_stack_size
                            },
                            spec.items_per_sec,
                        ),
                        false,
                    )
                } else if e.name == spec.belt_name
                    || e.name == spec.underground_name
                    || e.name == spec.splitter_name
                {
                    (
                        if single {
                            lane_capacity(
                                spec.items_per_sec / f64::from(options.belt_stack_size.max(1)),
                            )
                        } else if chute_items.contains(item)
                            || unstacked && !plan.external_items.iter().any(|p| p.0 == item)
                        {
                            chute_cap
                        } else {
                            cap
                        },
                        e.name == spec.splitter_name,
                    )
                } else {
                    return Err(format!("dense: unexpected belt {} #{}", e.name, to.0));
                };
                let ch = Channel::new(&mut flow, item, limit, split);
                if intake || sorter {
                    pickups.push((to.0, ch.input[0], limit));
                }
                channels.insert(key, ch);
                queue.push_back((to, ch.output));
                ch
            };
            // Port ids use the low bit for the emitting splitter half and
            // bit 2 for the receiving half (including inserter contacts).
            flow.link(
                source,
                channel.input[usize::from((to_port.1 >> 2) & 1)],
                f64::INFINITY,
            );
        }
    }
    if let Some((item, amount)) = flow.deficit() {
        return Err(format!(
            "dense: {item} has {amount:.6}/s unmatched between machines, inserters and belt sides"
        ));
    }
    let mut duties = HashMap::new();
    for (id, input, limit) in pickups {
        let rate = flow.received(input);
        if rate <= EPS {
            continue;
        }
        let duty = duties.entry(id).or_insert(0.);
        *duty += rate / limit;
        if !duty.is_finite() || *duty > 1. + EPS {
            return Err(format!(
                "dense: shared input arm #{id} needs {:.2}% of its capacity",
                *duty * 100.
            ));
        }
    }
    if shared || !rings.is_empty() {
        let mut loads = HashMap::new();
        for (&(point, item), ch) in &channels {
            if item.is_empty() || point.1.is_none() {
                continue;
            }
            if channels.contains_key(&(point, "")) {
                return Err(format!(
                    "dense: {item} shares sorting lane #{} with an unrelated item",
                    point.0
                ));
            }
            for (role, halves) in [ch.input, ch.output].into_iter().enumerate() {
                for (half, node) in halves.into_iter().enumerate() {
                    if half == 1 && node == halves[0] {
                        continue;
                    }
                    let load = loads.entry((point, role, half)).or_insert(0.);
                    let weight = if controlled
                        && rings.contains(&point.0)
                        && (singles.contains(item)
                            || ports
                                .hand_limit_for_item(item, None)
                                .is_some_and(|n| n < options.belt_stack_size))
                    {
                        f64::from(options.belt_stack_size)
                    } else {
                        1.
                    };
                    *load += weight * flow.received(node);
                    if *load > chute_cap + EPS {
                        return Err(format!(
                            "dense: mixed belt #{} carries {load:.4}/s on a {chute_cap:.4}/s lane",
                            point.0
                        ));
                    }
                }
            }
        }
    }
    Ok(())
}

#[derive(Default)]
struct Flow<'a> {
    balance: Vec<f64>,
    item: Vec<&'a str>,
    adjacent: Vec<Vec<usize>>,
    // Forward and reverse arcs are consecutive, so swapping ends is i ^ 1.
    arcs: Vec<(usize, f64)>,
}

impl<'a> Flow<'a> {
    fn node(&mut self, amount: f64, item: &'a str) -> usize {
        self.balance.push(amount);
        self.item.push(item);
        self.adjacent.push(Vec::new());
        self.balance.len() - 1
    }

    fn link(&mut self, source: usize, target: usize, capacity: f64) {
        self.adjacent[source].push(self.arcs.len());
        self.arcs.push((target, capacity));
        self.adjacent[target].push(self.arcs.len());
        self.arcs.push((source, 0.));
    }

    /// Reverse residuals are the net flow on the corresponding incoming arcs.
    fn received(&self, node: usize) -> f64 {
        self.adjacent[node]
            .iter()
            .filter(|&&arc| arc % 2 == 1)
            .map(|&arc| self.arcs[arc].1)
            .sum()
    }

    /// Augment from each surplus node to any unsatisfied demand. Reverse
    /// arcs can reroute previous assignments when a later machine has no
    /// other reachable consumer. Use iterative walks even for long rows.
    fn deficit(&mut self) -> Option<(&'a str, f64)> {
        let mut parent = vec![usize::MAX; self.balance.len()];
        let mut queue = Vec::new();
        for start in 0..self.balance.len() {
            while self.balance[start] > EPS {
                for node in queue.drain(..) {
                    parent[node] = usize::MAX;
                }
                queue.push(start);
                let mut index = 0;
                let mut end = start;
                'search: while index < queue.len() {
                    let node = queue[index];
                    index += 1;
                    for &arc in &self.adjacent[node] {
                        let (next, cap) = self.arcs[arc];
                        if cap <= EPS || next == start || parent[next] != usize::MAX {
                            continue;
                        }
                        parent[next] = arc;
                        queue.push(next);
                        if self.balance[next] < -EPS {
                            end = next;
                            break 'search;
                        }
                    }
                }
                if end == start {
                    return Some((self.item[start], self.balance[start]));
                }
                let mut amount = self.balance[start].min(-self.balance[end]);
                let mut node = end;
                while node != start {
                    let edge = parent[node];
                    amount = amount.min(self.arcs[edge].1);
                    node = self.arcs[edge ^ 1].0;
                }
                self.balance[start] -= amount;
                self.balance[end] += amount;
                while end != start {
                    let edge = parent[end];
                    self.arcs[edge].1 -= amount;
                    self.arcs[edge ^ 1].1 += amount;
                    end = self.arcs[edge ^ 1].0;
                }
            }
        }
        self.balance.iter().enumerate().find_map(|(i, &remaining)| {
            (remaining.abs() > EPS).then_some((self.item[i], remaining.abs()))
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::layout::{BranchLayoutSummary, GridBuilder, ProductionPort};

    struct Fixture {
        plan: FactoryPlan,
        layout: LayoutReport,
        bp: Blueprint,
        top: u32,
        bottom: u32,
        tunnel: u32,
    }

    impl Fixture {
        fn check(&self, speed: f64) -> Vec<String> {
            let mut opt = LayoutOptions::default();
            let mut spec = opt.effective_belt_spec();
            spec.items_per_sec = speed;
            opt.belt_spec = Some(spec);
            super::super::verify_item_transport(
                &self.bp,
                &self.plan,
                &self.layout,
                &Default::default(),
                &opt,
            )
        }
    }

    fn fixture(count: usize) -> Fixture {
        let plan = crate::tests::many_plan(1, count);
        let branch = &plan.branches[0];
        let options = LayoutOptions::default();
        let spec = options.effective_belt_spec();
        let end = (count as i32 - 1) * 3;
        let mut layout = LayoutReport {
            ..Default::default()
        };
        layout.branch_layouts.push(BranchLayoutSummary {
            recipe: branch.recipe.clone(),
            machine: branch.machine.clone(),
            machine_count: count,
            exact_machines: count as f64,
            beacon_count: 0,
            x_start: 0,
            x_end: end + 2,
            machine_rows: Some((2, 4)),
            is_double_row: false,
            used_free_routing: false,
            rotated: false,
        });
        let mut grid = GridBuilder::new();
        let east = Direction::East;
        for x in (0..=end).step_by(3) {
            grid.place_rect(&branch.machine, x, 2, 3, 3, None, |e| {
                e.recipe = Some(branch.recipe.clone())
            })
            .unwrap();
            for y in [1, 5] {
                grid.place_rect(
                    &options.inserter_name,
                    x,
                    y,
                    1,
                    1,
                    Some(Direction::North),
                    |_| {},
                )
                .unwrap();
            }
        }
        for x in 0..=end {
            for y in [0, 6] {
                grid.place_belt_spec(&spec, x, y, east).unwrap();
            }
        }
        // Neither splitting, recombining, nor passing through the tunnel
        // can transfer the machine's output to the other belt side.
        grid.place_horiz_splitter_spec(&spec, end + 1, 6, east, None, None)
            .unwrap();
        let top = grid.place_belt_spec(&spec, end + 2, 6, east).unwrap();
        let bottom = grid.place_belt_spec(&spec, end + 2, 7, east).unwrap();
        grid.place_horiz_splitter_spec(&spec, end + 3, 6, east, None, None)
            .unwrap();
        grid.place_underground_spec(&spec, end + 4, 6, east, "input")
            .unwrap();
        let tunnel = grid
            .place_underground_spec(&spec, end + 6, 6, east, "output")
            .unwrap();
        grid.place_belt_spec(&spec, end + 7, 6, east).unwrap();
        for (item, x, y) in [("in-00", 0, 0), ("out", end + 7, 6)] {
            let output = item == "out";
            let flows = if output {
                &plan.target_outputs
            } else {
                &plan.external_items
            };
            let rate = flows.iter().find(|(k, _)| k == item).unwrap().1;
            layout.item_ports.push(ProductionPort {
                resource: item.into(),
                x,
                y,
                side: if output { east } else { Direction::West },
                output,
                rate,
            });
        }
        let mut bp = Blueprint::new("test", None, vec![]);
        bp.entities = grid.entities;
        Fixture {
            plan,
            layout,
            bp,
            top,
            bottom,
            tunnel,
        }
    }

    #[test]
    fn physical_ports_keep_their_direction_even_at_zero_scheduled_flow() {
        let mut f = fixture(1);
        let outlet = &mut f.layout.item_ports[1];
        outlet.side = Direction::North;
        outlet.rate = 0.;
        assert!(outlet.relief());
        assert_eq!(outlet.travel(), Direction::North);
        f.layout.item_ports[0].side = Direction::South;
        assert!(
            f.check(2.)
                .iter()
                .any(|e| e.contains("unexpected in-00 terminal"))
        );
    }

    #[test]
    fn split_merge_and_tunnel_preserve_the_single_unloading_side() {
        let mut f = fixture(1);
        let errors = f.check(1.5);
        assert!(
            errors.iter().any(|e| e.contains("out has 0.250000")),
            "{errors:?}"
        );
        assert_eq!(f.check(2.), Vec::<String>::new());
        assert!(
            f.check(0.08)
                .iter()
                .any(|e| e.contains("input exceeds belt capacity"))
        );
        f.bp.entities.retain(|e| e.entity_number != f.top);
        assert_eq!(f.check(2.), Vec::<String>::new());
        f.bp.entities.retain(|e| e.entity_number != f.bottom);
        assert!(f.check(2.).iter().any(|e| e.contains("out has 1.000000")));
    }

    #[test]
    fn long_row_capacity_is_cut_by_a_missing_tunnel_exit() {
        let mut f = fixture(230);
        assert_eq!(f.check(2.), Vec::<String>::new());
        f.bp.entities.retain(|e| e.entity_number != f.tunnel);
        assert!(f.check(2.).iter().any(|e| e.contains("out has")));
    }

    #[test]
    fn direct_transfer_can_reassign_shared_consumers() {
        let mut flow = Flow::default();
        // B can reach either consumer and is processed first. Reaching
        // full throughput requires rerouting one of its deliveries to Y.
        let [b, a, c, x, y] = [2., 2., 2., -3., -3.].map(|n| flow.node(n, "wire"));
        flow.link(b, x, 2.);
        flow.link(b, y, 2.);
        flow.link(a, x, 2.);
        flow.link(c, y, 2.);
        assert_eq!(flow.deficit(), None);
    }

    #[test]
    fn one_side_cannot_borrow_capacity_from_the_other() {
        let mut flow = Flow::default();
        let [a, b, left, right, out] = [20., 10., 0., 0., -30.].map(|n| flow.node(n, "plate"));
        flow.link(a, left, 30.);
        flow.link(b, right, 30.);
        flow.link(left, out, 15.);
        flow.link(right, out, 15.);
        assert_eq!(flow.deficit(), Some(("plate", 5.)));
    }
}
