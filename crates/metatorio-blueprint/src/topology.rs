//! Reconstruct physical item and fluid connections from emitted entities.
use crate::fluid_ports::external_pipe_tile_mirrored;
use crate::schema::{BlueprintEntity, Direction};
use crate::{Blueprint, FactoryPlan, FluidPortRegistry, LayoutOptions};
use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};

pub(crate) type Tile = (i32, i32);
pub(crate) fn dir(e: &BlueprintEntity) -> Direction {
    Direction::from_u8(e.direction.unwrap_or(0)).unwrap_or(Direction::North)
}
pub(crate) fn step((x, y): Tile, d: Direction, n: i32) -> Tile {
    let (dx, dy) = d.delta();
    (x + dx * n, y + dy * n)
}

/// Ports must meet across one shared edge. Rounding an arbitrary attachment
/// coordinate or matching only on adjacency would join unrelated networks.
pub(crate) fn contact(
    pos: (f64, f64),
    rect: (i32, i32, i32, i32),
    dir: Direction,
) -> Result<(Tile, Tile), String> {
    let (x, y, w, h) = rect;
    let px = pos.0 + f64::from(w - 1) / 2.;
    let py = pos.1 + f64::from(h - 1) / 2.;
    if px.fract() == 0.
        && py.fract() == 0.
        && (0.0..f64::from(w)).contains(&px)
        && (0.0..f64::from(h)).contains(&py)
    {
        let point = (x + px as i32, y + py as i32);
        let adjacent = step(point, dir, 1);
        if !(x..x + w).contains(&adjacent.0) || !(y..y + h).contains(&adjacent.1) {
            return Ok((point, adjacent));
        }
    }
    Err("原型接口不在设备边缘的格点上。".into())
}

/// Chute branches store their east-facing dimensions. The same
/// prototype can appear on perpendicular sides of one inventory.
pub(crate) fn oriented_size((w, h): Tile, chute: bool, facing: Direction) -> Tile {
    if chute && matches!(facing, Direction::North | Direction::South) {
        (h, w)
    } else {
        (w, h)
    }
}

pub(crate) struct Geometry<'a> {
    sizes: HashMap<&'a str, (Tile, bool)>,
    devices: HashMap<&'a str, Tile>,
    inventories: Option<&'a BTreeMap<u32, crate::extract::TransferInventory>>,
    splitter: String,
    roboport: Option<(String, Tile)>,
    pole: (String, (i32, i32)),
}
impl<'a> Geometry<'a> {
    pub(crate) fn new(plan: &'a FactoryPlan, options: &LayoutOptions) -> Self {
        Self::new_opt(Some(plan), options)
    }

    pub(crate) fn new_opt(plan: Option<&'a FactoryPlan>, options: &LayoutOptions) -> Self {
        let mut sizes = HashMap::new();
        let mut devices = HashMap::new();
        if let Some(plan) = plan {
            for device in plan.installations.iter().flat_map(|a| &a.devices) {
                if let Some(size) = device.footprint {
                    devices.insert(device.entity.id.as_str(), size);
                }
            }
            for b in &plan.branches {
                sizes.insert(b.machine.as_str(), (b.footprint, b.is_direct_drop));
                if let Some(t) = &b.beacon
                    && let Some(g) = t.geometry
                {
                    sizes.insert(&t.beacon, (g.beacon_size, false));
                }
            }
        }
        Self {
            sizes,
            devices,
            inventories: plan.map(|p| &p.transfer_inventories),
            splitter: options.effective_belt_spec().splitter_name,
            roboport: options
                .roboport
                .as_ref()
                .map(|r| (r.name.clone(), r.footprint)),
            pole: (options.pole_name.clone(), options.pole_size()),
        }
    }
    pub(crate) fn rect(&self, e: &BlueprintEntity) -> (i32, i32, i32, i32) {
        if let Some(&(w, h)) = self.devices.get(e.name.as_str()) {
            let size = match dir(e) {
                Direction::North | Direction::South => (w, h),
                Direction::East | Direction::West => (h, w),
            };
            return crate::verify::top_left(e, size);
        }
        if let Some(buffer) = self.inventories.and_then(|m| m.get(&e.entity_number)) {
            return crate::verify::top_left(e, buffer.footprint);
        }
        if let Some((name, size)) = &self.roboport
            && &e.name == name
        {
            return crate::verify::top_left(e, *size);
        }
        if e.name == self.pole.0 {
            return crate::verify::top_left(e, self.pole.1);
        }
        if e.name == self.splitter {
            let size = if matches!(dir(e), Direction::East | Direction::West) {
                (1, 2)
            } else {
                (2, 1)
            };
            return crate::verify::top_left(e, size);
        }
        let size = self
            .sizes
            .get(e.name.as_str())
            .copied()
            .map(|(size, chute)| oriented_size(size, chute, dir(e)))
            .unwrap_or_else(|| crate::verify::entity_size(e));
        crate::verify::top_left(e, size)
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd, Hash)]
struct Port(u32, u16);
// Ports are entity-local and invariant under half turns. On belts the low
// two bits label the relative entry side, the next bit the splitter half.
const UNDERGROUND_BELT_PORT: u16 = 8;
const INSERTER_CONTACT: u16 = 16;
const RECYCLER_CHUTE: u16 = 32;
#[path = "transport_lanes.rs"]
mod transport_lanes;
type Edge = (Port, Port);
#[derive(Default)]
struct Graph {
    edges: Vec<Edge>,
}
impl Graph {
    fn link(&mut self, a: Port, b: Port) {
        self.edges.push((a, b));
    }
    fn pipe(&mut self, a: Port, b: Port) {
        self.link(a, b);
        self.link(b, a);
    }
}

