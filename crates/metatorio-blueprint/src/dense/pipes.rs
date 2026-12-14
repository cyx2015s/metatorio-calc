//! Grow an independent pipe tree for each fluid. Search states
//! describe a tile and the face that must open towards the preceding tile.
//! This lets an underground end touch a machine or the boundary directly.
use std::cmp::Reverse;
use std::collections::BinaryHeap;

use super::demand::Node;
use crate::{
    FluidPortKind, FluidPortRegistry, LayoutOptions,
    fluid_ports::external_pipe_tile_mirrored,
    layout::{FluidLaneSummary, GridBuilder},
    schema::Direction,
};

pub(super) struct Consumer<'a> {
    pub node: &'a Node,
    pub x: i32,
    pub y: i32,
    pub direction: Direction,
    pub mirror: bool,
}

const DIRECTIONS: [Direction; 4] = [
    Direction::North,
    Direction::East,
    Direction::South,
    Direction::West,
];
const ALL: u8 = 0b1111;
const WEST: usize = 3;

#[derive(Default, Clone)]
struct Cell {
    blocked: bool,
    // A nonzero entry is the fluid touching this face, including recipe
    // ports that are currently unused alternatives for the same storage.
    contact: [usize; 4],
    required: u8,
    // Faces of a machine port acting as the root of an internal tree.
    root: u8,
    owner: usize,
    openings: u8,
    tunnels: u8,
}

impl Cell {
    fn accepts(&self, fluid: usize, mask: u8) -> bool {
        !self.blocked
            && self.owner == 0
            && self.required & mask == self.required
            && self
                .contact
                .iter()
                .enumerate()
                .all(|(d, &other)| mask & (1 << d) == 0 || other == 0 || other == fluid)
    }
}

#[derive(Clone)]
struct Board {
    width: usize,
    cells: Vec<Cell>,
    span: i32,
    inlets: Vec<Option<usize>>,
    pumps: Vec<usize>,
    inlet_floor: usize,
}

impl Board {
    fn new(
        grid: &GridBuilder,
        width: i32,
        height: i32,
        inputs: usize,
        meta: &FluidPortRegistry,
    ) -> Option<Self> {
        if width <= 0 || height <= 0 || width.checked_mul(height)? > 160_000 {
            return None;
        }
        let mut base = Board {
            width: width as usize,
            cells: vec![Cell::default(); (width * height) as usize],
            span: meta.underground_pipe_span(),
            inlets: vec![None; inputs],
            pumps: Vec::new(),
            inlet_floor: 0,
        };
        for ((x, y), _) in grid.belt_obstacles() {
            if (0..width).contains(&x) && (0..height).contains(&y) {
                base.cells[(y * width + x) as usize].blocked = true;
            }
        }
        // Maximal non-adjacent west entries. Reject a closed edge before
        // paying for a flood search, even if the interior is wide open.
        let mut entries = 0;
        let mut y = 0;
        while y < height {
            if !base.cells[(y * width) as usize].blocked {
                entries += 1;
                y += 1;
            }
            y += 1;
        }
        if entries < inputs {
            return None;
        }
        Some(base)
    }

    // The west face of the pump is the terminal itself. The root of the
    // shared network is a readable pipe immediately after its east face.
    // No other path may connect the outside supply to the local producers.
    fn pump_inlet(&mut self, fluid: usize, reverse: bool) -> Option<()> {
        if self.width < 3 {
            return None;
        }
        let height = self.cells.len() / self.width;
        for i in self.inlet_floor..height {
            let y = if reverse {
                height - 1 - i + self.inlet_floor
            } else {
                i
            };
            let p = y * self.width;
            if self
                .inlets
                .iter()
                .flatten()
                .any(|&other| y.abs_diff(other) <= 1)
                || self.cells[p..p + 2]
                    .iter()
                    .any(|cell| cell.blocked || cell.contact != [0; 4])
                || !self.cells[p + 2].accepts(fluid, ALL)
            {
                continue;
            }
            self.emit(p + 2, fluid, ALL)?;
            self.cells[p].blocked = true;
            self.cells[p + 1].blocked = true;
            self.inlets[fluid - 1] = Some(y);
            self.pumps.push(y);
            return Some(());
        }
        None
    }

