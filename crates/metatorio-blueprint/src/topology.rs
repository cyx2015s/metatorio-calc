//! Physical transport graph equivalence across a layout rewrite.
use crate::fluid_ports::{external_pipe_tile_mirrored, rotate_offset};
use crate::schema::{BlueprintEntity, Direction};
use crate::{Blueprint, BusPlan, FluidPortRegistry, LayoutOptions};
use std::collections::{BTreeMap, HashMap, HashSet};

pub(crate) type Tile = (i32, i32);
pub(crate) fn dir(e: &BlueprintEntity) -> Direction {
    Direction::from_u8(e.direction.unwrap_or(0)).unwrap_or(Direction::North)
}
pub(crate) fn step((x, y): Tile, d: Direction, n: i32) -> Tile {
    let (dx, dy) = d.delta();
    (x + dx * n, y + dy * n)
}

pub(crate) struct Geometry<'a> {
    sizes: HashMap<&'a str, (i32, i32)>,
    splitter: String,
}
impl<'a> Geometry<'a> {
    pub(crate) fn new(plan: &'a BusPlan, options: &LayoutOptions) -> Self {
        Self::new_opt(Some(plan), options)
    }

    pub(crate) fn new_opt(plan: Option<&'a BusPlan>, options: &LayoutOptions) -> Self {
        let mut sizes = HashMap::new();
        if let Some(plan) = plan {
            for b in &plan.branches {
                sizes.insert(b.machine.as_str(), b.footprint);
                if let Some(t) = &b.beacon
                    && let Some(g) = t.geometry
                {
                    sizes.insert(&t.beacon, g.beacon_size);
                }
            }
        }
        Self {
            sizes,
            splitter: options.effective_belt_spec().splitter_name,
        }
    }
    pub(crate) fn rect(&self, e: &BlueprintEntity) -> (i32, i32, i32, i32) {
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

    fn normalized(&self, hidden: &HashSet<u32>, fluid: bool) -> Result<Vec<Edge>, String> {
        let mut through = HashMap::<u32, Vec<Edge>>::new();
        let mut arrivals = HashMap::<u32, usize>::new();
        for &(a, b) in &self.edges {
            if hidden.contains(&a.0) {
                through.entry(a.0).or_default().push((a, b));
            }
            if hidden.contains(&b.0) {
                *arrivals.entry(b.0).or_default() += 1;
            }
        }
        let degree = if fluid { 2 } else { 1 };
        for id in hidden {
            if through.get(id).map_or(0, Vec::len) != degree || arrivals.get(id) != Some(&degree) {
                return Err(format!("changed terminal or junction #{id}"));
            }
        }
        let mut result = Vec::new();
        let mut visited = HashSet::new();
        for &(a, mut b) in &self.edges {
            if hidden.contains(&a.0) {
                continue;
            }
            let mut prev = a.0;
            let mut hops = 0;
            while let Some(next) = through.get(&b.0) {
                visited.insert(b.0);
                let edge = next
                    .iter()
                    .find(|(_, q)| !fluid || q.0 != prev)
                    .ok_or("broken transport chain")?;
                prev = b.0;
                b = edge.1;
                hops += 1;
                if hops > hidden.len() {
                    return Err("closed transport cycle".into());
                }
            }
            result.push((a, b));
        }
        if visited.len() != hidden.len() {
            return Err("isolated transport cycle".into());
        }
        result.sort_unstable();
        Ok(result)
    }
}

// Pumps terminate a pipeline on each side. Check the bounding box of each
// connected group of surface and underground pipes after a fold.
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
            let pad = if matches!(e.name.as_str(), "pipe" | "pipe-to-ground") { 0 } else { 2 };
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
    ordinary_belts: HashSet<u32>,
    ordinary_pipes: HashSet<u32>,
}
fn split_half(e: &BlueprintEntity, (x, y): Tile) -> u16 {
    let (dx, dy) = dir(e).delta();
    let lateral = (x as f64 + 0.5 - e.position.x) * (-dy as f64)
        + (y as f64 + 0.5 - e.position.y) * dx as f64;
    u16::from(lateral > 0.0)
}
fn relative(a: Direction, b: Direction) -> u16 {
    ((a.as_u8() + 16 - b.as_u8()) % 16 / 4) as u16
}
fn belt(e: &BlueprintEntity, spec: &crate::BeltSpec) -> bool {
    e.name == spec.belt_name
        || e.name == spec.underground_name
        || e.name == spec.splitter_name
        || e.name.ends_with("transport-belt")
        || e.name.ends_with("underground-belt")
        || e.name.ends_with("splitter")
}
fn fluid_face(e: &BlueprintEntity, face: Direction) -> Option<u16> {
    match e.name.as_str() {
        "pipe" => Some(0),
        "pipe-to-ground" if dir(e) == face => Some(1),
        "pump" if dir(e) == face => Some(2),
        "pump" if dir(e).opposite() == face => Some(3),
        _ => None,
    }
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
    let mut ordinary_belts = HashSet::new();
    let mut ordinary_pipes = HashSet::new();
    for e in &bp.entities {
        let id = e.entity_number;
        let d = dir(e);
        let (x, y, w, h) = g.rect(e);
        if belt(e, &spec) {
            let underground = e.io_type.is_some();
            if !underground && w == 1 && h == 1 {
                ordinary_belts.insert(id);
            }
            if underground && e.io_type.as_deref() == Some("input") {
                for n in 1..=spec.max_underground_span() {
                    if let Some(t) = tiles.get(&step((x, y), d, n))
                        && t.name == e.name
                        && dir(t) == d
                    {
                        if t.io_type.as_deref() == Some("output") {
                            belts.link(
                                Port(id, UNDERGROUND_BELT_PORT),
                                Port(t.entity_number, UNDERGROUND_BELT_PORT),
                            );
                        }
                        break;
                    }
                }
                continue;
            }
            for cx in x..x + w {
                for cy in y..y + h {
                    let dst = step((cx, cy), d, 1);
                    let Some(t) = tiles.get(&dst) else { continue };
                    if !belt(t, &spec) || t.entity_number == id {
                        continue;
                    }
                    let r = relative(d, dir(t));
                    if r == 2
                        || (t.name.ends_with("splitter") || t.name == spec.splitter_name) && r != 0
                        || t.io_type.as_deref() == Some("output") && r == 0
                    {
                        continue;
                    }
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
        } else if e.name == "recycler" {
            let (dx, dy) = rotate_offset(ports.recycler_drop_offset(), d);
            let tile = (
                (e.position.x + dx).floor() as i32,
                (e.position.y + dy).floor() as i32,
            );
            if let Some(t) = tiles.get(&tile) {
                belts.link(
                    Port(id, RECYCLER_CHUTE),
                    Port(t.entity_number, RECYCLER_CHUTE + relative(d, dir(t))),
                );
            }
        }
        if matches!(e.name.as_str(), "pipe" | "pipe-to-ground" | "pump") {
            if e.name == "pipe" {
                ordinary_pipes.insert(id);
            }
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
        for (i, port) in ports.ports_for(&e.name).iter().enumerate() {
            let (tile, face) = external_pipe_tile_mirrored(x, y, w, h, d, e.mirror == Some(true), port);
            if let Some(t) = tiles.get(&tile)
                && let Some(p) = fluid_face(t, face.opposite())
            {
                pipes.pipe(Port(id, 16 + i as u16), Port(t.entity_number, p));
            }
        }
    }
    Ok(Network {
        belts,
        pipes,
        ordinary_belts,
        ordinary_pipes,
    })
}

#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
pub struct TopologyCounts {
    pub belt_connections: usize,
    pub pipe_connections: usize,
    pub max_pipe_extent: i32,
}

/// Reconstruct and compare directed belt ports and undirected pipe connections.
/// Surviving equipment has stable IDs. Only ordinary degree-two transit may be elided.
pub fn compare_topology(
    before: &Blueprint,
    after: &Blueprint,
    plan: &BusPlan,
    ports: &FluidPortRegistry,
    opt: &LayoutOptions,
) -> Result<TopologyCounts, String> {
    let g = Geometry::new(plan, opt);
    let a = network(before, &g, ports, opt)?;
    let b = network(after, &g, ports, opt)?;
    let mut original: BTreeMap<_, _> = before
        .entities
        .iter()
        .map(|e| (e.entity_number, e))
        .collect();
    for t in &after.entities {
        if let Some(e) = original.remove(&t.entity_number) {
            if e.name != t.name
                || e.filter != t.filter
                || e.input_priority != t.input_priority
                || e.output_priority != t.output_priority
                || e.io_type != t.io_type
                || e.recipe != t.recipe
                || e.mirror != t.mirror
                || e.quality != t.quality
                || e.filters != t.filters
                || e.use_filters != t.use_filters
                || e.items != t.items
                || e.recipe_quality != t.recipe_quality
            {
                return Err(format!("changed equipment #{}", e.entity_number));
            }
        } else if t.name != opt.pole_name
            && !b.ordinary_belts.contains(&t.entity_number)
            && !b.ordinary_pipes.contains(&t.entity_number)
        {
            return Err(format!("added equipment #{}", t.entity_number));
        }
    }
    for (id, e) in original {
        if e.name != opt.pole_name
            && !a.ordinary_belts.contains(&id)
            && !a.ordinary_pipes.contains(&id)
        {
            return Err(format!("lost equipment #{id}"));
        }
    }
    let cmp = |ga: &Graph, gb: &Graph, sa: &HashSet<u32>, sb: &HashSet<u32>, fluid| {
        let ea = ga.normalized(&sa.difference(sb).copied().collect(), fluid)?;
        let eb = gb.normalized(&sb.difference(sa).copied().collect(), fluid)?;
        if ea != eb {
            let diff = ea.iter().find(|p| eb.binary_search(p).is_err());
            let extra = eb.iter().find(|p| ea.binary_search(p).is_err());
            return Err(format!(
                "{} graph changed: missing {diff:?}, extra {extra:?}",
                if fluid { "pipe" } else { "belt" }
            ));
        }
        Ok(ea.len())
    };
    Ok(TopologyCounts {
        max_pipe_extent: largest_pipe_extent(after, &b.pipes),
        belt_connections: cmp(
            &a.belts,
            &b.belts,
            &a.ordinary_belts,
            &b.ordinary_belts,
            false,
        )?,
        pipe_connections: cmp(
            &a.pipes,
            &b.pipes,
            &a.ordinary_pipes,
            &b.ordinary_pipes,
            true,
        )? / 2,
    })
}

/// Inclusive tile bounds measured from emitted equipment footprints.
pub fn blueprint_bounds(
    bp: &Blueprint,
    plan: &BusPlan,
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

#[cfg(test)]
pub(crate) fn assert_paired_feeds(
    bp: &Blueprint,
    layout: &crate::LayoutReport,
    plan: &BusPlan,
    reg: &FluidPortRegistry,
    opt: &LayoutOptions,
) {
    use std::collections::{BTreeSet, VecDeque};
    let graph = network(bp, &Geometry::new(plan, opt), reg, opt).unwrap();
    let entity_at = |(x, y): Tile| {
        bp.entities
            .iter()
            .find(|e| e.position.x == x as f64 + 0.5 && e.position.y == y as f64 + 0.5)
            .unwrap()
            .entity_number
    };
    let machines: BTreeSet<_> = bp
        .entities
        .iter()
        .filter(|e| e.recipe.is_some())
        .map(|e| e.entity_number)
        .collect();
    let arms: BTreeSet<_> = bp
        .entities
        .iter()
        .filter(|e| reg.inserter_reach(&e.name).is_some())
        .map(|e| e.entity_number)
        .collect();
    let walk = |edges: &Graph, start: u32, stop_at_machines: bool| {
        let mut queue = VecDeque::from([start]);
        let mut visited = BTreeSet::new();
        while let Some(id) = queue.pop_front() {
            if !visited.insert(id) || stop_at_machines && machines.contains(&id) {
                continue;
            }
            queue.extend(
                edges
                    .edges
                    .iter()
                    .filter(|(a, _)| a.0 == id)
                    .map(|(_, b)| b.0),
            );
        }
        visited
    };
    let mut feeds = Vec::new();
    for (item, _) in &plan.external_items {
        let lane = layout
            .bus_item_lanes
            .iter()
            .find(|l| &l.item == item)
            .unwrap();
        let visited = walk(&graph.belts, entity_at(lane.path[0]), true);
        assert!(
            machines.is_subset(&visited),
            "{item} cannot reach every machine"
        );
        let pickups: BTreeSet<_> = visited.intersection(&arms).copied().collect();
        assert_eq!(
            pickups.len(),
            machines.len(),
            "{item} should have one pickup per machine"
        );
        let side_loads: BTreeSet<_> = graph
            .belts
            .edges
            .iter()
            .filter(|(a, b)| {
                visited.contains(&a.0)
                    && matches!(b.1, 1 | 3)
                    && graph.ordinary_belts.contains(&b.0)
            })
            .map(|(_, b)| (b.0, b.1))
            .collect();
        feeds.push((pickups, side_loads));
    }
    for (i, pair) in feeds.chunks(2).enumerate() {
        if pair.len() == 2 {
            assert_eq!(pair[0].0, pair[1].0);
            assert!(
                pair[0]
                    .1
                    .iter()
                    .any(|(id, side)| pair[1].1.contains(&(*id, 4 - side))),
                "items must enter opposite lanes of the same belt"
            );
        }
        for other in feeds.chunks(2).skip(i + 1) {
            assert!(pair[0].0.is_disjoint(&other[0].0));
        }
    }
    for (fluid, _) in &plan.external_fluids {
        let lane = layout
            .bus_fluid_lanes
            .iter()
            .find(|l| &l.fluid == fluid)
            .unwrap();
        let visited = walk(&graph.pipes, entity_at(lane.path[0]), true);
        assert!(
            machines.is_subset(&visited),
            "{fluid} cannot reach machine fluidbox"
        );
    }
    for (item, _) in &plan.target_outputs {
        let lane = layout
            .bus_item_lanes
            .iter()
            .find(|l| &l.item == item)
            .unwrap();
        let end = entity_at(*lane.path.last().unwrap());
        for &id in &machines {
            assert!(
                walk(&graph.belts, id, false).contains(&end),
                "machine {id} cannot reach output {item}"
            );
        }
    }
}

/// Compute the largest single-pipeline bounding-box extent (pipes + connected machines,
/// split at pumps) for any blueprint so `verify.rs` can enforce Factorio 2.1's `pipeline_extent` limit.
pub(crate) fn compute_max_pipe_extent(
    bp: &Blueprint,
    plan: Option<&BusPlan>,
    ports: &FluidPortRegistry,
    opt: &LayoutOptions,
) -> i32 {
    let g = Geometry::new_opt(plan, opt);
    match network(bp, &g, ports, opt) {
        Ok(net) => largest_pipe_extent(bp, &net.pipes),
        Err(_) => 0,
    }
}
