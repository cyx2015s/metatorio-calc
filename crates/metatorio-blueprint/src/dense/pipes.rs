//! Grow an independent pipe tree for each external fluid. Search states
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
}

impl Board {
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
        if let Some(q) = self.step(p, d) {
            let c = &self.cells[q];
            return (!c.blocked && (c.owner == 0 || c.owner == fluid)).then_some(4 * q + (d ^ 2));
        }
        (d == WEST
            && self.inlets[fluid - 1].is_none()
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
        let west = board.cells.len() * 4;
        let mut end = loop {
            let Reverse((cost, state)) = self.queue.pop()?;
            if self.cost[state] != cost {
                continue;
            }
            self.remaining = self.remaining.checked_sub(1)?;
            if state == west {
                board.inlets[fluid - 1] = Some(self.previous[state].1 / board.width);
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
                    // A single direct tunnel from a machine to the west
                    // edge has no exposed pipe to tap for a later consumer.
                    if next == west && needs_branch && self.previous[state].0 == usize::MAX {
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
    if width <= 0 || height <= 0 || width.checked_mul(height)? > 160_000 {
        return None;
    }
    let index = |x, y| {
        ((0..width).contains(&x) && (0..height).contains(&y)).then(|| (y * width + x) as usize)
    };
    let mut base = Board {
        width: width as usize,
        cells: vec![Cell::default(); (width * height) as usize],
        span: meta.underground_pipe_span(),
        inlets: vec![None; fluids.len()],
    };
    for ((x, y), _) in grid.belt_obstacles() {
        if let Some(i) = index(x, y) {
            base.cells[i].blocked = true;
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
    if entries < fluids.len() {
        return None;
    }
    let mut goals = vec![Vec::new(); fluids.len()];
    for c in consumers {
        let node = c.node;
        let (w, h) = node.footprint;
        for (i, (name, _)) in node.fluid_inputs.iter().enumerate() {
            let f = fluids.iter().position(|(n, _)| n == name)?;
            let mut candidates = Vec::new();
            for port in
                meta.recipe_ports(&node.machine, &node.recipe, name, FluidPortKind::Input, i)
            {
                let ((x, y), outward) = external_pipe_tile_mirrored(
                    c.x,
                    c.y,
                    w,
                    h,
                    c.direction,
                    c.mirror,
                    &meta.ports_for(&node.machine)[port],
                );
                let Some(p) = index(x, y) else { continue };
                let cell = &mut base.cells[p];
                if cell.blocked {
                    continue;
                }
                let d = usize::from(outward.opposite().as_u8() / 4);
                if cell.contact[d] != 0 && cell.contact[d] != f + 1 {
                    return None;
                }
                cell.contact[d] = f + 1;
                candidates.push(4 * p + d);
            }
            if candidates.is_empty() {
                return None;
            }
            if let [only] = candidates.as_slice() {
                base.cells[only / 4].required |= 1 << (only % 4);
            }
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

    let board = best?;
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
        for (i, cell) in board.cells.iter().enumerate() {
            if cell.owner == 0 {
                continue;
            }
            let x = i as i32 % width;
            let y = i as i32 / width;
            if cell.openings == ALL {
                g.place_pipe(x, y)?;
            } else {
                g.place_pipe_to_ground(x, y, DIRECTIONS[cell.openings.trailing_zeros() as usize])?;
            }
        }
        Ok(())
    })
    .ok()?;
    Some(lanes)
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