    fn register(
        &mut self,
        fluid: usize,
        ports: impl Iterator<Item = ((i32, i32), Direction)>,
    ) -> Option<Vec<usize>> {
        let mut candidates = Vec::new();
        for ((x, y), outward) in ports {
            let (x, y) = (x as usize, y as usize);
            if x >= self.width || y >= self.cells.len() / self.width {
                continue;
            }
            let p = y * self.width + x;
            let cell = &mut self.cells[p];
            if cell.blocked {
                continue;
            }
            let d = usize::from(outward.opposite().as_u8() / 4);
            if cell.contact[d] != 0 && cell.contact[d] != fluid {
                return None;
            }
            cell.contact[d] = fluid;
            candidates.push(4 * p + d);
        }
        if let [only] = candidates.as_slice() {
            self.cells[only / 4].required |= 1 << (only % 4);
        }
        (!candidates.is_empty()).then_some(candidates)
    }

    fn finish(
        &self,
        grid: &mut GridBuilder,
        fluids: &[(String, f64)],
    ) -> Option<Vec<FluidLaneSummary>> {
        let board = self;
        let width = self.width as i32;
        let lanes = fluids
            .iter()
            .enumerate()
            .map(|(i, (name, rate))| {
                let y = board.inlets[i]? as i32;
                Some(FluidLaneSummary {
                    fluid: name.clone(),
                    path: vec![(0, y)],
                    physical_row: i,
                    y,
                    x_start: 0,
                    x_end: 0,
                    rate_per_sec: *rate,
                    is_overflow: false,
                })
            })
            .collect::<Option<Vec<_>>>()?;
        grid.place_belt_batch(|g| {
            for &y in &board.pumps {
                g.place_pump(0, y as i32, Direction::East)?;
            }
            for (i, cell) in board.cells.iter().enumerate() {
                if cell.owner == 0 {
                    continue;
                }
                let x = i as i32 % width;
                let y = i as i32 / width;
                if cell.openings == ALL {
                    g.place_pipe(x, y)?;
                } else {
                    g.place_pipe_to_ground(
                        x,
                        y,
                        DIRECTIONS[cell.openings.trailing_zeros() as usize],
                    )?;
                }
            }
            Ok(())
        })
        .ok()?;
        Some(lanes)
    }

    fn step(&self, i: usize, d: usize) -> Option<usize> {
        match d {
            0 => i.checked_sub(self.width),
            1 => (!(i + 1).is_multiple_of(self.width)).then_some(i + 1),
            2 => (i + self.width < self.cells.len()).then_some(i + self.width),
            _ => (!i.is_multiple_of(self.width)).then(|| i - 1),
        }
    }

    fn emit(&mut self, pos: usize, fluid: usize, mask: u8) -> Option<()> {
        let cell = &mut self.cells[pos];
        if !cell.accepts(fluid, mask) {
            return None;
        }
        cell.owner = fluid;
        cell.openings = mask;
        for d in 0..4 {
            if mask & (1 << d) != 0
                && let Some(p) = self.step(pos, d)
            {
                self.cells[p].contact[d ^ 2] = fluid;
            }
        }
        Some(())
    }

    fn apply(&mut self, state: usize, exit: usize, fluid: usize) -> Option<()> {
        let mut p = state / 4;
        if p == exit {
            return self.emit(p, fluid, ALL);
        }
        let face = state % 4;
        let axis = 1 << (face % 2);
        self.emit(p, fluid, 1 << face)?;
        self.emit(exit, fluid, 1 << (face ^ 2))?;
        loop {
            if self.cells[p].tunnels & axis != 0 {
                return None;
            }
            self.cells[p].tunnels |= axis;
            if p == exit {
                return Some(());
            }
            p = self.step(p, face ^ 2)?;
        }
    }

