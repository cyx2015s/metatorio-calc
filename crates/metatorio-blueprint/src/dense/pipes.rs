//! Grow an independent pipe tree for each fluid. Search states
//! describe a tile and the face that must open towards the preceding tile.
//! This lets an underground end touch a machine or the boundary directly.
use std::cmp::Reverse;
use std::collections::BinaryHeap;

use super::demand::Node;
use crate::{
    FluidPortKind, FluidPortRegistry, LayoutOptions,
    fluid_ports::external_pipe_tile_mirrored,
    layout::{GridBuilder, ProductionPort},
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
    // Linear tile index, one per external supply or outlet. Either may use
    // the north/south edge to avoid long detours around the machines.
    terminals: Vec<Option<usize>>,
    vertical: bool,
    underground: Vec<(usize, usize, usize)>,
    pumps: Vec<(usize, Direction)>,
    headers: Vec<usize>,
    inlet_floor: usize,
    // Horizontal bounds of each connected tree. Used as an admissible
    // distance bound for A* on wide factory floors.
    extent: Vec<(usize, usize)>,
}

impl Board {
    fn new(
        grid: &GridBuilder,
        width: i32,
        height: i32,
        terminals: usize,
        side_ports: bool,
        meta: &FluidPortRegistry,
    ) -> Option<Self> {
        if width <= 0 || height <= 0 || width.checked_mul(height)? > super::MAX_AREA as i32 {
            return None;
        }
        let mut base = Board {
            width: width as usize,
            cells: vec![Cell::default(); (width * height) as usize],
            span: meta.underground_pipe_span(),
            terminals: vec![None; terminals],
            vertical: side_ports
                || (meta.pipeline_extent() > 0 && width > meta.pipeline_extent() - 8),
            underground: Vec::new(),
            pumps: Vec::new(),
            headers: Vec::new(),
            inlet_floor: 0,
            extent: vec![],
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
        if entries < terminals && !base.vertical {
            return None;
        }
        Some(base)
    }

    // With one pump, its west face is the terminal. For a larger
    // transfer, put all the pumps between a common header on the west
    // edge and a line of sensors inside. Keep the two segments separate:
    // the router may join the inner pipes but never the header.
    fn pump_terminal(
        &mut self,
        fluid: usize,
        dir: Direction,
        count: usize,
        reverse: bool,
    ) -> Option<()> {
        let shift = usize::from(count > 1);
        let height = self.cells.len() / self.width;
        if self.width < 3 + shift || count == 0 || count > height {
            return None;
        }
        let last = height - count;
        for i in self.inlet_floor..=last {
            let y = if reverse {
                last - i + self.inlet_floor
            } else {
                i
            };
            let p = y * self.width;
            if self.terminals.iter().flatten().any(|&other| {
                let v = other / self.width;
                v + 1 >= y && v <= y + count
            }) || (0..count).any(|j| {
                let q = p + j * self.width;
                self.cells[q..q + shift + 2]
                    .iter()
                    .any(|c| c.blocked || c.contact != [0; 4])
                    || !self.cells[q + shift + 2].accepts(fluid, ALL)
            }) {
                continue;
            }
            for j in 0..count {
                let q = p + j * self.width;
                if shift > 0 {
                    self.headers.push(q);
                    self.cells[q].blocked = true;
                }
                let at = q + shift;
                self.emit(at + 2, fluid, ALL)?;
                self.cells[at].blocked = true;
                self.cells[at + 1].blocked = true;
                self.pumps.push((at, dir));
            }
            if shift > 0 {
                for guard in [y.checked_sub(1), Some(y + count)]
                    .into_iter()
                    .flatten()
                    .filter(|&v| v < height)
                {
                    self.cells[guard * self.width].blocked = true;
                }
            }
            self.terminals[fluid - 1] = Some(p);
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

    // Leaving a machine's only port empty does not preserve its
    // connectivity. A foreign pipe on an adjacent tile can forbid the
    // surface junction needed to turn away from an obstacle. Reserve
    // just the facing openings. A hood facing away, a crossing below,
    // or another connection to the same fluid remains legal.
    fn reserve_turns(&mut self, taps: &[Vec<Vec<usize>>]) {
        for (i, group) in taps.iter().enumerate() {
            let fluid = i + 1;
            for choices in group {
                let [start] = choices.as_slice() else {
                    continue;
                };
                let tile = start / 4;
                if !self.cells[tile].accepts(fluid, ALL) {
                    continue;
                }
                for d in 0..4 {
                    if let Some(q) = self.step(tile, d)
                        && self.cells[q].required == 0
                        && self.cells[q].contact[d ^ 2] == 0
                    {
                        self.cells[q].contact[d ^ 2] = fluid;
                    }
                }
            }
        }
    }

    fn finish(
        &self,
        grid: &mut GridBuilder,
        fluids: &[(String, f64)],
        devices: &crate::PipeFamily,
    ) -> Option<Vec<ProductionPort>> {
        let board = self;
        let width = self.width as i32;
        let lanes = fluids
            .iter()
            .enumerate()
            .map(|(i, (name, rate))| {
                let p = board.terminals[i]?;
                let x = (p % board.width) as i32;
                let y = (p / board.width) as i32;
                Some(ProductionPort {
                    resource: name.clone(),
                    x,
                    y,
                    side: if x == 0 {
                        Direction::West
                    } else if y == 0 {
                        Direction::North
                    } else {
                        Direction::South
                    },
                    rate: rate.abs(),
                    output: rate.is_sign_negative(),
                })
            })
            .collect::<Option<Vec<_>>>()?;
        let surface = devices.pipe_name()?;
        if !board.pumps.is_empty() && devices.pump_name().is_none() {
            return None;
        }
        if devices.underground_pipe_name().is_none()
            && board
                .cells
                .iter()
                .any(|cell| cell.owner != 0 && cell.openings != ALL)
        {
            return None;
        }
        grid.place_belt_batch(|g| {
            for &p in &board.headers {
                g.place_pipe(surface, (p % board.width) as i32, (p / board.width) as i32)?;
            }
            for &(at, dir) in &board.pumps {
                g.place_pump(
                    devices.pump_name().expect("checked pumps"),
                    (at % board.width) as i32,
                    (at / board.width) as i32,
                    dir,
                )?;
            }
            for (i, cell) in board.cells.iter().enumerate() {
                if cell.owner == 0 {
                    continue;
                }
                let x = i as i32 % width;
                let y = i as i32 / width;
                if cell.openings == ALL {
                    g.place_pipe(surface, x, y)?;
                } else {
                    g.place_pipe_to_ground(
                        devices
                            .underground_pipe_name()
                            .expect("routed within selected span"),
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
        if self.extent.len() <= fluid {
            self.extent.resize(fluid + 1, (usize::MAX, 0));
        }
        let span = &mut self.extent[fluid];
        span.0 = span.0.min(pos % self.width);
        span.1 = span.1.max(pos % self.width);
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
        if p / self.width == exit / self.width {
            self.underground.push((fluid, p.min(exit), p.max(exit)));
        }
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

    /// Divide a long horizontal tree at an underground span. The two
    /// replacement hoods expose only the pump, so even a nearby pipe
    /// cannot bypass it. The normal graph check independently validates
    /// direction, flow across every cut and the new segment lengths.
    fn relay(
        &mut self,
        fluid: usize,
        limit: usize,
        capacity: f64,
        loads: &[(usize, f64)],
    ) -> Option<()> {
        let Some(&(mut left, right)) = self.extent.get(fluid) else {
            return Some(());
        };
        if limit == 0 || left >= right || right - left + 1 <= limit {
            return Some(());
        }
        let reach = limit.checked_sub(8)?;
        // A pump on a side branch can leave a second, still overlong
        // path intact. Only use cross sections whose sole horizontal
        // connection is the span being split.
        let mut crossings = vec![0i32; self.width];
        for &(f, from, to) in &self.underground {
            if f == fluid {
                crossings[from % self.width] += 1;
                crossings[to % self.width] -= 1;
            }
        }
        let mut active = 0;
        for v in &mut crossings {
            active += *v;
            *v = active;
        }
        for line in self.cells.chunks_exact(self.width) {
            for x in left..right {
                if line[x].owner == fluid
                    && line[x].openings & 2 != 0
                    && line[x + 1].owner == fluid
                    && line[x + 1].openings & 8 != 0
                {
                    crossings[x] += 1;
                }
            }
        }
        while right - left + 1 > reach {
            let mut best = None;
            for &(owner, from, to) in &self.underground {
                if owner != fluid || to - from < 5 {
                    continue;
                }
                for start in from + 1..=to - 4 {
                    let x = start % self.width;
                    if crossings[x + 1] != 1
                        || x <= left
                        || x > left + reach
                        || best.is_some_and(|(prev, _, _)| prev >= x)
                    {
                        continue;
                    }
                    if self.cells[start..start + 4]
                        .iter()
                        .any(|c| c.blocked || c.owner != 0 || c.contact != [0; 4])
                    {
                        continue;
                    }
                    let flow = loads
                        .iter()
                        .filter(|(pos, _)| *pos <= x)
                        .map(|(_, v)| v)
                        .sum::<f64>();
                    if flow.abs() <= 1e-7 || flow.abs() > capacity + 1e-7 {
                        continue;
                    }
                    let dir = if flow > 0. {
                        Direction::East
                    } else {
                        Direction::West
                    };
                    best = Some((x, start, dir));
                }
            }
            let (x, at, dir) = best?;
            self.emit(at, fluid, 1 << 1)?;
            self.emit(at + 3, fluid, 1 << 3)?;
            self.cells[at + 1].blocked = true;
            self.cells[at + 2].blocked = true;
            self.pumps.push((at + 1, dir));
            left = x + 3;
        }
        Some(())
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
        let x = p % self.width;
        let y = p / self.width;
        let open = match d {
            WEST => y >= self.inlet_floor,
            0 | 2 => self.vertical && x >= 2 && x + 2 < self.width,
            _ => false,
        };
        (open
            && self.terminals.get(fluid - 1).is_some_and(Option::is_none)
            && self
                .terminals
                .iter()
                .flatten()
                .all(|&q| x.abs_diff(q % self.width) + y.abs_diff(q / self.width) > 1))
        .then_some(4 * self.cells.len())
    }
}

// Only clear reached states between contacts. Typical taps are a couple
// of tiles apart even when the factory has thousands of occupied cells.
struct Search {
    queue: BinaryHeap<Reverse<(u32, u32, usize)>>,
    goal: Option<(usize, usize, usize, u32, u32)>,
    root_span: Option<(usize, usize)>,
    surface_taps: bool,
    cost: Vec<u32>,
    previous: Vec<(usize, usize)>,
    touched: Vec<usize>,
    remaining: usize,
}

impl Search {
    fn new(area: usize) -> Self {
        Self {
            queue: BinaryHeap::new(),
            goal: None,
            root_span: None,
            surface_taps: false,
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
        let h = if let Some((left, right, width, num, den)) = self.goal
            && state + 1 != self.cost.len()
        {
            let x = state / 4 % width;
            (left.saturating_sub(x) + x.saturating_sub(right)) as u32 * num / den
        } else {
            0
        };
        self.queue.push(Reverse((cost + h, cost, state)));
    }

    fn join(
        &mut self,
        board: &mut Board,
        fluid: usize,
        ports: &[usize],
        compact: bool,
        needs_branch: bool,
    ) -> Option<()> {
        let mut excluded = Vec::new();
        for _ in 0..8 {
            let end = self.connect(board, fluid, ports, compact, needs_branch, &excluded)?;
            let mut steps = Vec::new();
            let mut at = end;
            while self.previous[at].0 != usize::MAX {
                let step = self.previous[at];
                steps.push(step);
                at = step.0;
            }
            if let Some(edge) = Self::conflict(&steps, board.width) {
                excluded.push(edge);
                continue;
            }
            if end == 4 * board.cells.len()
                && let Some(inlet) = board.terminals.get_mut(fluid - 1)
            {
                *inlet = Some(self.previous[end].1);
            }
            for (state, exit) in steps {
                board.apply(state, exit, fluid)?;
            }
            return Some(());
        }
        None
    }

    // The last face alone doesn't encode where a pipe-to-ground began.
    // A short turn can double back onto its hood, or a second tunnel can
    // overlap the first along the same axis. Reject the offending span
    // before changing the board and try a different length or direction.
    fn conflict(steps: &[(usize, usize)], width: usize) -> Option<(usize, usize)> {
        let mut endpoints = std::collections::BTreeMap::new();
        let mut tunnels = std::collections::BTreeSet::new();
        for &step @ (state, exit) in steps {
            let pos = state / 4;
            if let Some(other) = endpoints.insert(pos, step) {
                return Some(if pos != exit { step } else { other });
            }
            if pos == exit {
                continue;
            }
            if endpoints.insert(exit, step).is_some() {
                return Some(step);
            }
            let stride = if state % 2 == 0 { width } else { 1 };
            for tile in (pos.min(exit)..=pos.max(exit)).step_by(stride) {
                if !tunnels.insert((tile, stride)) {
                    return Some(step);
                }
            }
        }
        None
    }

    fn connect(
        &mut self,
        board: &Board,
        fluid: usize,
        ports: &[usize],
        compact: bool,
        needs_branch: bool,
        excluded: &[(usize, usize)],
    ) -> Option<usize> {
        self.queue.clear();
        for i in self.touched.drain(..) {
            self.cost[i] = u32::MAX;
        }
        // Each surface step costs two. A tunnel skips at most span+1
        // steps in total. For short taps keep the old queue ordering.
        self.goal = None;
        if board.width > 128 {
            let target = if board.terminals.get(fluid - 1).is_some_and(Option::is_none) {
                (!board.vertical).then_some((0, 0))
            } else {
                board
                    .extent
                    .get(fluid)
                    .copied()
                    .filter(|(x, y)| x <= y)
                    .or(self.root_span)
            };
            if let Some((lo, hi)) = target {
                let den = board.span.max(0) as u32 + 1;
                let distant = ports.iter().all(|&p| {
                    let x = p / 4 % board.width;
                    lo.saturating_sub(x) + x.saturating_sub(hi) > 128
                });
                self.goal = Some((
                    lo,
                    hi,
                    board.width,
                    if distant {
                        if compact { 9.min(3 * den) } else { 3 * den }
                    } else if compact {
                        5.min(2 * den)
                    } else {
                        2 * den
                    },
                    den,
                ));
            }
        }
        for &start in ports {
            self.relax(start, 0, usize::MAX, 0);
        }
        let root = board.cells.len() * 4;
        // Preserve a surface tile for a later branch. A chain of
        // adjacent underground hoods has no exposed junction.
        let branch = self.surface_taps
            && needs_branch
            && (board.terminals.get(fluid - 1).is_some_and(Option::is_none)
                || self.root_span.is_some());
        loop {
            let Reverse((_, cost, state)) = self.queue.pop()?;
            if self.cost[state] != cost {
                continue;
            }
            self.remaining = self.remaining.checked_sub(1)?;
            if state == root {
                return Some(state);
            }
            let (p, face) = (state / 4, state % 4);
            let cell = &board.cells[p];
            if cell.owner == fluid && cell.openings & (1 << face) != 0 {
                return Some(state);
            }
            if cell.accepts(fluid, ALL) && !excluded.contains(&(state, p)) {
                for d in 0..4 {
                    if d != face
                        && let Some(next) = board.next(p, d, fluid)
                    {
                        self.relax(next, cost + 2, state, p);
                    }
                }
            }
            if branch && self.previous[state].0 == usize::MAX && cell.accepts(fluid, ALL) {
                continue;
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
                    && !excluded.contains(&(state, q))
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
        }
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
) -> Option<Vec<ProductionPort>> {
    if fluids.is_empty() {
        return consumers
            .iter()
            .all(|c| c.node.fluid_inputs.is_empty())
            .then(Vec::new);
    }
    meta.pipes.pipe_name()?;
    let mut base = Board::new(grid, width, height, fluids.len(), false, meta)?;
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

    best?.finish(grid, fluids, &meta.pipes)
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
    let internal = fluid > board.terminals.len();
    search.root_span = None;
    if internal {
        for &s in &taps[at(0)] {
            let x = s / 4 % board.width;
            search.root_span = Some(
                search
                    .root_span
                    .map_or((x, x), |(lo, hi)| (lo.min(x), hi.max(x))),
            );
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

pub(super) fn reserve_ports(
    grid: &GridBuilder,
    plan: &crate::FactoryPlan,
    report: &crate::LayoutReport,
    meta: &FluidPortRegistry,
    all: bool,
    mut reserve: impl FnMut((i32, i32)),
) {
    use FluidPortKind::{Input, Output};
    for (b, area) in plan.branches.iter().zip(&report.branch_layouts) {
        if b.fluid_inputs.is_empty() && b.fluid_outputs.is_empty() {
            continue;
        }
        for e in grid
            .entities
            .iter()
            .filter(|e| e.name == b.machine && area.contains_machine(e.position.x, e.position.y))
        {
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
            for (kind, list) in [(Input, &b.fluid_inputs), (Output, &b.fluid_outputs)] {
                for (slot, (name, _)) in list.iter().enumerate() {
                    let ports = meta.recipe_ports(&e.name, &b.recipe, name, kind, slot);
                    if !all && ports.len() != 1 {
                        continue;
                    }
                    for id in ports {
                        let (p, _) = external_pipe_tile_mirrored(
                            x,
                            y,
                            w,
                            h,
                            dir,
                            e.mirror.unwrap_or(false),
                            &meta.ports_for(&e.name)[id],
                        );
                        reserve(p);
                    }
                }
            }
        }
    }
}
/// Build one shared tree per material for both producers and consumers.
/// Only imported fluids get an external connector. The grid isn't touched
/// until all trees have succeeded together.
pub(super) fn route_network(
    grid: &mut GridBuilder,
    plan: &crate::FactoryPlan,
    report: &crate::LayoutReport,
    width: i32,
    height: i32,
    meta: &FluidPortRegistry,
) -> Result<Vec<ProductionPort>, String> {
    connect_network(grid, plan, report, width, height, meta, true)
}

// Individual machine placement tries pipes before belts. During those
// probes a failed route feeds back into the next placement. Reserving
// turns in that phase can make the first feasible but loose layout
// stop the search before a smaller, routable arrangement is sampled.
// Keep the extra retries for fixed banks with a restricted set of poses.
pub(super) fn connect_network(
    grid: &mut GridBuilder,
    plan: &crate::FactoryPlan,
    report: &crate::LayoutReport,
    width: i32,
    height: i32,
    meta: &FluidPortRegistry,
    protect_turns: bool,
) -> Result<Vec<ProductionPort>, String> {
    use FluidPortKind::{Input, Output};
    let terminals = plan.fluid_terminals();
    let mut names: Vec<_> = terminals.iter().map(|(s, _)| s.as_str()).collect();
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
    meta.pipes
        .pipe_name()
        .ok_or("缺少可用的四向管道或管道跨度限制")?;
    let side_ports = terminals.len() > plan.external_fluids.len();
    let mut base = Board::new(grid, width, height, terminals.len(), side_ports, meta)
        .ok_or("管网范围过大或缺少可用的流体接口")?;
    let mut taps = vec![Vec::new(); names.len()];
    let mut sensors = Vec::new();
    let mut loads = vec![Vec::new(); names.len()];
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
                    if matches!(kind, Input)
                        && crate::layout::fluid_control::reserve(plan, b, meta)
                            == Some(name.as_str())
                        && let [port] = candidates.as_slice()
                    {
                        sensors.push(port / 4);
                    }
                    let load = if matches!(kind, Output) {
                        list[slot].1
                    } else {
                        -list[slot].1
                    };
                    loads[f].push(((x + w / 2).max(0) as usize, load / b.machine_count as f64));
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
        if group.len() + usize::from(i < terminals.len()) < 2 {
            return Err(format!("{} 缺少配对流体口", names[i]));
        }
        group.sort_by_key(|options| {
            let tile = options[0] / 4;
            (tile % base.width, tile / base.width)
        });
    }
    let mut search = Search::new(base.cells.len());
    let mut order: Vec<_> = (0..names.len()).collect();
    let mixed: Vec<_> = terminals
        .iter()
        .enumerate()
        .filter_map(|(i, (name, rate))| {
            crate::layout::fluid_control::terminal_direction(plan, name, *rate)
                .or_else(|| {
                    (*rate > 0. && crate::layout::duty::utility_inlet(plan, name, meta))
                        .then_some(Direction::East)
                })
                .map(|dir| {
                    let count = crate::layout::fluid_control::pump_count(*rate, meta)
                        .ok_or("共用管网缺少可用的供料泵")?;
                    Ok::<_, String>((i + 1, dir, count))
                })
        })
        .collect::<Result<_, _>>()?;
    let mut failure = String::new();
    // A buried first contact can free the only corridor on an
    // unboosted floor, but leave no junction between nearby towers.
    // Preserve both alternatives for a net with multiple contacts.
    let boosted = plan.branches.iter().any(|b| b.beacon.is_some());
    // Even on a large field, a closed process may have a single
    // viable port between two towers. Try the underground approach too.
    let alternatives = (base.cells.len() < 32768 || !plan.item_cycles().is_empty())
        && taps.iter().any(|t| t.len() > 1);
    // Retry the compact trees with the machine turns protected only
    // after the ordinary orders fail. Do not discard a working route
    // that depends on an immediate underground connection.
    let ordinary = if alternatives { 24 } else { 12 };
    // A unique port needs its escape even on a large board. These
    // four retries do not require the second set of twelve tree walks.
    let extra = if protect_turns && names.len() > 1 && taps.iter().flatten().any(|t| t.len() == 1) {
        4
    } else {
        0
    };
    for trial in 0..ordinary + extra {
        let protected = trial >= ordinary;
        let attempt = if protected {
            8 + trial - ordinary
        } else {
            trial % 12
        };
        search.surface_taps = boosted != (!protected && trial >= 12);
        if attempt == 0 {
            order.sort_unstable();
        }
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
        // A hood directly on a competing inlet leaves no pipe to
        // measure. Preserve all probes even when relaxing the height
        // of the external manifold on the last routing attempts.
        for &tile in &sensors {
            board.cells[tile].required = ALL;
        }
        if protected {
            board.reserve_turns(&taps);
        }
        if attempt < 8 {
            board.inlet_floor = floor.max(0) as usize;
        }
        if mixed.iter().any(|&(f, dir, count)| {
            board
                .pump_terminal(f, dir, count, attempt % 2 == 0)
                .is_none()
        }) {
            failure = "共用管网缺少边界泵及管道传感器空间".into();
            continue;
        }
        search.remaining = (board.cells.len() * 20).clamp(32_768, 1_048_576);
        let mut success = true;
        for &i in &order {
            let reverse = attempt % 4 >= 2 && i >= terminals.len();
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
            let limit = meta.pipeline_extent().max(0) as usize;
            if limit > 0 && board.width > limit {
                for (i, takes) in loads.iter().enumerate() {
                    let mut rates = takes.clone();
                    if let Some((_, rate)) = terminals.get(i)
                        && let Some(p) = board.terminals[i]
                    {
                        rates.push((p % board.width, *rate));
                    }
                    if board
                        .relay(
                            i + 1,
                            limit,
                            meta.available_pump_capacity().unwrap_or(0.),
                            &rates,
                        )
                        .is_none()
                    {
                        failure = format!("{} 缺少可承载跨段流量的泵位", names[i]);
                        success = false;
                        break;
                    }
                }
                if !success {
                    continue;
                }
            }
            return board
                .finish(grid, &terminals, &meta.pipes)
                .ok_or_else(|| "管道落位冲突".into());
        }
    }
    Err(failure)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_tentative_tunnel_may_cross_but_not_reuse_an_axis_or_hood() {
        let east = (20 * 4 + 3, 26);
        let south = (3 * 4, 43);
        let west = (28 * 4 + 1, 24);
        let hood = (26 * 4, 26);
        assert_eq!(Search::conflict(&[east, south], 10), None);
        assert_eq!(Search::conflict(&[east, west], 10), Some(west));
        assert_eq!(Search::conflict(&[east, hood], 10), Some(east));
        assert_eq!(Search::conflict(&[hood, east], 10), Some(east));
    }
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

    #[test]
    fn reserve_only_faces_that_would_join_a_unique_machine_port() {
        let (_, meta) = &*DATA;
        let mut board = Board::new(&GridBuilder::new(), 9, 6, 0, false, meta).unwrap();
        let unique = board
            .register(1, [((2, 2), Direction::East)].into_iter())
            .unwrap();
        let options = board
            .register(
                2,
                [((6, 2), Direction::East), ((6, 4), Direction::East)].into_iter(),
            )
            .unwrap();
        let east = 2 * 9 + 3;
        let north = 9 + 2;
        let mut conflict = board.clone();
        conflict.emit(east, 2, ALL).unwrap();
        assert!(!conflict.cells[2 * 9 + 2].accepts(1, ALL));
        board.reserve_turns(&[vec![unique], vec![options]]);
        assert!(!board.cells[east].accepts(2, ALL));
        assert!(!board.cells[north].accepts(2, 1 << 2));
        assert!(board.cells[east].accepts(2, 1 << 1));
        assert!(board.cells[east].accepts(1, ALL));
        assert!(board.cells[2 * 9 + 7].accepts(1, ALL));
        assert!(board.cells.iter().all(|c| c.owner == 0 && c.tunnels == 0));
    }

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
        a.report.fluid_ports = lanes;
        let mut bp = Blueprint::new("sulfur", None, vec![]);
        bp.entities = std::mem::take(&mut a.grid.entities);
        let check = verify_transport(&bp, Some((&a.plan, &a.report)), meta, &options);
        assert!(check.fluids.is_empty(), "{:?}", check.fluids);
        Some((a, bp))
    }

    fn ice_and_sulfur(
        ice: f64,
        sulfur: f64,
        pumps: usize,
    ) -> (Blueprint, crate::FactoryPlan, crate::LayoutReport) {
        let (store, meta) = &*DATA;
        let (factory, status) = scenario(
            "chemical-plant",
            &[("ice-melting", ice), ("sulfur", sulfur)],
        );
        let mut plan = crate::extract::unsplit_plan(
            &factory,
            &status,
            store,
            meta,
            &Default::default(),
            &LayoutOptions::default(),
        )
        .unwrap()
        .plan;
        let options = LayoutOptions::default();
        let mut grid = GridBuilder::new();
        let mut layout = crate::LayoutReport::default();
        // Increase the water transfer without changing the geometry.
        if pumps > 1 {
            let rate = &mut plan
                .external_fluids
                .iter_mut()
                .find(|(key, _)| key == "water")
                .unwrap()
                .1;
            let target = meta.pump_capacity() * (pumps as f64 - 0.25);
            let sink = &mut plan
                .branches
                .iter_mut()
                .flat_map(|b| &mut b.fluid_inputs)
                .find(|(key, _)| key == "water")
                .unwrap()
                .1;
            *sink += target - *rate;
            *rate = target;
        }
        let (width, height) = (12, if pumps > 1 { 14 } else { 7 });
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
        layout.fluid_ports = route_network(&mut grid, &plan, &layout, width, height, meta).unwrap();
        let mut bp = Blueprint::new("internal water", None, vec![]);
        bp.entities = grid.entities;
        crate::layout::fluid_control::attach_terminals(&mut bp, &mut layout, &plan, meta).unwrap();
        (bp, plan, layout)
    }

    #[test]
    fn internal_water_crosses_a_belt_without_creating_an_import() {
        let (mut bp, plan, layout) = ice_and_sulfur(1., 2. / 3., 0);
        let meta = &DATA.1;
        let options = LayoutOptions::default();
        assert!(layout.fluid_controls.is_empty());
        assert!(bp.entities.iter().all(|e| e.name != "pump"));
        assert_eq!(layout.fluid_ports.len(), 1);
        assert_eq!(layout.fluid_ports[0].resource, "petroleum-gas");
        assert!(layout.fluid_ports[0].y >= 2);
        let verify =
            |bp: &Blueprint| verify_transport(bp, Some((&plan, &layout)), meta, &options).fluids;
        assert_eq!(verify(&bp), Vec::<String>::new());
        bp.entities.retain(|e| e.name != "pipe-to-ground");
        assert!(verify(&bp).iter().any(|s| s.contains("water")));
    }

    #[test]
    fn shared_export_keeps_a_reserve_across_buried_pipes() {
        let (bp, _, report) = ice_and_sulfur(1., 1. / 3., 1);
        let meta = &DATA.1;
        let (_, volume) = meta.pipe_sensor().unwrap();
        let controls = &report.fluid_controls;
        assert_eq!(controls.len(), 1);
        let control = &controls[0];
        assert!(control.reserve_input);
        assert_eq!(control.fluid, "water");
        let capacity = crate::topology::pipe_volumes(&bp, meta)[&control.reader];
        assert!(capacity > 4. * volume);
        assert_eq!(control.limit, (capacity / 4.) as u32);
        let mut without_buried = bp.clone();
        without_buried
            .entities
            .retain(|e| e.name != "pipe-to-ground");
        assert!(crate::topology::pipe_volumes(&without_buried, meta)[&control.reader] < capacity);
    }

    #[test]
    fn a_mixed_water_inlet_requires_a_pump_reading_its_downstream_segment() {
        for pumps in [1, 4] {
            check_mixed_inlet(pumps);
        }
    }
    fn check_mixed_inlet(pumps: usize) {
        let (bp, plan, layout) = ice_and_sulfur(0.5, 2. / 3., pumps);
        assert_eq!(
            layout
                .fluid_ports
                .iter()
                .filter(|p| p.resource == "water")
                .count(),
            1
        );
        let options = LayoutOptions::default();
        let meta = &DATA.1;
        assert_eq!(layout.fluid_controls.len(), pumps);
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
        for i in 0..bp.wires.len() {
            broken.wires.clone_from(&bp.wires);
            broken.wires.remove(i);
            assert!(!check(&broken, &layout).is_empty());
        }
        if pumps > 1 {
            let (x, y) = layout
                .fluid_ports
                .iter()
                .find(|p| p.resource == "water")
                .unwrap()
                .tile();
            let mut open = bp.clone();
            open.entities.retain(|e| {
                e.position.x != f64::from(x) + 0.5 || e.position.y != f64::from(y) + 1.5
            });
            assert!(!check(&open, &layout).is_empty());
        }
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
        let [lo, hi] = std::array::from_fn(|i| a.report.fluid_ports[i].y);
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
        for lane in a.report.fluid_ports {
            assert_eq!(lane.x, 0);
            assert_eq!(lane.side, Direction::West);
        }
    }

    #[test]
    fn buried_crossings_without_room_for_a_branch_leave_the_grid_intact() {
        assert!(sulfur(2, 3, Some(1)).is_none());
    }
}