// Pumps terminate a pipeline on each side. Check the bounding box of each
// connected group of surface and underground pipes.
fn largest_pipe_extent(bp: &Blueprint, graph: &Graph) -> i32 {
    let mut pipes: HashMap<u32, (Tile, Vec<u32>)> = bp
        .entities
        .iter()
        .filter(|e| matches!(e.name.as_str(), "pipe" | "pipe-to-ground"))
        .map(|e| {
            (
                e.entity_number,
                (
                    (e.position.x.floor() as i32, e.position.y.floor() as i32),
                    Vec::new(),
                ),
            )
        })
        .collect();
    // Factorio 2.0/2.1 pipeline extent includes connected crafting machines' fluid boxes (not just pipes).
    let ent_bounds: HashMap<u32, (i32, i32, i32, i32)> = bp
        .entities
        .iter()
        .filter(|e| e.name != "pump")
        .map(|e| {
            let x0 = e.position.x.floor() as i32;
            let y0 = e.position.y.floor() as i32;
            // Conservative ±2 tile margin for multi-tile machines when exact footprint isn't cached here.
            let pad = if matches!(e.name.as_str(), "pipe" | "pipe-to-ground") {
                0
            } else {
                2
            };
            (e.entity_number, (x0 - pad, y0 - pad, x0 + pad, y0 + pad))
        })
        .collect();
    let mut attached_machines: HashMap<u32, Vec<(i32, i32, i32, i32)>> = HashMap::new();
    for &(from, to) in &graph.edges {
        if pipes.contains_key(&to.0)
            && let Some((_, neighbors)) = pipes.get_mut(&from.0)
        {
            neighbors.push(to.0);
        } else if pipes.contains_key(&from.0)
            && let Some(&bb) = ent_bounds.get(&to.0)
        {
            attached_machines.entry(from.0).or_default().push(bb);
        }
    }
    let mut seen = HashSet::new();
    let mut largest = 0;
    for (&id, &((x, y), _)) in &pipes {
        if !seen.insert(id) {
            continue;
        }
        let (mut left, mut top, mut right, mut bottom) = (x, y, x, y);
        let mut stack = vec![id];
        while let Some(here) = stack.pop() {
            let ((x, y), neighbors) = &pipes[&here];
            left = left.min(*x);
            right = right.max(*x);
            top = top.min(*y);
            bottom = bottom.max(*y);
            if let Some(mbs) = attached_machines.get(&here) {
                for &(ml, mt, mr, mb) in mbs {
                    left = left.min(ml);
                    top = top.min(mt);
                    right = right.max(mr);
                    bottom = bottom.max(mb);
                }
            }
            stack.extend(neighbors.iter().filter(|&&next| seen.insert(next)));
        }
        largest = largest.max((right - left + 1).max(bottom - top + 1));
    }
    largest
}

struct Network {
    belts: Graph,
    pipes: Graph,
}
pub(crate) fn split_half(e: &BlueprintEntity, (x, y): Tile) -> u16 {
    let (dx, dy) = dir(e).delta();
    let lateral = (x as f64 + 0.5 - e.position.x) * (-dy as f64)
        + (y as f64 + 0.5 - e.position.y) * dx as f64;
    u16::from(lateral > 0.0)
}
pub(crate) fn relative(a: Direction, b: Direction) -> u16 {
    ((a.as_u8() + 16 - b.as_u8()) % 16 / 4) as u16
}
fn belt(e: &BlueprintEntity, spec: &crate::BeltSpec) -> bool {
    crate::belt_routing::BeltPort::from_entity(e, spec).is_some()
}
pub(crate) fn fluid_face(e: &BlueprintEntity, face: Direction) -> Option<u16> {
    match e.name.as_str() {
        "pipe" => Some(0),
        "pipe-to-ground" if dir(e) == face => Some(1),
        "pump" if dir(e) == face => Some(2),
        "pump" if dir(e).opposite() == face => Some(3),
        _ => None,
    }
}
pub(crate) fn same_axis(a: Direction, b: Direction) -> bool {
    a == b || a == b.opposite()
}