    // Keep the two outside supply pipes from touching one another. The
    // per-face checks in Cell handle all internal pipe-to-ground contacts.
    fn next(&self, p: usize, d: usize, fluid: usize) -> Option<usize> {
        if self.cells[p].root & (1 << d) != 0 {
            return Some(4 * self.cells.len());
        }
        if let Some(q) = self.step(p, d) {
            let c = &self.cells[q];
            return (!c.blocked && (c.owner == 0 || c.owner == fluid)).then_some(4 * q + (d ^ 2));
        }
        (d == WEST
            && p / self.width >= self.inlet_floor
            && self.inlets.get(fluid - 1).is_some_and(Option::is_none)
            && self
                .inlets
                .iter()
                .flatten()
                .all(|&y| y.abs_diff(p / self.width) > 1))
        .then_some(4 * self.cells.len())
    }
}

// Only clear reached states between contacts. Typical taps are a couple
// of tiles apart even when the factory has thousands of occupied cells.
struct Search {
    queue: BinaryHeap<Reverse<(u32, usize)>>,
    cost: Vec<u32>,
    previous: Vec<(usize, usize)>,
    touched: Vec<usize>,
    remaining: usize,
}

impl Search {
    fn new(area: usize) -> Self {
        Self {
            queue: BinaryHeap::new(),
            cost: vec![u32::MAX; 4 * area + 1],
            previous: vec![(0, 0); 4 * area + 1],
            touched: Vec::new(),
            remaining: 0,
        }
    }

    fn relax(&mut self, state: usize, cost: u32, from: usize, exit: usize) {
        if self.cost[state] <= cost {
            return;
        }
        if self.cost[state] == u32::MAX {
            self.touched.push(state);
        }
        self.cost[state] = cost;
        self.previous[state] = (from, exit);
        self.queue.push(Reverse((cost, state)));
    }

    fn join(
        &mut self,
        board: &mut Board,
        fluid: usize,
        ports: &[usize],
        compact: bool,
        needs_branch: bool,
    ) -> Option<()> {
        self.queue.clear();
        for i in self.touched.drain(..) {
            self.cost[i] = u32::MAX;
        }
        for &start in ports {
            self.relax(start, 0, usize::MAX, 0);
        }
        let root = board.cells.len() * 4;
        let mut end = loop {
            let Reverse((cost, state)) = self.queue.pop()?;
            if self.cost[state] != cost {
                continue;
            }
            self.remaining = self.remaining.checked_sub(1)?;
            if state == root {
                if let Some(inlet) = board.inlets.get_mut(fluid - 1) {
                    *inlet = Some(self.previous[state].1 / board.width);
                }
                break state;
            }
            let (p, face) = (state / 4, state % 4);
            let cell = &board.cells[p];
            if cell.owner == fluid && cell.openings & (1 << face) != 0 {
                break state;
            }
            if cell.accepts(fluid, ALL) {
                for d in 0..4 {
                    if d != face
                        && let Some(next) = board.next(p, d, fluid)
                    {
                        self.relax(next, cost + 2, state, p);
                    }
                }
            }
            let axis = 1 << (face % 2);
            if cell.tunnels & axis != 0 || !cell.accepts(fluid, 1 << face) {
                continue;
            }
            let travel = face ^ 2;
            let mut q = p;
            for distance in 1..=board.span {
                let Some(next) = board.step(q, travel) else {
                    break;
                };
                q = next;
                if board.cells[q].tunnels & axis != 0 {
                    break;
                }
                if board.cells[q].accepts(fluid, 1 << travel)
                    && let Some(next) = board.next(q, travel, fluid)
                {
                    // A single direct tunnel from a machine to the root
                    // port has no exposed pipe to tap for a later consumer.
                    if next == root && needs_branch && self.previous[state].0 == usize::MAX {
                        continue;
                    }
                    // Prefer a short surface run for a shared trunk. The
                    // compact trial favours leaving more arm slots free.
                    let extra = if compact { 5 } else { 3 + distance as u32 * 2 };
                    self.relax(next, cost + extra, state, q);
                }
            }
        };
        while self.previous[end].0 != usize::MAX {
            let (state, exit) = self.previous[end];
            board.apply(state, exit, fluid)?;
            end = state;
        }
        Some(())
    }
}

pub(super) fn route(
    grid: &mut GridBuilder,
    consumers: &[Consumer<'_>],
    width: i32,
    height: i32,
    fluids: &[(String, f64)],
    meta: &FluidPortRegistry,
    _options: &LayoutOptions,
) -> Option<Vec<FluidLaneSummary>> {
    if fluids.is_empty() {
        return consumers
            .iter()
            .all(|c| c.node.fluid_inputs.is_empty())
            .then(Vec::new);
    }
    let mut base = Board::new(grid, width, height, fluids.len(), meta)?;
    let mut goals = vec![Vec::new(); fluids.len()];
    for c in consumers {
        let node = c.node;
        let (w, h) = node.footprint;
        for (i, (name, _)) in node.fluid_inputs.iter().enumerate() {
            let f = fluids.iter().position(|(n, _)| n == name)?;
            let candidates = base.register(
                f + 1,
                meta.recipe_ports(&node.machine, &node.recipe, name, FluidPortKind::Input, i)
                    .into_iter()
                    .map(|port| {
                        external_pipe_tile_mirrored(
                            c.x,
                            c.y,
                            w,
                            h,
                            c.direction,
                            c.mirror,
                            &meta.ports_for(&node.machine)[port],
                        )
                    }),
            )?;
            goals[f].push(candidates);
        }
    }
    for group in &mut goals {
        if group.is_empty() {
            return None;
        }
        group.sort_by_key(|ports| ports.iter().map(|&s| ((s / 4) % base.width, s / 4)).min());
    }

    let mut search = Search::new(base.cells.len());
    let mut best = None;
    let mut size = usize::MAX;
    for compact in [false, true] {
        for reverse in [false, true].into_iter().take(fluids.len().min(2)) {
            let mut board = base.clone();
            // Bound the total number of settled states across all taps.
            search.remaining = (20 * board.cells.len()).min(32_768);
            if !(0..goals.len()).all(|k| {
                let i = if reverse { goals.len() - k - 1 } else { k };
                let needs_branch = goals[i].len() > 1;
                goals[i].iter().all(|g| {
                    search
                        .join(&mut board, i + 1, g, compact, needs_branch)
                        .is_some()
                })
            }) {
                continue;
            }
            let n = board.cells.iter().filter(|c| c.owner != 0).count();
            if n < size {
                size = n;
                best = Some(board);
            }
        }
    }

    best?.finish(grid, fluids)
}

/// The root of an internal tree is a physical fluidbox, not an extra
/// inlet on the boundary. Join the first pair together so either end
/// can be a pipe-to-ground when no surface path leaves its machine.
fn tree(
    board: &mut Board,
    search: &mut Search,
    fluid: usize,
    taps: &[Vec<usize>],
    reverse: bool,
    compact: bool,
) -> Result<(), usize> {
    let at = |n| if reverse { taps.len() - n - 1 } else { n };
    let internal = fluid > board.inlets.len();
    if internal {
        for &s in &taps[at(0)] {
            board.cells[s / 4].root |= 1 << (s % 4);
        }
    }
    for n in usize::from(internal)..taps.len() {
        let i = at(n);
        search
            .join(board, fluid, &taps[i], compact, taps.len() > n + 1)
            .ok_or(i)?;
        if internal && n == 1 {
            for &s in &taps[at(0)] {
                board.cells[s / 4].root = 0;
            }
        }
    }
    Ok(())
}

/// Build one shared tree per material for both producers and consumers.
/// Only imported fluids get an external connector. The grid isn't touched
/// until all trees have succeeded together.
pub(super) fn route_network(
    grid: &mut GridBuilder,
    plan: &crate::BusPlan,
    report: &crate::LayoutReport,
    width: i32,
    height: i32,
    meta: &FluidPortRegistry,
) -> Result<Vec<FluidLaneSummary>, String> {
    use FluidPortKind::{Input, Output};
    let inputs = &plan.external_fluids;
    let mut names: Vec<_> = inputs.iter().map(|(s, _)| s.as_str()).collect();
    for branch in &plan.branches {
        for (key, _) in &branch.fluid_outputs {
            if !names.contains(&key.as_str()) {
                names.push(key);
            }
        }
    }
    if names.is_empty() && plan.branches.iter().all(|b| b.fluid_inputs.is_empty()) {
        return Ok(Vec::new());
    }
    let mut base = Board::new(grid, width, height, inputs.len(), meta)
        .ok_or("管网范围过大或西侧缺少可用的流体接口")?;
    let mut taps = vec![Vec::new(); names.len()];
    let mut floor = height;
    for (b, area) in plan.branches.iter().zip(&report.branch_layouts) {
        if b.fluid_inputs.is_empty() && b.fluid_outputs.is_empty() {
            continue;
        }
        let mut count = 0;
        for e in grid
            .entities
            .iter()
            .filter(|e| e.name == b.machine && area.contains_machine(e.position.x, e.position.y))
        {
            count += 1;
            let dir = e
                .direction
                .and_then(Direction::from_u8)
                .unwrap_or(Direction::North);
            let (w, h) = b.footprint;
            let size = if matches!(dir, Direction::East | Direction::West) {
                (h, w)
            } else {
                (w, h)
            };
            let (x, y, w, h) = crate::verify::top_left(e, size);
            floor = floor.min(y);
            for (kind, list) in [(Input, &b.fluid_inputs), (Output, &b.fluid_outputs)] {
                for (slot, (name, _)) in list.iter().enumerate() {
                    let f = names
                        .iter()
                        .position(|&key| key == name)
                        .ok_or_else(|| format!("{} 的 {name} 缺少供给", b.recipe))?;
                    let ports = meta.recipe_ports(&e.name, &b.recipe, name, kind, slot);
                    let tiles = ports.into_iter().map(|id| {
                        external_pipe_tile_mirrored(
                            x,
                            y,
                            w,
                            h,
                            dir,
                            e.mirror.unwrap_or(false),
                            &meta.ports_for(&e.name)[id],
                        )
                    });
                    let candidates = base.register(f + 1, tiles.clone()).ok_or_else(|| {
                        format!(
                            "{} ({x},{y}) 的 {name} {kind:?} 管口不可用 {:?}",
                            b.recipe,
                            tiles.collect::<Vec<_>>()
                        )
                    })?;
                    taps[f].push(candidates);
                }
            }
        }
        if count != b.machine_count {
            return Err(format!(
                "{} 的管网只找到 {count}/{} 台设备",
                b.recipe, b.machine_count
            ));
        }
    }
    for (i, group) in taps.iter_mut().enumerate() {
        if group.len() + usize::from(i < inputs.len()) < 2 {
            return Err(format!("{} 缺少配对流体口", names[i]));
        }
        group.sort_by_key(|options| {
            let tile = options[0] / 4;
            (tile % base.width, tile / base.width)
        });
    }
    let mut search = Search::new(base.cells.len());
    let mut order: Vec<_> = (0..names.len()).collect();
    let mixed: Vec<_> = inputs
        .iter()
        .enumerate()
        .filter(|(_, (name, _))| crate::layout::fluid_control::local_source(plan, name).is_some())
        .map(|(i, _)| i + 1)
        .collect();
    let mut failure = String::new();
    for attempt in 0..12 {
        if attempt == 4 {
            order.sort_by_key(|&i| Reverse(taps[i].len()));
        }
        if attempt == 8 {
            order.sort_unstable();
        }
        if attempt % 2 == 1 {
            order.reverse();
        }
        let mut board = base.clone();
        if attempt < 8 {
            board.inlet_floor = floor.max(0) as usize;
        }
        if mixed
            .iter()
            .any(|&f| board.pump_inlet(f, attempt % 2 == 0).is_none())
        {
            failure = "混合源管网缺少外供泵及管道传感器空间".into();
            continue;
        }
        search.remaining = (board.cells.len() * 20).clamp(32_768, 262_144);
        let mut success = true;
        for &i in &order {
            let reverse = attempt % 4 >= 2 && i >= inputs.len();
            if let Err(tap) = tree(
                &mut board,
                &mut search,
                i + 1,
                &taps[i],
                reverse,
                attempt < 4 || attempt >= 8,
            ) {
                let pos = taps[i][tap][0] / 4;
                failure = format!(
                    "{} 无法接入管网，管口 ({}, {})，剩余搜索预算 {}",
                    names[i],
                    pos % base.width,
                    pos / base.width,
                    search.remaining
                );
                success = false;
                break;
            }
        }
        if success {
            return board
                .finish(grid, inputs)
                .ok_or_else(|| "管道落位冲突".into());
        }
    }
    Err(failure)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        Blueprint,
        dense::{
            Assembly,
            demand::{
                extract,
                tests::{DATA, scenario},
            },
            pack::Row,
        },
        schema::BlueprintEntity,
        topology::verify_transport,
    };

    // West-facing chemical plants expose water and petroleum gas at
    // opposite corners. Alternate the mirror to share each inner pair.
    fn sulfur(count: i32, x: i32, wall: Option<i32>) -> Option<(Assembly, Blueprint)> {
        let (store, meta) = &*DATA;
        let (factory, status) = scenario("chemical-plant", &[("sulfur", f64::from(count))]);
        let demand = extract(&factory, &status, store, meta, &Default::default()).unwrap();
        let options = LayoutOptions::default();
        let mut a = Assembly::new("sulfur", &demand);
        let node = &demand.nodes[0];
        let direction = Direction::West;
        let mut plants = Vec::new();
        for i in 0..count {
            let (y, mirror) = (3 * i, i % 2 == 1);
            let row = Row {
                node,
                x: vec![x],
                y,
                share: 1. / f64::from(count),
            };
            a.group(&row, 0, Some(direction), mirror).unwrap();
            plants.push(Consumer {
                node,
                x,
                y,
                direction,
                mirror,
            });
        }
        if let Some(col) = wall {
            let spec = options.effective_belt_spec();
            for y in 0..3 * count {
                a.grid
                    .place_belt_spec(&spec, col, y, Direction::South)
                    .unwrap();
            }
        }
        let before = a.grid.entities.len();
        let Some(lanes) = route(
            &mut a.grid,
            &plants,
            x + 3,
            3 * count,
            &demand.fluids,
            meta,
            &options,
        ) else {
            assert_eq!(a.grid.entities.len(), before);
            return None;
        };
        assert_eq!(lanes.len(), 2);
        a.report.bus_fluid_lanes = lanes;
        let mut bp = Blueprint::new("sulfur", None, vec![]);
        bp.entities = std::mem::take(&mut a.grid.entities);
        let check = verify_transport(&bp, Some((&a.plan, &a.report)), meta, &options);
        assert!(check.fluids.is_empty(), "{:?}", check.fluids);
        Some((a, bp))
    }

    fn ice_and_sulfur(ice: f64) -> (Blueprint, crate::BusPlan, crate::LayoutReport) {
        let (store, meta) = &*DATA;
        let (factory, status) = scenario(
            "chemical-plant",
            &[("ice-melting", ice), ("sulfur", 2. / 3.)],
        );
        let plan = crate::extract::extract_bus_plan(
            &factory,
            &status,
            store,
            meta,
            &Default::default(),
            15.,
        )
        .unwrap();
        let options = LayoutOptions::default();
        let mut grid = GridBuilder::new();
        let mut layout = crate::LayoutReport::default();
        let (width, height) = (12, 7);
        // A continuous belt wall separates the two machines. Both the
        // imported gas and the internal water must run underneath.
        for y in 0..height {
            grid.place_belt_spec(&options.effective_belt_spec(), 6, y, Direction::South)
                .unwrap();
        }
        for b in &plan.branches {
            let x = if b.recipe == "ice-melting" { 1 } else { 8 };
            grid.place_rect(&b.machine, x, 2, 3, 3, Some(Direction::West), |e| {
                e.recipe = Some(b.recipe.clone())
            })
            .unwrap();
            layout
                .branch_layouts
                .push(crate::layout::BranchLayoutSummary {
                    recipe: b.recipe.clone(),
                    machine: b.machine.clone(),
                    machine_count: 1,
                    exact_machines: b.exact_machines,
                    beacon_count: 0,
                    x_start: x,
                    x_end: x + 2,
                    rotated: false,
                    machine_rows: Some((2, 4)),
                    is_double_row: false,
                    used_free_routing: false,
                });
        }
        layout.bus_fluid_lanes =
            route_network(&mut grid, &plan, &layout, width, height, meta).unwrap();
        let mut bp = Blueprint::new("internal water", None, vec![]);
        bp.entities = grid.entities;
        layout.dense = true;
        crate::layout::fluid_control::attach_imports(&mut bp, &mut layout, &plan, meta).unwrap();
        (bp, plan, layout)
    }

    #[test]
    fn internal_water_crosses_a_belt_without_creating_an_import() {
        let (mut bp, plan, layout) = ice_and_sulfur(1.);
        let meta = &DATA.1;
        let options = LayoutOptions::default();
        assert!(layout.fluid_controls.is_empty());
        assert!(bp.entities.iter().all(|e| e.name != "pump"));
        assert_eq!(layout.bus_fluid_lanes.len(), 1);
        assert_eq!(layout.bus_fluid_lanes[0].fluid, "petroleum-gas");
        assert!(layout.bus_fluid_lanes[0].y >= 2);
        let verify =
            |bp: &Blueprint| verify_transport(bp, Some((&plan, &layout)), meta, &options).fluids;
        assert_eq!(verify(&bp), Vec::<String>::new());
        bp.entities.retain(|e| e.name != "pipe-to-ground");
        assert!(verify(&bp).iter().any(|s| s.contains("water")));
    }

    #[test]
    fn a_mixed_water_inlet_requires_a_pump_reading_its_downstream_segment() {
        let (bp, plan, layout) = ice_and_sulfur(0.5);
        let options = LayoutOptions::default();
        let meta = &DATA.1;
        assert_eq!(layout.fluid_controls.len(), 1);
        let control = &layout.fluid_controls[0];
        assert_eq!(control.fluid, "water");
        assert!(!control.reserve_input);
        assert!(
            verify_transport(&bp, Some((&plan, &layout)), meta, &options)
                .fluids
                .is_empty()
        );
        let check = |bp: &Blueprint, layout: &crate::LayoutReport| {
            let ids = bp
                .entities
                .iter()
                .enumerate()
                .map(|(i, e)| (e.entity_number, i))
                .collect();
            let mut errors = Vec::new();
            crate::layout::fluid_control::verify(
                bp,
                layout,
                &plan,
                meta,
                &options,
                &ids,
                &mut errors,
            );
            errors
        };
        assert!(check(&bp, &layout).is_empty());
        let mut broken = bp.clone();
        broken.wires.clear();
        assert!(!check(&broken, &layout).is_empty());
        let mut reversed = bp.clone();
        reversed
            .entities
            .iter_mut()
            .find(|e| e.entity_number == control.gate)
            .unwrap()
            .direction = Some(Direction::West.as_u8());
        assert!(!check(&reversed, &layout).is_empty());
        let mut hidden = layout.clone();
        hidden.fluid_controls.clear();
        assert!(!check(&bp, &hidden).is_empty());
    }

    #[test]
    fn mirrored_plant_inputs_stay_separate_until_bridged_with_a_pipe() {
        let (a, mut bp) = sulfur(4, 2, None).unwrap();
        let [lo, hi] = std::array::from_fn(|i| a.report.bus_fluid_lanes[i].y);
        assert!(lo.abs_diff(hi) >= 2);
        // A real bridge immediately outside the two inlets must be detected.
        for y in lo.min(hi)..=lo.max(hi) {
            bp.entities.push(BlueprintEntity::new(
                bp.entities.len() as u32 + 1,
                "pipe",
                -0.5,
                y as f64 + 0.5,
            ));
        }
        let check = verify_transport(
            &bp,
            Some((&a.plan, &a.report)),
            &DATA.1,
            &LayoutOptions::default(),
        );
        assert!(check.fluids.iter().any(|e| e.contains("管网混接")));
    }

    #[test]
    fn underground_ends_connect_directly_to_both_ports_across_a_belt() {
        let (a, bp) = sulfur(1, 3, Some(1)).unwrap();
        assert_eq!(
            bp.entities
                .iter()
                .filter(|e| e.name == "pipe-to-ground")
                .count(),
            4
        );
        for lane in a.report.bus_fluid_lanes {
            assert_eq!(lane.path, [(0, lane.y)]);
        }
    }

    #[test]
    fn buried_crossings_without_room_for_a_branch_leave_the_grid_intact() {
        assert!(sulfur(2, 3, Some(1)).is_none());
    }
}