pub(crate) fn underground_partner<'a>(
    input: &BlueprintEntity,
    start: Tile,
    span: i32,
    entity_at: impl Fn(Tile) -> Option<&'a BlueprintEntity>,
) -> Option<&'a BlueprintEntity> {
    let direction = dir(input);
    // Factorio pairs same-tier underground belts on the same axis (N/S or E/W):
    // any intervening same-tier same-axis underground mouth (even facing the
    // opposite direction!) interrupts the scan and breaks the pair.
    (1..=span)
        .filter_map(|distance| entity_at(step(start, direction, distance)))
        .find(|e| e.name == input.name && same_axis(dir(e), direction))
        .filter(|e| dir(e) == direction && e.io_type.as_deref() == Some("output"))
}

fn connect_pipes(
    pipes: &mut Graph,
    tiles: &HashMap<Tile, &BlueprintEntity>,
    ports: &FluidPortRegistry,
    e: &BlueprintEntity,
    (x, y, w, h): (i32, i32, i32, i32),
) {
    let id = e.entity_number;
    let d = dir(e);
    for face in [Direction::East, Direction::South] {
        let Some(a) = fluid_face(e, face) else {
            continue;
        };
        let tile = if face == Direction::East {
            (x + w, y)
        } else {
            (x, y + h)
        };
        if let Some(t) = tiles.get(&tile)
            && let Some(b) = fluid_face(t, face.opposite())
        {
            pipes.pipe(Port(id, a), Port(t.entity_number, b));
        }
    }
    if e.name == "pipe-to-ground" && matches!(d, Direction::West | Direction::North) {
        for n in 1..=ports.underground_pipe_span() {
            if let Some(t) = tiles.get(&step((x, y), d.opposite(), n))
                && t.name == e.name
                && dir(t) == d.opposite()
            {
                if !(1..n).any(|k| {
                    tiles
                        .get(&step((x, y), d.opposite(), k))
                        .is_some_and(|p| p.name == e.name && dir(p) == d)
                }) {
                    pipes.pipe(Port(id, 4), Port(t.entity_number, 4));
                }
                break;
            }
        }
    }
}

/// Capacity visible to a circuit reader. Stop at pumps and crafting-machine
/// fluid boxes. Only real, connected pipes contribute to the lower bound.
pub(crate) fn pipe_volumes(
    bp: &Blueprint,
    ports: &FluidPortRegistry,
    volume: f64,
) -> HashMap<u32, f64> {
    let tiles: HashMap<_, _> = bp
        .entities
        .iter()
        .filter(|e| matches!(e.name.as_str(), "pipe" | "pipe-to-ground"))
        .map(|e| {
            (
                (e.position.x.floor() as i32, e.position.y.floor() as i32),
                e,
            )
        })
        .collect();
    let mut pipes = Graph::default();
    let mut ground = HashSet::new();
    for (&(x, y), &e) in &tiles {
        connect_pipes(&mut pipes, &tiles, ports, e, (x, y, 1, 1));
        if e.name == "pipe-to-ground" {
            ground.insert(e.entity_number);
        }
    }
    let mut links: HashMap<u32, Vec<u32>> = HashMap::new();
    for (a, b) in pipes.edges {
        links.entry(a.0).or_default().push(b.0);
    }
    let mut volumes = HashMap::new();
    for e in tiles.values() {
        if volumes.contains_key(&e.entity_number) {
            continue;
        }
        let mut group = vec![e.entity_number];
        volumes.insert(e.entity_number, 0.);
        let mut i = 0;
        while i < group.len() {
            for &n in links.get(&group[i]).into_iter().flatten() {
                if let std::collections::hash_map::Entry::Vacant(v) = volumes.entry(n) {
                    v.insert(0.);
                    group.push(n);
                }
            }
            i += 1;
        }
        let buried = group.iter().filter(|id| ground.contains(id)).count();
        let capacity =
            volume * (group.len() - buried) as f64 + ports.underground_pipe_volume * buried as f64;
        for id in group {
            volumes.insert(id, capacity);
        }
    }
    volumes
}

fn network(
    bp: &Blueprint,
    g: &Geometry,
    ports: &FluidPortRegistry,
    opt: &LayoutOptions,
) -> Result<Network, String> {
    let spec = opt.effective_belt_spec();
    let mut tiles = HashMap::new();
    let mut ids = HashSet::new();
    for e in &bp.entities {
        if !ids.insert(e.entity_number) {
            return Err(format!("duplicate entity #{}", e.entity_number));
        }
        let (x, y, w, h) = g.rect(e);
        for cx in x..x + w {
            for cy in y..y + h {
                if tiles.insert((cx, cy), e).is_some() {
                    return Err(format!("occupied tile {cx},{cy}"));
                }
            }
        }
    }
    let mut belts = Graph::default();
    let mut pipes = Graph::default();
    for e in &bp.entities {
        let id = e.entity_number;
        let d = dir(e);
        let (x, y, w, h) = g.rect(e);
        if let Some(mouth) = crate::belt_routing::BeltPort::from_entity(e, &spec) {
            use crate::belt_routing::BeltPort;
            if mouth == BeltPort::UndergroundInput {
                if let Some(output) =
                    underground_partner(e, (x, y), spec.max_underground_span(), |tile| {
                        tiles.get(&tile).copied()
                    })
                {
                    belts.link(
                        Port(id, UNDERGROUND_BELT_PORT),
                        Port(output.entity_number, UNDERGROUND_BELT_PORT),
                    );
                }
                continue;
            }
            for cx in x..x + w {
                for cy in y..y + h {
                    let dst = step((cx, cy), d, 1);
                    let Some(t) = tiles.get(&dst) else { continue };
                    let Some(receiver) = BeltPort::from_entity(t, &spec) else {
                        continue;
                    };
                    if t.entity_number == id || !mouth.connects_to(d, receiver, dir(t)) {
                        continue;
                    }
                    let r = relative(d, dir(t));
                    belts.link(
                        Port(id, split_half(e, (cx, cy))),
                        Port(t.entity_number, 4 * split_half(t, dst) + r),
                    );
                }
            }
        } else if let Some(reach) = ports.inserter_reach(&e.name) {
            for (i, n) in [reach, -reach].into_iter().enumerate() {
                let tpos = step((x, y), d, n);
                if let Some(t) = tiles.get(&tpos) {
                    let side = if belt(t, &spec) {
                        4 * split_half(t, tpos)
                            + relative(if n > 0 { d } else { d.opposite() }, dir(t))
                    } else {
                        0
                    };
                    let hand = Port(id, i as u16);
                    let target = Port(t.entity_number, INSERTER_CONTACT + side);
                    if i == 0 {
                        belts.link(target, hand)
                    } else {
                        belts.link(hand, target)
                    }
                }
            }
        } else if let Some(tile) = ports.direct_drop_tile(&e.name, (e.position.x, e.position.y), d)
            && let Some(t) = tiles.get(&tile)
        {
            if belt(t, &spec) {
                belts.link(
                    Port(id, RECYCLER_CHUTE),
                    Port(
                        t.entity_number,
                        RECYCLER_CHUTE + 4 * split_half(t, tile) + relative(d, dir(t)),
                    ),
                );
            } else if ports.buffer_slots(&t.name).is_some()
                || g.inventories
                    .is_some_and(|m| m.contains_key(&t.entity_number))
            {
                belts.link(Port(id, RECYCLER_CHUTE), Port(t.entity_number, 0));
            }
        }
        if matches!(e.name.as_str(), "pipe" | "pipe-to-ground" | "pump") {
            connect_pipes(&mut pipes, &tiles, ports, e, (x, y, w, h));
        }
        for (i, port) in ports.ports_for(&e.name).iter().enumerate() {
            let (tile, face) =
                external_pipe_tile_mirrored(x, y, w, h, d, e.mirror == Some(true), port);
            if let Some(t) = tiles.get(&tile)
                && let Some(p) = fluid_face(t, face.opposite())
            {
                pipes.pipe(Port(id, 16 + i as u16), Port(t.entity_number, p));
            }
        }
    }
    Ok(Network { belts, pipes })
}

fn item_matches(item: &str, name: &str, quality: Option<&str>) -> bool {
    let (item_name, item_quality) = item.split_once('@').unwrap_or((item, "normal"));
    item_name == name && quality.is_none_or(|q| q == item_quality)
}

fn allows_item(item: &str, from: Port, to: Port, by_id: &HashMap<u32, &BlueprintEntity>) -> bool {
    let emitter = by_id[&from.0];
    if from.1 < 2
        && let Some(filter) = &emitter.filter
        && let Some(priority) = emitter.output_priority.as_deref()
        && matches!(priority, "left" | "right")
    {
        let filtered_side = u16::from(priority == "right");
        if (from.1 == filtered_side) != item_matches(item, &filter.name, filter.quality.as_deref())
        {
            return false;
        }
    }
    let receiver = by_id[&to.0];
    receiver.use_filters != Some(true)
        || receiver
            .filters
            .iter()
            .any(|filter| item_matches(item, &filter.name, filter.quality.as_deref()))
}

#[derive(Default)]
struct ItemTerminals {
    sources: Vec<u32>,
    producers: Vec<u32>,
    consumers: Vec<u32>,
    exports: Vec<u32>,
}

mod arms;
#[path = "dense/verify.rs"]
mod dense;
mod fluids;
pub(crate) mod intakes;
mod machines;
mod reclamation;
mod sorting;
pub(crate) mod stock;

pub use arms::ArmRateGap;

#[derive(Default)]
pub(crate) struct TransportChecks {
    pub items: Vec<String>,
    pub arm_rate_gaps: Vec<ArmRateGap>,
    pub fluids: Vec<String>,
    pub max_pipe_extent: i32,
}

/// Reconstruct once from the emitted entities. Never substitute the intended
/// net list for a missing physical connection.
pub(crate) fn verify_transport(
    bp: &Blueprint,
    generated: Option<(&FactoryPlan, &crate::LayoutReport)>,
    ports: &FluidPortRegistry,
    options: &LayoutOptions,
) -> TransportChecks {
    let geometry = Geometry::new_opt(generated.map(|(plan, _)| plan), options);
    // Never expand an arbitrary rectangle from an edited plan.
    if let Some((plan, _)) = generated {
        for (&id, inventory) in &plan.transfer_inventories {
            let shape = bp
                .entities
                .iter()
                .find(|e| e.entity_number == id)
                .and_then(|e| ports.transfer.inventories.get(&e.name))
                .map(|p| p.size);
            if shape != Some(inventory.footprint) {
                return TransportChecks {
                    items: vec![format!("invalid transfer inventory footprint #{id}")],
                    ..Default::default()
                };
            }
        }
    }
    let net = match network(bp, &geometry, ports, options) {
        Ok(net) => net,
        Err(error) => {
            return TransportChecks {
                items: vec![error],
                ..Default::default()
            };
        }
    };
    let mut items = Vec::new();
    let mut arm_rate_gaps = Vec::new();
    let assigned = generated
        .map(|(plan, layout)| {
            let assigned = machines::bind(bp, plan, layout, ports, &mut items);
            let (paths, gaps) =
                item_errors(bp, plan, layout, options, &geometry, &net, &assigned, ports);
            items.extend(paths);
            intakes::verify(
                bp,
                layout,
                &net.belts,
                &assigned,
                &options.effective_belt_spec(),
                &mut items,
            );
            if !layout.segmented_inputs.is_empty() {
                let supply =
                    stock::Supply::new(bp, &net.belts, &options.effective_belt_spec(), ports);
                crate::layout::freshness::segmented::verify(
                    &supply, &assigned, layout, ports, options, &mut items,
                );
            }
            arm_rate_gaps = gaps;
            assigned
        })
        .unwrap_or_default();
    TransportChecks {
        max_pipe_extent: largest_pipe_extent(bp, &net.pipes),
        fluids: fluids::verify(bp, &geometry, &net.pipes, generated, ports, &assigned),
        items,
        arm_rate_gaps,
    }
}

#[cfg(test)]
pub(crate) fn verify_item_transport(
    bp: &Blueprint,
    plan: &FactoryPlan,
    layout: &crate::LayoutReport,
    ports: &FluidPortRegistry,
    options: &LayoutOptions,
) -> Vec<String> {
    verify_transport(bp, Some((plan, layout)), ports, options).items
}

/// Find the last surface pickup of each dedicated perishable feed.
/// Follow the actual tunnels and both halves of splitters. A turn,
/// another load or a merge at the last tile cannot use a straight gate.
pub(crate) fn pickup_tips(
    bp: &Blueprint,
    plan: &FactoryPlan,
    layout: &crate::LayoutReport,
    ports: &FluidPortRegistry,
    options: &LayoutOptions,
    items: &std::collections::BTreeSet<&str>,
) -> Vec<(String, u32, u32)> {
    if items.is_empty() {
        return Vec::new();
    }
    let geometry = Geometry::new(plan, options);
    let Ok(net) = network(bp, &geometry, ports, options) else {
        return Vec::new();
    };
    let spec = options.effective_belt_spec();
    let supply = stock::Supply::new(bp, &net.belts, &spec, ports);
    let by_id = &supply.entities;
    let next = &supply.downstream;
    let previous = &supply.upstream;
    let inputs: HashMap<_, _> = bp
        .entities
        .iter()
        .filter(|e| e.name == spec.belt_name)
        .map(|e| {
            let (x, y, _, _) = geometry.rect(e);
            ((x, y), e.entity_number)
        })
        .collect();
    let ends = supply
        .hands
        .keys()
        .copied()
        .collect::<std::collections::BTreeSet<_>>();
    let mut owners = HashMap::<_, std::collections::BTreeSet<_>>::new();
    for port in &layout.item_ports {
        if port.output {
            continue;
        }
        let Some(&start) = inputs.get(&port.tile()) else {
            continue;
        };
        let mut todo = vec![start];
        while let Some(id) = todo.pop() {
            if owners.entry(id).or_default().insert(port.resource.as_str()) {
                todo.extend(next.get(&id).into_iter().flatten().copied());
            }
        }
    }
    ends.into_iter()
        .filter_map(|last| {
            let b = by_id[&last];
            if b.name != spec.belt_name || next.contains_key(&last) {
                return None;
            }
            let own = owners.get(&last)?;
            let key = *own.first()?;
            if own.len() != 1 || !items.contains(key) {
                return None;
            }
            let &[gate] = previous.get(&last)?.as_slice() else {
                return None;
            };
            let a = by_id[&gate];
            let (dx, dy) = dir(b).delta();
            (a.name == b.name
                && dir(a) == dir(b)
                && a.control_behavior.is_none()
                && b.control_behavior.is_none()
                && (b.position.x - a.position.x, b.position.y - a.position.y)
                    == (f64::from(dx), f64::from(dy)))
                .then(|| (key.to_owned(), gate, last))
        })
        .collect()
}

fn item_errors(
    bp: &Blueprint,
    plan: &FactoryPlan,
    layout: &crate::LayoutReport,
    options: &LayoutOptions,
    geometry: &Geometry,
    network: &Network,
    machines: &machines::Machines<'_>,
    ports: &FluidPortRegistry,
) -> (Vec<String>, Vec<ArmRateGap>) {
    let spec = options.effective_belt_spec();
    let mut access = arms::Access::default();
    let by_id: HashMap<_, _> = bp
        .entities
        .iter()
        .map(|entity| (entity.entity_number, entity))
        .collect();
    let mut belt_tiles = HashMap::new();
    let mut items = BTreeMap::<&str, ItemTerminals>::new();
    for entity in &bp.entities {
        let id = entity.entity_number;
        if belt(entity, &spec) {
            let (x, y, w, h) = geometry.rect(entity);
            for tx in x..x + w {
                for ty in y..y + h {
                    belt_tiles.insert((tx, ty), entity);
                }
            }
            continue;
        }
        if let Some(branch) = machines.get(&id) {
            for (item, rate) in &branch.item_inputs {
                if *rate > 1e-6 {
                    items.entry(item).or_default().consumers.push(id);
                }
            }
            for (item, rate) in &branch.item_outputs {
                if *rate > 1e-6 {
                    items.entry(item).or_default().producers.push(id);
                }
            }
        }
    }

    let exported: HashSet<_> = plan
        .target_outputs
        .iter()
        .chain(&plan.overflow_items)
        .chain(&plan.terrain_demand_items)
        .filter(|(item, _)| !item.starts_with("fluid:"))
        .map(|(item, _)| item.as_str())
        .collect();
    let mut errors = Vec::new();
    let mut terminals_by_id = HashMap::new();
    for port in &layout.item_ports {
        let item = port.resource.as_str();
        let Some(entity) = belt_tiles.get(&port.tile()) else {
            errors.push(format!(
                "missing belt terminal for {item} at {:?}",
                port.tile()
            ));
            continue;
        };
        let id = entity.entity_number;
        terminals_by_id.insert(id, item);
        let ends = items.entry(item).or_default();
        if port.output {
            ends.exports.push(id);
        } else {
            ends.sources.push(id);
        }
    }
    if !layout.output_chests.is_empty() || !options.boxed_outputs.is_empty() {
        if !crate::boundary::measure(plan, layout, options).complete {
            errors.push("装箱量与目标或外部接口不匹配".into());
        }
        for d in &layout.output_chests {
            let key = d.resource.as_str();
            if !by_id
                .get(&d.entity)
                .is_some_and(|e| Some(e.name.as_str()) == ports.output_container())
                || plan.transfer_inventories.contains_key(&d.entity)
                || terminals_by_id.insert(d.entity, key).is_some()
            {
                errors.push(format!("缺少独立的 {key} 成品箱 #{}", d.entity));
                continue;
            }
            items.entry(key).or_default().exports.push(d.entity);
        }
    }
    for &item in &exported {
        if items
            .get(item)
            .is_none_or(|terminals| terminals.exports.is_empty())
        {
            errors.push(format!("missing factory export for {item}"));
        }
    }

    // A shared pulse counter reads the contents of every attached
    // belt. The same signal must never arrive on a neighbour's reader,
    // even when that reader enables a different product.
    let mut readers = BTreeMap::<u32, Vec<u32>>::new();
    for q in &layout.bank_quotas {
        readers
            .entry(q.counter.multiply)
            .or_default()
            .extend(q.counter.gates.values().copied());
    }

    // The stacked sandbox uses ordinary inserters and belts, so the same
    // directed graph can trace the real infinity-chest feed into each input port.
    let verify_sandbox_feeds = options.include_sandbox_io && options.belt_stack_size > 1;
    let mut sandbox_sources = BTreeMap::<String, Vec<u32>>::new();
    if verify_sandbox_feeds {
        for entity in &bp.entities {
            if entity.name != "infinity-chest" {
                continue;
            }
            let Some(filters) = entity
                .infinity_settings
                .as_ref()
                .and_then(|settings| settings.get("filters"))
                .and_then(serde_json::Value::as_array)
            else {
                continue;
            };
            for filter in filters {
                if filter["mode"] != "at-least" {
                    continue;
                }
                let Some(name) = filter["name"].as_str() else {
                    continue;
                };
                let item = match filter["quality"].as_str() {
                    Some(quality) if quality != "normal" => format!("{name}@{quality}"),
                    _ => name.to_owned(),
                };
                sandbox_sources
                    .entry(item)
                    .or_default()
                    .push(entity.entity_number);
            }
        }
    }

    if !reclamation::isolated(layout, &network.belts, &by_id, &spec) {
        errors.push("回流设备缺少生产优先分流，或内部回路有额外接驳".to_owned());
    }
    let mut lanes = transport_lanes::Lanes::new(&network.belts, &by_id, &spec, ports);
    match sorting::check(bp, plan, &by_id, &lanes, machines, ports, options) {
        Ok(result) => lanes.sorting = result,
        Err(e) => errors.push(e),
    }
    if let Err(error) = dense::audit(
        bp,
        plan,
        layout,
        options,
        ports,
        machines,
        &belt_tiles,
        &lanes,
        &by_id,
    ) {
        errors.push(error);
    }
    for (item, terminals) in items {
        let allows = |from, to| lanes.sorting.allows(item, from, to, &by_id);
        let mut delivered = HashSet::new();
        let mut forward = HashSet::new();
        let mut wrong_port = HashSet::new();
        let inputs = if verify_sandbox_feeds {
            sandbox_sources.get(item).map_or(&[][..], Vec::as_slice)
        } else {
            terminals.sources.as_slice()
        };
        let mut queue: VecDeque<_> = inputs
            .iter()
            .chain(&terminals.producers)
            .flat_map(|&id| lanes.points(id))
            .collect();
        while let Some(id) = queue.pop_front() {
            if !forward.insert(id) {
                continue;
            }
            for &(next, (from, to)) in lanes.outgoing.get(&id).into_iter().flatten() {
                if !allows(from, to) {
                    continue;
                }
                if let Some(branch) = machines.get(&to.0) {
                    access.record(to.0, false, from.0, item);
                    if delivered.insert(to.0)
                        && !branch
                            .item_inputs
                            .iter()
                            .any(|(accepted, _)| accepted == item)
                    {
                        errors.push(format!(
                            "unexpected {item} can reach {} #{}",
                            branch.recipe, to.0
                        ));
                    }
                    continue;
                }
                if let Some(&expected) = terminals_by_id.get(&to.0)
                    && expected != item
                    && wrong_port.insert(expected)
                {
                    errors.push(format!(
                        "{item} can enter the {expected} terminal at #{}",
                        to.0
                    ));
                }
                queue.push_back(next);
            }
        }
        for q in &layout.recovery_loops {
            let reaches = lanes.points(q.feed).any(|p| forward.contains(&p));
            if reaches != (item == q.item) {
                errors.push(format!(
                    "{} 回流臂 #{} 的 {} 来源异常",
                    q.item, q.feed, item
                ));
            }
        }
        // A gate may turn several times between a splitter and a
        // pickup. Check that a lane carrying this exact item physically
        // reaches the assigned bank, independent of its column or towers.
        for quota in &layout.bank_quotas {
            let Some(&gate) = quota.counter.gates.get(item) else {
                continue;
            };
            if readers[&quota.counter.multiply]
                .iter()
                .any(|&other| other != gate && lanes.points(other).any(|p| forward.contains(&p)))
            {
                errors.push(format!("{item} 经过共用计数器的另一条传送带"));
            }
            if quota.splitter.is_none() {
                if !quota.counter.supplies.is_empty() {
                    continue;
                }
                // An output clock can limit only its own bank. In
                // particular, a neighbouring line carrying the same item
                // is indistinguishable by prototype or signal alone.
                let mut seen = HashSet::new();
                let mut todo: Vec<_> = lanes.points(gate).filter(|p| forward.contains(p)).collect();
                let mut own = false;
                let mut foreign = false;
                while let Some(p) = todo.pop() {
                    if !seen.insert(p) {
                        continue;
                    }
                    for &(prev, (from, to)) in lanes.incoming.get(&p).into_iter().flatten() {
                        if !allows(from, to) || !forward.contains(&prev) {
                            continue;
                        }
                        if let Some(owner) = machines.get(&from.0) {
                            if owner.index == quota.branch {
                                own = true;
                            } else {
                                foreign = true;
                            }
                        } else {
                            todo.push(prev);
                        }
                    }
                }
                if !own || foreign {
                    errors.push(format!(
                        "{item} output gate #{gate} is not exclusive to bank {}",
                        quota.branch + 1
                    ));
                }
                continue;
            }
            let mut seen = HashSet::new();
            let mut todo: VecDeque<_> =
                lanes.points(gate).filter(|p| forward.contains(p)).collect();
            let mut reaches = false;
            while let Some(point) = todo.pop_front() {
                if !seen.insert(point) {
                    continue;
                }
                for &(next, (from, to)) in lanes.outgoing.get(&point).into_iter().flatten() {
                    if !allows(from, to) {
                        continue;
                    }
                    if let Some(branch) = machines.get(&to.0) {
                        reaches |= branch.index == quota.branch;
                    } else {
                        todo.push_back(next);
                    }
                }
                if reaches {
                    break;
                }
            }
            if !reaches {
                errors.push(format!(
                    "{item} at gate #{gate} cannot reach bank {}",
                    quota.branch + 1
                ));
            }
        }
        if verify_sandbox_feeds {
            for &id in &terminals.sources {
                if !lanes.points(id).any(|p| forward.contains(&p)) {
                    errors.push(format!(
                        "sandbox feed for {item} cannot reach factory input #{id}"
                    ));
                }
            }
        }
        for &id in &terminals.consumers {
            if !delivered.contains(&id) {
                errors.push(format!(
                    "{item} cannot reach {} #{}",
                    machines[&id].recipe, id
                ));
            }
        }
        for &id in &terminals.exports {
            if !lanes.points(id).any(|p| forward.contains(&p)) {
                errors.push(format!("{item} cannot reach its factory export #{}", id));
            }
        }

        let mut supplied = HashSet::new();
        let mut backward = HashSet::new();
        let mut queue: VecDeque<_> = terminals
            .consumers
            .iter()
            .chain(&terminals.exports)
            .flat_map(|&id| lanes.points(id))
            .collect();
        while let Some(id) = queue.pop_front() {
            if !backward.insert(id) {
                continue;
            }
            for &(prev, (from, to)) in lanes.incoming.get(&id).into_iter().flatten() {
                if !allows(from, to) {
                    continue;
                }
                if let Some(producer) = machines.get(&from.0) {
                    // A reverse walk starts at every input of a consumer.
                    // Two dedicated direct arms can therefore both be
                    // visited for every ingredient. Only credit a hand
                    // with items the upstream machine actually produces.
                    if producer.item_outputs.iter().any(|(key, _)| key == item) {
                        access.record(from.0, true, to.0, item);
                        supplied.insert(from.0);
                    }
                } else {
                    queue.push_back(prev);
                }
            }
        }
        for &id in &terminals.producers {
            if !supplied.contains(&id) {
                errors.push(format!(
                    "{item} from {} #{} cannot reach a consumer or export",
                    machines[&id].recipe, id
                ));
            }
        }
    }
    errors.sort_unstable();
    errors.dedup();
    (
        errors,
        access.gaps(
            machines,
            &by_id,
            ports,
            options,
            &lanes,
            &layout.output_chests,
        ),
    )
}

/// Inclusive tile bounds measured from emitted equipment footprints.
pub fn blueprint_bounds(
    bp: &Blueprint,
    plan: &FactoryPlan,
    opt: &LayoutOptions,
) -> Option<(i32, i32, i32, i32)> {
    let geom = Geometry::new(plan, opt);
    bp.entities
        .iter()
        .map(|e| {
            let (x, y, w, h) = geom.rect(e);
            (x, y, x + w - 1, y + h - 1)
        })
        .reduce(|(a, b, c, d), (x, y, z, w)| (a.min(x), b.min(y), c.max(z), d.max(w)))
}
