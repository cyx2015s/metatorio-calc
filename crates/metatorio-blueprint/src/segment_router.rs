//! Unified 2D Segment Free-Routing Engine (Belts + Splitters + Pipes + Underground Pipes).
//!
//! Solves each bus segment `[x_left..=x_right] x [0..=y_bot]` as ONE joint 2D free-search
//! problem where ONLY the West/East segment boundary anchors (`x_left` and `x_right`) and
//! the branch machine-block top terminals (`y_bot`) are fixed:
//! - Active belts, pass-through belts, splitters (T-junctions, 2-track, dual-row, lane-share,
//!   catalyst self-loops, multi-output filter chains with Filter+Merge fusion), and fluid pipes
//!   (active + pass-through `pipe` + `pipe-to-ground` Steiner trees) share one Negotiated
//!   Congestion loop.
//! - Strictly enforces real Factorio 2.1 physics:
//!   * 2-axis underground belt non-overlapping (`Horizontal = E|W`, `Vertical = N|S`).
//!   * 2-axis underground pipe non-overlapping (`Horizontal = E|W`, `Vertical = N|S`).
//!   * Zero side-loaded underground belt inputs & zero unintended belt/splitter contacts.
//!   * 4-neighbor fluid isolation (no surface connection between different fluids).
//! - Outer Large Neighborhood Search (LNS) relocates congested splitters using PathFinder
//!   congestion heatmaps, with parallel multi-strategy search for complex filter cascades.

use std::cmp::Ordering;
use std::collections::{BinaryHeap, HashMap, HashSet};
use std::sync::atomic::{AtomicBool, Ordering as AtomicOrdering};

use crate::belt_routing::{RouteStep, RoutedNet};
use crate::bus_fabric::BeltSpec;
use crate::layout::{GridBuilder, LayoutError};
use crate::pathfinder::{
    ChannelNet, ChannelSplitter, FreeDualInputSpec, FreeTwoTrackPortSpec,
    PartitionBusTrackSpec, emit_channel_splitters, emit_routed_nets,
};

/// One item output carried on a branch's mixed output belt, optionally feeding back into the same
/// branch as a catalyst self-loop (e.g. Kovarex enrichment) with priority before bus interaction.
#[derive(Debug, Clone)]
pub(crate) struct SegmentFilterItemSpec {
    pub item_name: String,
    pub tracks: Vec<PartitionBusTrackSpec>,
    pub catalyst_in_xs: Vec<i32>,
    pub net_producer: bool,
}
use crate::schema::{Direction, SignalId};

const TURN_PENALTY: f64 = 0.35;
const UG_BELT_PENALTY: f64 = 2.0;
const UG_PIPE_PENALTY: f64 = 1.6;
const PASS_OFF_ROW_PENALTY: f64 = 0.25;

#[inline]
fn axis_of(d: Direction) -> usize {
    match d {
        Direction::East | Direction::West => 0,
        Direction::North | Direction::South => 1,
    }
}

#[inline]
fn dir_to_idx(d: Direction) -> u8 {
    match d {
        Direction::North => 0,
        Direction::East => 1,
        Direction::South => 2,
        Direction::West => 3,
    }
}

#[inline]
fn idx_to_dir(i: u8) -> Direction {
    match i {
        0 => Direction::North,
        1 => Direction::East,
        2 => Direction::South,
        _ => Direction::West,
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum PipeStep {
    Pipe {
        x: i32,
        y: i32,
    },
    /// Underground pipe pair traveling from `(x0, y0)` to `(x1, y1)` along `travel`.
    /// Factorio placement:
    /// - `(x0, y0)` has surface opening facing `travel.opposite()` (tunnel goes `travel`)
    /// - `(x1, y1)` has surface opening facing `travel` (tunnel goes `travel.opposite()`)
    Underground {
        x0: i32,
        y0: i32,
        x1: i32,
        y1: i32,
        travel: Direction,
    },
}

impl PipeStep {
    pub(crate) fn placed_tiles(self) -> impl Iterator<Item = (i32, i32)> {
        let (a, b) = match self {
            Self::Pipe { x, y } => ((x, y), None),
            Self::Underground { x0, y0, x1, y1, .. } => ((x0, y0), Some((x1, y1))),
        };
        std::iter::once(a).chain(b)
    }

    pub(crate) fn shifted_x(self, dx: i32) -> Self {
        match self {
            Self::Pipe { x, y } => Self::Pipe { x: x + dx, y },
            Self::Underground {
                x0,
                y0,
                x1,
                y1,
                travel,
            } => Self::Underground {
                x0: x0 + dx,
                y0,
                x1: x1 + dx,
                y1,
                travel,
            },
        }
    }
}

#[derive(Debug, Clone)]
pub(crate) struct RoutedPipeNet {
    pub fluid_id: usize,
    pub steps: Vec<PipeStep>,
}

impl RoutedPipeNet {
    pub(crate) fn shifted_x(&self, dx: i32) -> Self {
        Self {
            fluid_id: self.fluid_id,
            steps: self.steps.iter().map(|s| s.shifted_x(dx)).collect(),
        }
    }
}

#[derive(Debug, Clone)]
pub(crate) struct PassThroughBeltSpec {
    pub y_row: i32,
    pub dir: Direction,
}

#[derive(Debug, Clone)]
pub(crate) struct SegmentFluidNetSpec {
    pub fluid_id: usize,
    pub y_row: i32,
    pub has_west_anchor: bool,
    pub has_east_anchor: bool,
    /// Branch manifold connection tiles `(x, y)` at or just above `y_bot`.
    pub branch_pins: Vec<(i32, i32)>,
}

/// Catalyst self-loop: a single item consumed at `in_xs` (1 or 2 columns) AND produced at `out_x`
/// in the same branch. Output feeds back with input priority into the branch input before
/// taking make-up from the bus (and spills any excess back to the bus).
#[derive(Debug, Clone)]
pub(crate) struct FreeCatalystLoopSpec {
    pub in_xs: Vec<i32>,
    pub out_x: i32,
    pub track: PartitionBusTrackSpec,
    /// True if net branch flow is positive (net producer -> feed excess to bus),
    /// false if net branch flow is negative (net consumer -> pull make-up from bus).
    pub net_producer: bool,
}

/// Opposing T-merge lane-share inside the free zone:
/// `left_item` enters `(shared_x - 1, y_bot)` facing East, `right_item` enters `(shared_x + 1, y_bot)`
/// facing West, feeding the shared South belt at `(shared_x, y_bot)`.
#[derive(Debug, Clone)]
pub(crate) struct FreeLaneShareSpec {
    pub shared_x: i32,
    pub west_tracks: Vec<PartitionBusTrackSpec>,
    pub east_tracks: Vec<PartitionBusTrackSpec>,
}

#[derive(Debug, Clone)]
pub(crate) struct UnifiedSegmentSolution {
    pub best_y_bot: i32,
    pub x_left: i32,
    pub x_right: i32,
    pub splitters: Vec<ChannelSplitter>,
    pub belt_nets: Vec<RoutedNet>,
    pub pipe_nets: Vec<RoutedPipeNet>,
}

impl UnifiedSegmentSolution {
    pub(crate) fn entity_cost(&self) -> usize {
        let belts: usize = self
            .belt_nets
            .iter()
            .map(|n| {
                n.steps
                    .iter()
                    .map(|s| match s {
                        RouteStep::Surface { .. } => 1,
                        RouteStep::Underground { .. } => 3,
                    })
                    .sum::<usize>()
            })
            .sum();
        let pipes: usize = self
            .pipe_nets
            .iter()
            .map(|n| {
                n.steps
                    .iter()
                    .map(|s| match s {
                        PipeStep::Pipe { .. } => 1,
                        PipeStep::Underground { .. } => 2,
                    })
                    .sum::<usize>()
            })
            .sum();
        belts + pipes + self.splitters.len() * 4
    }

    pub(crate) fn shifted_x(&self, dx: i32) -> Self {
        Self {
            best_y_bot: self.best_y_bot,
            x_left: self.x_left + dx,
            x_right: self.x_right + dx,
            splitters: self
                .splitters
                .iter()
                .map(|sp| {
                    let mut c = sp.clone();
                    c.x += dx;
                    c
                })
                .collect(),
            belt_nets: self.belt_nets.iter().map(|n| n.shifted_x(dx)).collect(),
            pipe_nets: self.pipe_nets.iter().map(|n| n.shifted_x(dx)).collect(),
        }
    }
}

pub(crate) fn emit_routed_pipes(
    grid: &mut GridBuilder,
    pipes: &[RoutedPipeNet],
) -> Result<(), LayoutError> {
    let mut placed_plain = HashSet::new();
    for net in pipes {
        for &step in &net.steps {
            match step {
                PipeStep::Pipe { x, y } => {
                    if placed_plain.insert((x, y)) && grid.is_free(x, y) {
                        grid.place_pipe(x, y)?;
                    }
                }
                PipeStep::Underground {
                    x0,
                    y0,
                    x1,
                    y1,
                    travel,
                } => {
                    grid.place_pipe_to_ground(x0, y0, travel.opposite())?;
                    grid.place_pipe_to_ground(x1, y1, travel)?;
                }
            }
        }
    }
    Ok(())
}

pub(crate) fn emit_unified_solution(
    grid: &mut GridBuilder,
    spec: &BeltSpec,
    sol: &UnifiedSegmentSolution,
) -> Result<(), LayoutError> {
    grid.place_belt_batch(|grid| {
        emit_channel_splitters(grid, spec, &sol.splitters)?;
        emit_routed_nets(grid, spec, &sol.belt_nets)?;
        emit_routed_pipes(grid, &sol.pipe_nets)
    })
}

/// A belt net inside the unified router (with optional preferred Y-row for pass-through lanes).
#[derive(Debug, Clone)]
struct UnifiedBeltNet {
    net: ChannelNet,
    prefer_y: Option<i32>,
    /// Index of splitter(s) attached to this net's endpoints (for LNS heat attribution).
    splitter_refs: Vec<usize>,
}

#[derive(Clone, Copy, PartialEq)]
struct BeltHeapNode {
    f: f64,
    g: f64,
    x: i32,
    y: i32,
    dir_idx: u8,
}
impl Eq for BeltHeapNode {}
impl Ord for BeltHeapNode {
    fn cmp(&self, other: &Self) -> Ordering {
        other
            .f
            .total_cmp(&self.f)
            .then_with(|| other.g.total_cmp(&self.g))
    }
}
impl PartialOrd for BeltHeapNode {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

#[derive(Clone, Copy, PartialEq)]
struct PipeHeapNode {
    f: f64,
    g: f64,
    x: i32,
    y: i32,
}
impl Eq for PipeHeapNode {}
impl Ord for PipeHeapNode {
    fn cmp(&self, other: &Self) -> Ordering {
        other
            .f
            .total_cmp(&self.f)
            .then_with(|| other.g.total_cmp(&self.g))
    }
}
impl PartialOrd for PipeHeapNode {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

struct RoutingFailure {
    /// Per-tile accumulated congestion heatmap in `[x_min..=x_max] x [y_min..=y_max]`.
    tile_heat: HashMap<(i32, i32), f64>,
    /// Splitter indices ranked by congestion on their incident nets/pins.
    hot_splitters: Vec<(usize, f64)>,
}

/// Core Unified Multi-Layer PathFinder:
/// Jointly routes ALL belt nets (active + pass-through) and ALL fluid nets (active + pass-through)
/// inside `[x_min..=x_max] x [y_min..=y_max]` using shared surface occupancy, 2-axis belt tunnels,
/// 2-axis pipe tunnels, strict belt contact checking, and 4-neighbor fluid isolation.
fn route_unified_nets(
    grid: &GridBuilder,
    spec: &BeltSpec,
    pipe_span: i32,
    belt_nets: &[UnifiedBeltNet],
    fluid_nets: &[SegmentFluidNetSpec],
    boundary_pipe_anchors: &[(i32, i32, usize)],
    x_min: i32,
    x_max: i32,
    y_min: i32,
    y_max: i32,
    max_iters: usize,
    stop_flag: Option<&AtomicBool>,
) -> Result<(Vec<RoutedNet>, Vec<RoutedPipeNet>), RoutingFailure> {
    let w = (x_max - x_min + 1).max(0) as usize;
    let h = (y_max - y_min + 1).max(0) as usize;
    if w == 0 || h == 0 || w * h > 160_000 {
        return Err(RoutingFailure {
            tile_heat: HashMap::new(),
            hot_splitters: Vec::new(),
        });
    }
    let n_cells = w * h;
    let idx_of = |x: i32, y: i32| -> usize { ((y - y_min) as usize) * w + ((x - x_min) as usize) };
    let in_bounds = |x: i32, y: i32| -> bool { x >= x_min && x <= x_max && y >= y_min && y <= y_max };

    // Static obstacles & pre-existing underground mouths from `grid`.
    let mut blocked = vec![false; n_cells];
    let mut static_belt_mouth: Vec<Option<usize>> = vec![None; n_cells];
    let mut static_pipe_mouth: Vec<Option<usize>> = vec![None; n_cells];
    for y in y_min..=y_max {
        for x in x_min..=x_max {
            let i = idx_of(x, y);
            blocked[i] = !grid.belt_tile_is_free(x, y);
            if let Some(ent) = grid.entity_at(x, y) {
                if ent.name == spec.underground_name {
                    static_belt_mouth[i] = Some(axis_of(crate::topology::dir(ent)));
                } else if ent.name == "pipe-to-ground" {
                    static_pipe_mouth[i] = Some(axis_of(crate::topology::dir(ent)));
                }
            }
        }
    }

    // Map static boundary pipe anchors (outside/on border) so fluid isolation checks them too.
    let mut static_pipe_fluid: HashMap<(i32, i32), usize> = HashMap::new();
    for &(px, py, fid) in boundary_pipe_anchors {
        static_pipe_fluid.insert((px, py), fid);
    }

    // Reserve terminals so no other net overwrites them.
    // `belt_term_owner[i] = Some(net_i)`, `pipe_term_owner[i] = Some(fluid_net_idx)`
    let mut belt_term_owner: Vec<Option<usize>> = vec![None; n_cells];
    let mut pipe_term_owner: Vec<Option<usize>> = vec![None; n_cells];
    for (i, bn) in belt_nets.iter().enumerate() {
        for (x, y) in [bn.net.start, bn.net.end] {
            if !in_bounds(x, y) {
                return Err(RoutingFailure {
                    tile_heat: HashMap::new(),
                    hot_splitters: bn.splitter_refs.iter().map(|&s| (s, 100.0)).collect(),
                });
            }
            let ci = idx_of(x, y);
            if blocked[ci] || belt_term_owner[ci].is_some_and(|o| o != i) {
                let mut heat = HashMap::new();
                heat.insert((x, y), 100.0);
                return Err(RoutingFailure {
                    tile_heat: heat,
                    hot_splitters: bn.splitter_refs.iter().map(|&s| (s, 100.0)).collect(),
                });
            }
            belt_term_owner[ci] = Some(i);
        }
    }

    // Build pipe terminal lists for each fluid net inside `[x_min..=x_max] x [y_min..=y_max]`.
    let mut fluid_terminals: Vec<Vec<(i32, i32)>> = Vec::with_capacity(fluid_nets.len());
    for (fi, fn_spec) in fluid_nets.iter().enumerate() {
        let mut terms = Vec::new();
        if fn_spec.has_west_anchor && in_bounds(x_min, fn_spec.y_row) {
            terms.push((x_min, fn_spec.y_row));
        }
        if fn_spec.has_east_anchor && in_bounds(x_max, fn_spec.y_row) {
            terms.push((x_max, fn_spec.y_row));
        }
        for &(bx, by) in &fn_spec.branch_pins {
            if in_bounds(bx, by) && !terms.contains(&(bx, by)) {
                terms.push((bx, by));
            }
        }
        for &(tx, ty) in &terms {
            let ci = idx_of(tx, ty);
            if blocked[ci] || belt_term_owner[ci].is_some() || pipe_term_owner[ci].is_some_and(|o| o != fi) {
                let mut heat = HashMap::new();
                heat.insert((tx, ty), 100.0);
                return Err(RoutingFailure {
                    tile_heat: heat,
                    hot_splitters: Vec::new(),
                });
            }
            pipe_term_owner[ci] = Some(fi);
        }
        fluid_terminals.push(terms);
    }

    // Shared occupancy & history maps.
    let mut surf_occ = vec![0u16; n_cells];
    let mut surf_hist = vec![0.0f64; n_cells];
    let mut belt_tun_occ: [Vec<u16>; 2] = std::array::from_fn(|_| vec![0; n_cells]);
    let mut belt_tun_hist: [Vec<f64>; 2] = std::array::from_fn(|_| vec![0.0; n_cells]);
    let mut pipe_tun_occ: [Vec<u16>; 2] = std::array::from_fn(|_| vec![0; n_cells]);
    let mut pipe_tun_hist: [Vec<f64>; 2] = std::array::from_fn(|_| vec![0.0; n_cells]);

    // Per-cell fluid surface connection count: tracks which fluid IDs have open surface pipes on each tile.
    // Stored sparsely per tile via `(fluid_id, count)` small vec? Even faster: since `fluid_nets.len()` is small
    // (typically 0..8), track `pipe_surf_fluid[ci]` as `Option<(usize, u16)>` or per-fluid bitmask `u64`!
    // Wait: a `u64` bitmask of fluid_ids present on tile `ci` handles up to 64 fluids in O(1) bit ops!
    let mut cell_pipe_mask = vec![0u64; n_cells]; // bit `fid` set if plain `Pipe` of fluid `fid` is on tile
    let mut cell_pipe_open_dir = vec![[0u64; 4]; n_cells]; // bit `fid` set if pipe-to-ground on tile opens toward `dir`
    let mut fluid_mix_hist = vec![0.0f64; n_cells];

    let apply_belt = |route: &RoutedNet,
                      delta: i32,
                      surf_occ: &mut [u16],
                      belt_tun_occ: &mut [Vec<u16>; 2]| {
        for step in &route.steps {
            match *step {
                RouteStep::Surface { x, y, .. } => {
                    let i = idx_of(x, y);
                    surf_occ[i] = (surf_occ[i] as i32 + delta).max(0) as u16;
                }
                RouteStep::Underground { x0, y0, x1, y1, dir } => {
                    let i0 = idx_of(x0, y0);
                    let i1 = idx_of(x1, y1);
                    surf_occ[i0] = (surf_occ[i0] as i32 + delta).max(0) as u16;
                    surf_occ[i1] = (surf_occ[i1] as i32 + delta).max(0) as u16;
                    let (dx, dy) = dir.delta();
                    let span = &mut belt_tun_occ[axis_of(dir)];
                    let (mut cx, mut cy) = (x0, y0);
                    loop {
                        let ci = idx_of(cx, cy);
                        span[ci] = (span[ci] as i32 + delta).max(0) as u16;
                        if cx == x1 && cy == y1 {
                            break;
                        }
                        cx += dx;
                        cy += dy;
                    }
                }
            }
        }
    };

    // Helper to rebuild fluid surface masks cleanly from current `pipe_routes`.
    let rebuild_pipe_masks = |pipe_routes: &[Option<RoutedPipeNet>],
                              cell_pipe_mask: &mut [u64],
                              cell_pipe_open_dir: &mut [[u64; 4]]| {
        cell_pipe_mask.fill(0);
        for d in cell_pipe_open_dir.iter_mut() {
            *d = [0; 4];
        }
        for r in pipe_routes.iter().flatten() {
            let bit = 1u64 << (r.fluid_id & 63);
            for step in &r.steps {
                match *step {
                    PipeStep::Pipe { x, y } => {
                        let i = idx_of(x, y);
                        cell_pipe_mask[i] |= bit;
                    }
                    PipeStep::Underground {
                        x0,
                        y0,
                        x1,
                        y1,
                        travel,
                    } => {
                        let i0 = idx_of(x0, y0);
                        let i1 = idx_of(x1, y1);
                        cell_pipe_open_dir[i0][dir_to_idx(travel.opposite()) as usize] |= bit;
                        cell_pipe_open_dir[i1][dir_to_idx(travel) as usize] |= bit;
                    }
                }
            }
        }
    };

    let apply_pipe_occ = |route: &RoutedPipeNet,
                          delta: i32,
                          surf_occ: &mut [u16],
                          pipe_tun_occ: &mut [Vec<u16>; 2]| {
        let mut seen_plain = HashSet::new();
        for step in &route.steps {
            match *step {
                PipeStep::Pipe { x, y } => {
                    if seen_plain.insert((x, y)) {
                        let i = idx_of(x, y);
                        surf_occ[i] = (surf_occ[i] as i32 + delta).max(0) as u16;
                    }
                }
                PipeStep::Underground {
                    x0,
                    y0,
                    x1,
                    y1,
                    travel,
                } => {
                    let i0 = idx_of(x0, y0);
                    let i1 = idx_of(x1, y1);
                    surf_occ[i0] = (surf_occ[i0] as i32 + delta).max(0) as u16;
                    surf_occ[i1] = (surf_occ[i1] as i32 + delta).max(0) as u16;
                    let (dx, dy) = travel.delta();
                    let span = &mut pipe_tun_occ[axis_of(travel)];
                    let (mut cx, mut cy) = (x0, y0);
                    loop {
                        let ci = idx_of(cx, cy);
                        span[ci] = (span[ci] as i32 + delta).max(0) as u16;
                        if cx == x1 && cy == y1 {
                            break;
                        }
                        cx += dx;
                        cy += dy;
                    }
                }
            }
        }
    };

    let mut belt_routes: Vec<Option<RoutedNet>> = vec![None; belt_nets.len()];
    let mut pipe_routes: Vec<Option<RoutedPipeNet>> = vec![None; fluid_nets.len()];
    let mut belt_contacted = vec![false; belt_nets.len()];
    let mut pipe_mixed = vec![false; fluid_nets.len()];

    // Order belts: active nets first (longest first), then pass-through nets.
    let mut belt_order: Vec<usize> = (0..belt_nets.len()).collect();
    belt_order.sort_by_key(|&i| {
        let b = &belt_nets[i];
        let dist = (b.net.start.0 - b.net.end.0).abs() + (b.net.start.1 - b.net.end.1).abs();
        (b.prefer_y.is_some(), std::cmp::Reverse(dist))
    });

    // Order fluids: active (with branch pins) first, then pass-through.
    let mut fluid_order: Vec<usize> = (0..fluid_nets.len()).collect();
    fluid_order.sort_by_key(|&i| fluid_nets[i].branch_pins.is_empty());

    // Reusable A* buffers for belts.
    let n_belt_states = n_cells * 4;
    let mut b_g = vec![f64::INFINITY; n_belt_states];
    let mut b_parent = vec![u32::MAX; n_belt_states];
    let mut b_pstep: Vec<Option<RouteStep>> = vec![None; n_belt_states];
    let mut b_stamp = vec![0u32; n_belt_states];
    let mut cur_b_stamp = 0u32;

    // Reusable A* buffers for pipes.
    let mut p_g = vec![f64::INFINITY; n_cells];
    let mut p_parent = vec![u32::MAX; n_cells];
    let mut p_pstep: Vec<Option<PipeStep>> = vec![None; n_cells];
    let mut p_stamp = vec![0u32; n_cells];
    let mut cur_p_stamp = 0u32;

    let max_belt_jump = spec.max_underground_span();
    let max_pipe_jump = pipe_span.max(2);
    let mut present_factor = 0.6f64;

    let belt_has_conflict = |r: &RoutedNet, surf_occ: &[u16], belt_tun_occ: &[Vec<u16>; 2]| -> bool {
        for step in &r.steps {
            match *step {
                RouteStep::Surface { x, y, .. } => {
                    if surf_occ[idx_of(x, y)] > 1 {
                        return true;
                    }
                }
                RouteStep::Underground { x0, y0, x1, y1, dir } => {
                    if surf_occ[idx_of(x0, y0)] > 1 || surf_occ[idx_of(x1, y1)] > 1 {
                        return true;
                    }
                    let (dx, dy) = dir.delta();
                    let span = &belt_tun_occ[axis_of(dir)];
                    let (mut cx, mut cy) = (x0, y0);
                    loop {
                        if span[idx_of(cx, cy)] > 1 {
                            return true;
                        }
                        if cx == x1 && cy == y1 {
                            break;
                        }
                        cx += dx;
                        cy += dy;
                    }
                }
            }
        }
        false
    };

    let pipe_has_conflict = |r: &RoutedPipeNet, surf_occ: &[u16], pipe_tun_occ: &[Vec<u16>; 2]| -> bool {
        for step in &r.steps {
            match *step {
                PipeStep::Pipe { x, y } => {
                    if surf_occ[idx_of(x, y)] > 1 {
                        return true;
                    }
                }
                PipeStep::Underground {
                    x0,
                    y0,
                    x1,
                    y1,
                    travel,
                } => {
                    if surf_occ[idx_of(x0, y0)] > 1 || surf_occ[idx_of(x1, y1)] > 1 {
                        return true;
                    }
                    let (dx, dy) = travel.delta();
                    let span = &pipe_tun_occ[axis_of(travel)];
                    let (mut cx, mut cy) = (x0, y0);
                    loop {
                        if span[idx_of(cx, cy)] > 1 {
                            return true;
                        }
                        if cx == x1 && cy == y1 {
                            break;
                        }
                        cx += dx;
                        cy += dy;
                    }
                }
            }
        }
        false
    };

    // Check if placing a plain `Pipe` of fluid `fid` at `(x, y)` mixes with another fluid.
    let plain_pipe_mixes = |x: i32,
                            y: i32,
                            fid: usize,
                            cell_pipe_mask: &[u64],
                            cell_pipe_open_dir: &[[u64; 4]]|
     -> bool {
        let own_bit = 1u64 << (fid & 63);
        for &d in &[Direction::North, Direction::East, Direction::South, Direction::West] {
            let (dx, dy) = d.delta();
            let (nx, ny) = (x + dx, y + dy);
            if let Some(&sfid) = static_pipe_fluid.get(&(nx, ny))
                && sfid != fid
            {
                return true;
            }
            if in_bounds(nx, ny) {
                let ni = idx_of(nx, ny);
                let other_plain = cell_pipe_mask[ni] & !own_bit;
                let other_open = cell_pipe_open_dir[ni][dir_to_idx(d.opposite()) as usize] & !own_bit;
                if (other_plain | other_open) != 0 {
                    return true;
                }
            }
        }
        false
    };

    // Check if placing a `pipe-to-ground` of fluid `fid` at `(x, y)` with surface opening `sdir` mixes.
    let ug_mouth_mixes = |x: i32,
                          y: i32,
                          sdir: Direction,
                          fid: usize,
                          cell_pipe_mask: &[u64],
                          cell_pipe_open_dir: &[[u64; 4]]|
     -> bool {
        let own_bit = 1u64 << (fid & 63);
        let (dx, dy) = sdir.delta();
        let (nx, ny) = (x + dx, y + dy);
        if let Some(&sfid) = static_pipe_fluid.get(&(nx, ny))
            && sfid != fid
        {
            return true;
        }
        if in_bounds(nx, ny) {
            let ni = idx_of(nx, ny);
            let other_plain = cell_pipe_mask[ni] & !own_bit;
            let other_open = cell_pipe_open_dir[ni][dir_to_idx(sdir.opposite()) as usize] & !own_bit;
            if (other_plain | other_open) != 0 {
                return true;
            }
        }
        false
    };

    let raw_channel_nets: Vec<ChannelNet> = belt_nets.iter().map(|b| b.net.clone()).collect();
    let mut best_conflicts = usize::MAX;
    let mut stale_iters = 0usize;

    for iter in 0..max_iters {
        if (iter & 7) == 0 && stop_flag.is_some_and(|f| f.load(AtomicOrdering::Relaxed)) {
            break;
        }
        let mut any_rerouted = false;

        // 1. Route / rip-up-and-reroute belt nets.
        for &bi in &belt_order {
            if iter > 0 {
                if let Some(ref r) = belt_routes[bi] {
                    if !belt_contacted[bi] && !belt_has_conflict(r, &surf_occ, &belt_tun_occ) {
                        continue;
                    }
                    apply_belt(r, -1, &mut surf_occ, &mut belt_tun_occ);
                }
            }
            any_rerouted = true;
            let bn = &belt_nets[bi];
            let net = &bn.net;
            let can_occupy = |ci: usize| {
                !blocked[ci]
                    && pipe_term_owner[ci].is_none()
                    && belt_term_owner[ci].is_none_or(|o| o == bi)
            };

            cur_b_stamp = cur_b_stamp.wrapping_add(1);
            if cur_b_stamp == 0 {
                b_stamp.fill(0);
                cur_b_stamp = 1;
            }
            let mut heap = BinaryHeap::new();
            let s_dir = dir_to_idx(net.start_dir);
            let s_state = idx_of(net.start.0, net.start.1) * 4 + s_dir as usize;
            b_stamp[s_state] = cur_b_stamp;
            b_g[s_state] = 0.0;
            b_parent[s_state] = u32::MAX;
            b_pstep[s_state] = None;
            let h0 = ((net.start.0 - net.end.0).abs() + (net.start.1 - net.end.1).abs()) as f64;
            heap.push(BeltHeapNode {
                f: h0,
                g: 0.0,
                x: net.start.0,
                y: net.start.1,
                dir_idx: s_dir,
            });

            let mut goal_state = None;
            while let Some(node) = heap.pop() {
                let st = idx_of(node.x, node.y) * 4 + node.dir_idx as usize;
                if node.g > b_g[st] + 1e-9 {
                    continue;
                }
                let cur_dir = idx_to_dir(node.dir_idx);
                if (node.x, node.y) == net.end {
                    if cur_dir != net.end_dir.opposite() {
                        goal_state = Some(st);
                        break;
                    }
                    continue;
                }

                // A. Surface belt 1-tile steps.
                for nd_i in 0..4u8 {
                    let nd = idx_to_dir(nd_i);
                    if nd == cur_dir.opposite() {
                        continue;
                    }
                    let (dx, dy) = nd.delta();
                    let (nx, ny) = (node.x + dx, node.y + dy);
                    if !in_bounds(nx, ny) {
                        continue;
                    }
                    let ni = idx_of(nx, ny);
                    if !can_occupy(ni) {
                        continue;
                    }
                    let mut extra = if nd != cur_dir { TURN_PENALTY } else { 0.0 };
                    if let Some(py) = bn.prefer_y
                        && ny != py
                    {
                        extra += PASS_OFF_ROW_PENALTY;
                    }
                    let occ = surf_occ[ni] as f64;
                    let tile_cost = (1.0 + surf_hist[ni]) * (1.0 + present_factor * occ);
                    let ng = node.g + tile_cost + extra;
                    let nst = ni * 4 + nd_i as usize;
                    if b_stamp[nst] != cur_b_stamp || ng < b_g[nst] - 1e-9 {
                        b_stamp[nst] = cur_b_stamp;
                        b_g[nst] = ng;
                        b_parent[nst] = st as u32;
                        b_pstep[nst] = Some(RouteStep::Surface {
                            x: node.x,
                            y: node.y,
                            dir: nd,
                        });
                        let nh = ((nx - net.end.0).abs() + (ny - net.end.1).abs()) as f64;
                        heap.push(BeltHeapNode {
                            f: ng + nh,
                            g: ng,
                            x: nx,
                            y: ny,
                            dir_idx: nd_i,
                        });
                    }
                }

                // B. Underground belt jump along `cur_dir` (never side-loaded!).
                let nd = cur_dir;
                let nd_i = node.dir_idx;
                let (dx, dy) = nd.delta();
                let ax = axis_of(nd);
                let span_occ = &belt_tun_occ[ax];
                let span_hist = &belt_tun_hist[ax];
                let start_ci = idx_of(node.x, node.y);
                let mut span_pen = if span_occ[start_ci] > 0 {
                    (1.0 + span_hist[start_ci]) * present_factor * (span_occ[start_ci] as f64) * 2.2
                } else {
                    0.0
                };
                for jump in 2..=max_belt_jump {
                    let (mx, my) = (node.x + dx * (jump - 1), node.y + dy * (jump - 1));
                    if !in_bounds(mx, my) {
                        break;
                    }
                    let mi = idx_of(mx, my);
                    if static_belt_mouth[mi] == Some(ax) {
                        break;
                    }
                    if span_occ[mi] > 0 {
                        span_pen += (1.0 + span_hist[mi]) * present_factor * (span_occ[mi] as f64) * 2.2;
                    }
                    let (ex, ey) = (node.x + dx * jump, node.y + dy * jump);
                    if !in_bounds(ex, ey) {
                        break;
                    }
                    let ei = idx_of(ex, ey);
                    if !can_occupy(ei) {
                        continue;
                    }
                    let end_span = if span_occ[ei] > 0 {
                        (1.0 + span_hist[ei]) * present_factor * (span_occ[ei] as f64) * 2.2
                    } else {
                        0.0
                    };
                    let end_surf = (1.0 + surf_hist[ei]) * (1.0 + present_factor * (surf_occ[ei] as f64));
                    let (tx, ty, extra_c) = if (ex, ey) == net.end {
                        if nd != net.end_dir {
                            continue;
                        }
                        (ex, ey, 0.0)
                    } else {
                        let (ax_x, ax_y) = (ex + dx, ey + dy);
                        if !in_bounds(ax_x, ax_y) || !can_occupy(idx_of(ax_x, ax_y)) {
                            continue;
                        }
                        let ai = idx_of(ax_x, ax_y);
                        let ac = (1.0 + surf_hist[ai]) * (1.0 + present_factor * (surf_occ[ai] as f64));
                        (ax_x, ax_y, ac)
                    };
                    let off_row = bn
                        .prefer_y
                        .map_or(0.0, |py| if ey != py { PASS_OFF_ROW_PENALTY } else { 0.0 });
                    let ng = node.g
                        + (jump as f64) * 0.9
                        + UG_BELT_PENALTY
                        + span_pen
                        + end_span
                        + end_surf
                        + extra_c
                        + off_row;
                    let nst = idx_of(tx, ty) * 4 + nd_i as usize;
                    if b_stamp[nst] != cur_b_stamp || ng < b_g[nst] - 1e-9 {
                        b_stamp[nst] = cur_b_stamp;
                        b_g[nst] = ng;
                        b_parent[nst] = st as u32;
                        b_pstep[nst] = Some(RouteStep::Underground {
                            x0: node.x,
                            y0: node.y,
                            x1: ex,
                            y1: ey,
                            dir: nd,
                        });
                        let nh = ((tx - net.end.0).abs() + (ty - net.end.1).abs()) as f64;
                        heap.push(BeltHeapNode {
                            f: ng + nh,
                            g: ng,
                            x: tx,
                            y: ty,
                            dir_idx: nd_i,
                        });
                    }
                }
            }

            let Some(gs) = goal_state else {
                return Err(build_failure(
                    w,
                    h,
                    x_min,
                    y_min,
                    &surf_hist,
                    &belt_tun_hist,
                    &pipe_tun_hist,
                    belt_nets,
                    Some(bi),
                ));
            };
            let mut rev_steps = Vec::new();
            let mut cur = gs;
            let landed_ug = matches!(
                b_pstep[cur],
                Some(RouteStep::Underground { x1, y1, .. }) if (x1, y1) == net.end
            );
            while b_parent[cur] != u32::MAX {
                if let Some(st_step) = b_pstep[cur] {
                    rev_steps.push(st_step);
                }
                cur = b_parent[cur] as usize;
            }
            rev_steps.reverse();
            if !landed_ug {
                rev_steps.push(RouteStep::Surface {
                    x: net.end.0,
                    y: net.end.1,
                    dir: net.end_dir,
                });
            }
            let routed = RoutedNet { steps: rev_steps };
            apply_belt(&routed, 1, &mut surf_occ, &mut belt_tun_occ);
            belt_routes[bi] = Some(routed);
        }

        // 2. Route / rip-up-and-reroute fluid nets (Steiner tree per fluid with pipe + pipe-to-ground).
        if !fluid_nets.is_empty() {
            rebuild_pipe_masks(&pipe_routes, &mut cell_pipe_mask, &mut cell_pipe_open_dir);
        }
        for &fi in &fluid_order {
            let terms = &fluid_terminals[fi];
            if terms.is_empty() {
                pipe_routes[fi] = Some(RoutedPipeNet {
                    fluid_id: fluid_nets[fi].fluid_id,
                    steps: Vec::new(),
                });
                continue;
            }
            if iter > 0 {
                if let Some(ref r) = pipe_routes[fi] {
                    if !pipe_mixed[fi] && !pipe_has_conflict(r, &surf_occ, &pipe_tun_occ) {
                        continue;
                    }
                    apply_pipe_occ(r, -1, &mut surf_occ, &mut pipe_tun_occ);
                    pipe_routes[fi] = None;
                    rebuild_pipe_masks(&pipe_routes, &mut cell_pipe_mask, &mut cell_pipe_open_dir);
                }
            }
            any_rerouted = true;
            let fspec = &fluid_nets[fi];
            let fid = fspec.fluid_id;
            let can_occupy = |ci: usize| {
                !blocked[ci]
                    && belt_term_owner[ci].is_none()
                    && pipe_term_owner[ci].is_none_or(|o| o == fi)
            };

            let mut steps: Vec<PipeStep> = Vec::new();
            let mut tree_pipes: HashSet<(i32, i32)> = HashSet::new();
            // Place plain `Pipe` at `terms[0]` to start the Steiner tree!
            let root = terms[0];
            steps.push(PipeStep::Pipe { x: root.0, y: root.1 });
            tree_pipes.insert(root);

            for &target in &terms[1..] {
                if tree_pipes.contains(&target) {
                    continue;
                }
                // Multi-source A* from all current plain `Pipe` tiles in `tree_pipes` -> `target`.
                cur_p_stamp = cur_p_stamp.wrapping_add(1);
                if cur_p_stamp == 0 {
                    p_stamp.fill(0);
                    cur_p_stamp = 1;
                }
                let mut heap = BinaryHeap::new();
                for &(sx, sy) in &tree_pipes {
                    let si = idx_of(sx, sy);
                    p_stamp[si] = cur_p_stamp;
                    p_g[si] = 0.0;
                    p_parent[si] = u32::MAX;
                    p_pstep[si] = None;
                    let h0 = ((sx - target.0).abs() + (sy - target.1).abs()) as f64;
                    heap.push(PipeHeapNode {
                        f: h0,
                        g: 0.0,
                        x: sx,
                        y: sy,
                    });
                }

                let mut reached = None;
                while let Some(node) = heap.pop() {
                    let ci = idx_of(node.x, node.y);
                    if node.g > p_g[ci] + 1e-9 {
                        continue;
                    }
                    if (node.x, node.y) == target {
                        reached = Some(ci);
                        break;
                    }

                    // A. Plain 1-tile pipe step.
                    for &d in &[Direction::North, Direction::East, Direction::South, Direction::West] {
                        let (dx, dy) = d.delta();
                        let (nx, ny) = (node.x + dx, node.y + dy);
                        if !in_bounds(nx, ny) {
                            continue;
                        }
                        let ni = idx_of(nx, ny);
                        if !can_occupy(ni) {
                            continue;
                        }
                        let mix_pen = if plain_pipe_mixes(nx, ny, fid, &cell_pipe_mask, &cell_pipe_open_dir) {
                            25.0 + 15.0 * present_factor + fluid_mix_hist[ni] * 5.0
                        } else {
                            0.0
                        };
                        let off_row = if fspec.branch_pins.is_empty() && ny != fspec.y_row {
                            PASS_OFF_ROW_PENALTY
                        } else {
                            0.0
                        };
                        let occ = if tree_pipes.contains(&(nx, ny)) { 0.0 } else { surf_occ[ni] as f64 };
                        let tile_cost = (1.0 + surf_hist[ni]) * (1.0 + present_factor * occ) + mix_pen + off_row;
                        let ng = node.g + tile_cost;
                        if p_stamp[ni] != cur_p_stamp || ng < p_g[ni] - 1e-9 {
                            p_stamp[ni] = cur_p_stamp;
                            p_g[ni] = ng;
                            p_parent[ni] = ci as u32;
                            p_pstep[ni] = Some(PipeStep::Pipe { x: nx, y: ny });
                            let nh = ((nx - target.0).abs() + (ny - target.1).abs()) as f64;
                            heap.push(PipeHeapNode {
                                f: ng + nh,
                                g: ng,
                                x: nx,
                                y: ny,
                            });
                        }
                    }

                    // B. `pipe-to-ground` jump starting at neighbor `p0 = step(node, travel, 1)`
                    //    (whose surface side `travel.opposite()` connects directly to `node`!)
                    //    and emerging at `p1 = step(p0, travel, jump)` (whose surface side `travel`
                    //    connects to `land = step(p1, travel, 1)`!).
                    //    Note: `node` is guaranteed to be a plain `Pipe` tile!
                    for &travel in &[Direction::North, Direction::East, Direction::South, Direction::West] {
                        let (dx, dy) = travel.delta();
                        let (x0, y0) = (node.x + dx, node.y + dy);
                        if !in_bounds(x0, y0) {
                            continue;
                        }
                        let i0 = idx_of(x0, y0);
                        if !can_occupy(i0) || tree_pipes.contains(&(x0, y0)) {
                            continue;
                        }
                        let ax = axis_of(travel);
                        if static_pipe_mouth[i0] == Some(ax) {
                            continue;
                        }
                        let span_occ = &pipe_tun_occ[ax];
                        let span_hist = &pipe_tun_hist[ax];
                        let m0_mix = if ug_mouth_mixes(x0, y0, travel.opposite(), fid, &cell_pipe_mask, &cell_pipe_open_dir) {
                            30.0 + 15.0 * present_factor
                        } else {
                            0.0
                        };
                        let m0_surf = (1.0 + surf_hist[i0]) * (1.0 + present_factor * (surf_occ[i0] as f64)) + m0_mix;
                        let mut span_pen = if span_occ[i0] > 0 {
                            (1.0 + span_hist[i0]) * present_factor * (span_occ[i0] as f64) * 2.2
                        } else {
                            0.0
                        };
                        for jump in 2..=max_pipe_jump {
                            let (mx, my) = (x0 + dx * (jump - 1), y0 + dy * (jump - 1));
                            if !in_bounds(mx, my) {
                                break;
                            }
                            let mi = idx_of(mx, my);
                            if static_pipe_mouth[mi] == Some(ax) {
                                break;
                            }
                            if span_occ[mi] > 0 {
                                span_pen += (1.0 + span_hist[mi]) * present_factor * (span_occ[mi] as f64) * 2.2;
                            }
                            let (x1, y1) = (x0 + dx * jump, y0 + dy * jump);
                            let (lx, ly) = (x1 + dx, y1 + dy);
                            if !in_bounds(x1, y1) || !in_bounds(lx, ly) {
                                break;
                            }
                            let i1 = idx_of(x1, y1);
                            let li = idx_of(lx, ly);
                            if !can_occupy(i1) || !can_occupy(li) || tree_pipes.contains(&(x1, y1)) {
                                continue;
                            }
                            if static_pipe_mouth[i1] == Some(ax) {
                                break;
                            }
                            let end_span = if span_occ[i1] > 0 {
                                (1.0 + span_hist[i1]) * present_factor * (span_occ[i1] as f64) * 2.2
                            } else {
                                0.0
                            };
                            let m1_mix = if ug_mouth_mixes(x1, y1, travel, fid, &cell_pipe_mask, &cell_pipe_open_dir) {
                                30.0 + 15.0 * present_factor
                            } else {
                                0.0
                            };
                            let l_mix = if plain_pipe_mixes(lx, ly, fid, &cell_pipe_mask, &cell_pipe_open_dir) {
                                25.0 + 15.0 * present_factor + fluid_mix_hist[li] * 5.0
                            } else {
                                0.0
                            };
                            let m1_surf = (1.0 + surf_hist[i1]) * (1.0 + present_factor * (surf_occ[i1] as f64)) + m1_mix;
                            let l_occ = if tree_pipes.contains(&(lx, ly)) { 0.0 } else { surf_occ[li] as f64 };
                            let l_surf = (1.0 + surf_hist[li]) * (1.0 + present_factor * l_occ) + l_mix;
                            let ng = node.g
                                + (jump as f64) * 0.85
                                + UG_PIPE_PENALTY
                                + m0_surf
                                + m1_surf
                                + l_surf
                                + span_pen
                                + end_span;
                            if p_stamp[li] != cur_p_stamp || ng < p_g[li] - 1e-9 {
                                p_stamp[li] = cur_p_stamp;
                                p_g[li] = ng;
                                p_parent[li] = ci as u32;
                                p_pstep[li] = Some(PipeStep::Underground {
                                    x0,
                                    y0,
                                    x1,
                                    y1,
                                    travel,
                                });
                                let nh = ((lx - target.0).abs() + (ly - target.1).abs()) as f64;
                                heap.push(PipeHeapNode {
                                    f: ng + nh,
                                    g: ng,
                                    x: lx,
                                    y: ly,
                                });
                            }
                        }
                    }
                }

                let Some(mut cur) = reached else {
                    return Err(build_failure(
                        w,
                        h,
                        x_min,
                        y_min,
                        &surf_hist,
                        &belt_tun_hist,
                        &pipe_tun_hist,
                        belt_nets,
                        None,
                    ));
                };
                let mut seg_steps = Vec::new();
                while p_parent[cur] != u32::MAX {
                    if let Some(st) = p_pstep[cur] {
                        match st {
                            PipeStep::Pipe { x, y } => {
                                seg_steps.push(st);
                                tree_pipes.insert((x, y));
                            }
                            PipeStep::Underground {
                                x0,
                                y0,
                                x1,
                                y1,
                                travel,
                            } => {
                                let (dx, dy) = travel.delta();
                                let (lx, ly) = (x1 + dx, y1 + dy);
                                seg_steps.push(PipeStep::Pipe { x: lx, y: ly });
                                seg_steps.push(PipeStep::Underground {
                                    x0,
                                    y0,
                                    x1,
                                    y1,
                                    travel,
                                });
                                tree_pipes.insert((lx, ly));
                            }
                        }
                    }
                    cur = p_parent[cur] as usize;
                }
                seg_steps.reverse();
                steps.extend(seg_steps);
            }

            let routed = RoutedPipeNet {
                fluid_id: fid,
                steps,
            };
            apply_pipe_occ(&routed, 1, &mut surf_occ, &mut pipe_tun_occ);
            pipe_routes[fi] = Some(routed);
            rebuild_pipe_masks(&pipe_routes, &mut cell_pipe_mask, &mut cell_pipe_open_dir);
        }

        if !any_rerouted {
            break;
        }

        // 3. Audit ALL conflicts across surface, 2-axis belt tunnels, 2-axis pipe tunnels,
        //    belt crossing contacts, and 4-neighbor fluid mixing!
        let mut conflicts = 0usize;
        for i in 0..n_cells {
            if surf_occ[i] > 1 {
                surf_hist[i] += 0.7;
                conflicts += 1;
            }
            for ax in 0..2 {
                if belt_tun_occ[ax][i] > 1 {
                    belt_tun_hist[ax][i] += 0.9;
                    conflicts += 1;
                }
                if pipe_tun_occ[ax][i] > 1 {
                    pipe_tun_hist[ax][i] += 0.9;
                    conflicts += 1;
                }
            }
        }

        belt_contacted.fill(false);
        for (src, dst_opt, (x, y)) in
            crate::pathfinder::crossing_contacts_pub(&belt_routes, &raw_channel_nets, grid, spec)
        {
            belt_contacted[src] = true;
            if let Some(dst) = dst_opt {
                belt_contacted[dst] = true;
            }
            if in_bounds(x, y) {
                surf_hist[idx_of(x, y)] += 1.4;
            }
            conflicts += 1;
        }

        pipe_mixed.fill(false);
        if !fluid_nets.is_empty() {
            for (fi, r_opt) in pipe_routes.iter().enumerate() {
                let Some(r) = r_opt else { continue };
                let fid = r.fluid_id;
                for &step in &r.steps {
                    match step {
                        PipeStep::Pipe { x, y } => {
                            if plain_pipe_mixes(x, y, fid, &cell_pipe_mask, &cell_pipe_open_dir) {
                                pipe_mixed[fi] = true;
                                fluid_mix_hist[idx_of(x, y)] += 1.5;
                                conflicts += 1;
                            }
                        }
                        PipeStep::Underground {
                            x0,
                            y0,
                            x1,
                            y1,
                            travel,
                        } => {
                            if ug_mouth_mixes(x0, y0, travel.opposite(), fid, &cell_pipe_mask, &cell_pipe_open_dir)
                                || ug_mouth_mixes(x1, y1, travel, fid, &cell_pipe_mask, &cell_pipe_open_dir)
                            {
                                pipe_mixed[fi] = true;
                                fluid_mix_hist[idx_of(x0, y0)] += 1.5;
                                fluid_mix_hist[idx_of(x1, y1)] += 1.5;
                                conflicts += 1;
                            }
                        }
                    }
                }
            }
        }

        if conflicts == 0
            && belt_routes.iter().all(Option::is_some)
            && pipe_routes.iter().all(Option::is_some)
        {
            return Ok((
                belt_routes.into_iter().flatten().collect(),
                pipe_routes.into_iter().flatten().collect(),
            ));
        }
        if conflicts < best_conflicts {
            best_conflicts = conflicts;
            stale_iters = 0;
        } else {
            stale_iters += 1;
            if iter >= 30 && stale_iters >= 22 {
                break;
            }
        }
        present_factor = (present_factor * 1.24).min(45.0);
    }

    Err(build_failure(
        w,
        h,
        x_min,
        y_min,
        &surf_hist,
        &belt_tun_hist,
        &pipe_tun_hist,
        belt_nets,
        None,
    ))
}

fn build_failure(
    w: usize,
    h: usize,
    x_min: i32,
    y_min: i32,
    surf_hist: &[f64],
    belt_tun_hist: &[Vec<f64>; 2],
    pipe_tun_hist: &[Vec<f64>; 2],
    belt_nets: &[UnifiedBeltNet],
    failed_net: Option<usize>,
) -> RoutingFailure {
    let mut tile_heat = HashMap::new();
    for dy in 0..h {
        for dx in 0..w {
            let i = dy * w + dx;
            let v = surf_hist[i]
                + belt_tun_hist[0][i]
                + belt_tun_hist[1][i]
                + pipe_tun_hist[0][i]
                + pipe_tun_hist[1][i];
            if v > 0.01 {
                tile_heat.insert((x_min + dx as i32, y_min + dy as i32), v);
            }
        }
    }
    let mut sp_heat: HashMap<usize, f64> = HashMap::new();
    if let Some(fi) = failed_net {
        for &s in &belt_nets[fi].splitter_refs {
            *sp_heat.entry(s).or_default() += 50.0;
        }
    }
    for bn in belt_nets {
        let h_end = tile_heat.get(&bn.net.start).copied().unwrap_or(0.0)
            + tile_heat.get(&bn.net.end).copied().unwrap_or(0.0);
        if h_end > 0.0 {
            for &s in &bn.splitter_refs {
                *sp_heat.entry(s).or_default() += h_end;
            }
        }
    }
    let mut hot_splitters: Vec<(usize, f64)> = sp_heat.into_iter().collect();
    hot_splitters.sort_by(|a, b| b.1.total_cmp(&a.1));
    RoutingFailure {
        tile_heat,
        hot_splitters,
    }
}

#[derive(Clone, Copy)]
enum FilterOrderStrategy {
    DescRow,
    AscRow,
    WestFirst,
    EastFirst,
    SpreadCenter,
}

/// Find a free splitter placement `(sx, sy, dir)` considering both wirelength and LNS congestion heatmap!
#[allow(clippy::too_many_arguments)]
fn find_splitter_spot_lns(
    scratch: &GridBuilder,
    allowed_dirs: &[Direction],
    pref_x: i32,
    pref_y: i32,
    x_min: i32,
    x_max: i32,
    y_min: i32,
    y_max: i32,
    reserved: &HashSet<(i32, i32)>,
    heat: &HashMap<(i32, i32), f64>,
    jitter: (i32, i32),
) -> Option<(i32, i32, Direction)> {
    let mut best: Option<(f64, i32, i32, Direction)> = None;
    for &d in allowed_dirs {
        let (sw, sh) = match d {
            Direction::North | Direction::South => (2, 1),
            Direction::East | Direction::West => (1, 2),
        };
        let x_hi = x_max - sw + 1;
        let y_hi = y_max - sh + 1;
        if x_min > x_hi || y_min > y_hi {
            continue;
        }
        for sy in y_min..=y_hi {
            for sx in x_min..=x_hi {
                let sp = ChannelSplitter {
                    x: sx,
                    y: sy,
                    dir: d,
                    input_priority: None,
                    output_priority: None,
                    filter: None,
                };
                let occ = sp.occupied_tiles();
                if occ
                    .iter()
                    .any(|&(tx, ty)| !scratch.is_free(tx, ty) || reserved.contains(&(tx, ty)))
                {
                    continue;
                }
                let pins_ok = sp.input_pins().iter().chain(sp.output_pins().iter()).all(|&(px, py)| {
                    px >= x_min - 1
                        && px <= x_max + 1
                        && py >= y_min
                        && py <= y_max + 1
                        && scratch.is_free(px, py)
                        && !reserved.contains(&(px, py))
                });
                if !pins_ok {
                    continue;
                }
                let mut h_pen = 0.0f64;
                for &(tx, ty) in occ
                    .iter()
                    .chain(sp.input_pins().iter())
                    .chain(sp.output_pins().iter())
                {
                    h_pen += heat.get(&(tx, ty)).copied().unwrap_or(0.0);
                }
                let dist = ((sx - (pref_x + jitter.0)).abs() + (sy - (pref_y + jitter.1)).abs()) as f64;
                let dir_pen = if d == allowed_dirs[0] { 0.0 } else { 1.5 };
                let score = dist + h_pen * 6.0 + dir_pen;
                if best.is_none_or(|(bs, _, _, _)| score < bs) {
                    best = Some((score, sx, sy, d));
                }
            }
        }
    }
    best.map(|(_, x, y, d)| (x, y, d))
}

#[derive(Debug, Clone)]
pub(crate) struct UnifiedSegmentRequest<'a> {
    pub x_left: i32,
    pub x_right: i32,
    pub y_bot: i32,
    pub pipe_span: i32,
    pub single_tracks: &'a [PartitionBusTrackSpec],
    pub two_track_ports: &'a [FreeTwoTrackPortSpec],
    pub dual_inputs: &'a [FreeDualInputSpec],
    pub lane_shares: &'a [FreeLaneShareSpec],
    pub catalyst_loops: &'a [FreeCatalystLoopSpec],
    pub mixed_output: Option<(i32, &'a [SegmentFilterItemSpec])>,
    pub pass_through_belts: &'a [PassThroughBeltSpec],
    pub fluid_nets: &'a [SegmentFluidNetSpec],
}

/// Attempt to solve ONE fixed `(x_left, x_right, y_bot)` segment using unified belt+pipe
/// PathFinder + outer LNS splitter relocation!
fn solve_segment_single_strategy(
    grid: &GridBuilder,
    spec: &BeltSpec,
    req: &UnifiedSegmentRequest<'_>,
    strategy: FilterOrderStrategy,
    lns_rounds: usize,
    pf_iters_cap: usize,
    stop_flag: Option<&AtomicBool>,
    parse_sig: &(dyn Fn(&str) -> SignalId + Sync),
) -> Option<UnifiedSegmentSolution> {
    let x_left = req.x_left;
    let x_right = req.x_right;
    let y_bot = req.y_bot;
    let x_in_l = x_left + 1;
    let x_in_r = x_right - 1;
    if x_in_l + 1 > x_in_r || y_bot < 1 {
        return None;
    }

    let mut heat: HashMap<(i32, i32), f64> = HashMap::new();
    let mut seen_configs: HashSet<Vec<(i32, i32, u8)>> = HashSet::new();
    let jitters: [(i32, i32); 8] = [
        (0, 0),
        (2, 0),
        (-2, 0),
        (0, 2),
        (0, -2),
        (4, 1),
        (-4, -1),
        (3, -3),
    ];

    for round in 0..lns_rounds.max(1) {
        if stop_flag.is_some_and(|f| f.load(AtomicOrdering::Relaxed)) {
            return None;
        }
        let jitter = jitters[round % jitters.len()];
        let mut splitters: Vec<ChannelSplitter> = Vec::new();
        let mut reserved: HashSet<(i32, i32)> = HashSet::new();
        let mut belt_nets: Vec<UnifiedBeltNet> = Vec::new();
        let mut boundary_belt_steps: Vec<RouteStep> = Vec::new();
        let mut boundary_pipe_steps: Vec<(usize, PipeStep)> = Vec::new();
        let mut boundary_pipe_anchors: Vec<(i32, i32, usize)> = Vec::new();
        let mut ok = true;

        // 1. Collect & emit fixed X-boundary anchors for ALL belt tracks (active + pass-through)
        //    and ALL fluid tracks (active + pass-through).
        let mut belt_anchors: Vec<(i32, Direction, bool, bool)> = Vec::new();
        for pt in req.pass_through_belts {
            belt_anchors.push((pt.y_row, pt.dir, true, true));
        }
        for t in req.single_tracks {
            belt_anchors.push((t.y_row, t.dir, t.has_west_anchor, t.has_east_anchor));
            reserved.insert((t.branch_x, y_bot));
        }
        for tp in req.two_track_ports {
            reserved.insert((tp.branch_x, y_bot));
            for t in &tp.tracks {
                belt_anchors.push((t.y_row, t.dir, t.has_west_anchor, t.has_east_anchor));
            }
        }
        for di in req.dual_inputs {
            reserved.insert((di.west_x, y_bot));
            reserved.insert((di.east_x, y_bot));
            for t in &di.tracks {
                belt_anchors.push((t.y_row, t.dir, t.has_west_anchor, t.has_east_anchor));
            }
        }
        for ls in req.lane_shares {
            reserved.insert((ls.shared_x, y_bot));
            reserved.insert((ls.shared_x - 1, y_bot));
            reserved.insert((ls.shared_x + 1, y_bot));
            for t in ls.west_tracks.iter().chain(ls.east_tracks.iter()) {
                belt_anchors.push((t.y_row, t.dir, t.has_west_anchor, t.has_east_anchor));
            }
        }
        for cl in req.catalyst_loops {
            for &ix in &cl.in_xs {
                reserved.insert((ix, y_bot));
            }
            reserved.insert((cl.out_x, y_bot));
            belt_anchors.push((cl.track.y_row, cl.track.dir, cl.track.has_west_anchor, cl.track.has_east_anchor));
        }
        if let Some((src_x, items)) = req.mixed_output {
            reserved.insert((src_x, y_bot));
            for it in items {
                for &ix in &it.catalyst_in_xs {
                    reserved.insert((ix, y_bot));
                }
                for t in &it.tracks {
                    belt_anchors.push((t.y_row, t.dir, t.has_west_anchor, t.has_east_anchor));
                }
            }
        }

        for (y_row, dir, has_w, has_e) in belt_anchors {
            if has_w && reserved.insert((x_left, y_row)) {
                boundary_belt_steps.push(RouteStep::Surface { x: x_left, y: y_row, dir });
                reserved.insert((x_in_l, y_row));
            }
            if has_e && reserved.insert((x_right, y_row)) {
                boundary_belt_steps.push(RouteStep::Surface { x: x_right, y: y_row, dir });
                reserved.insert((x_in_r, y_row));
            }
        }

        // Fluid boundary anchors & branch fluid pins.
        for fn_spec in req.fluid_nets {
            if fn_spec.has_west_anchor && reserved.insert((x_left, fn_spec.y_row)) {
                boundary_pipe_steps.push((fn_spec.fluid_id, PipeStep::Pipe { x: x_left, y: fn_spec.y_row }));
                boundary_pipe_anchors.push((x_left, fn_spec.y_row, fn_spec.fluid_id));
                reserved.insert((x_in_l, fn_spec.y_row));
            }
            if fn_spec.has_east_anchor && reserved.insert((x_right, fn_spec.y_row)) {
                boundary_pipe_steps.push((fn_spec.fluid_id, PipeStep::Pipe { x: x_right, y: fn_spec.y_row }));
                boundary_pipe_anchors.push((x_right, fn_spec.y_row, fn_spec.fluid_id));
                reserved.insert((x_in_r, fn_spec.y_row));
            }
            for &(bx, by) in &fn_spec.branch_pins {
                reserved.insert((bx, by));
                // Also inform static fluid isolation about the branch manifold right below `y_bot`!
                boundary_pipe_anchors.push((bx, by + 1, fn_spec.fluid_id));
            }
        }

        // Fixed lane-share center South belt at `(shared_x, y_bot)`.
        for ls in req.lane_shares {
            boundary_belt_steps.push(RouteStep::Surface {
                x: ls.shared_x,
                y: y_bot,
                dir: Direction::South,
            });
        }

        // Build scratch grid with existing obstacles + boundary belt/pipe anchors.
        let mut scratch = GridBuilder::new();
        for y in 0..=y_bot {
            for x in x_left..=x_right {
                if !grid.belt_tile_is_free(x, y) {
                    if let Some(ent) = grid.entity_at(x, y) {
                        if ent.name == spec.underground_name
                            && let Some(kind) = ent.io_type.as_deref()
                        {
                            let _ = scratch.place_underground_spec(
                                spec,
                                x,
                                y,
                                crate::topology::dir(ent),
                                kind,
                            );
                        } else if ent.name == "pipe-to-ground" {
                            let _ = scratch.place_pipe_to_ground(x, y, crate::topology::dir(ent));
                        } else {
                            let _ = scratch.place_pipe(x, y);
                        }
                    } else {
                        let _ = scratch.place_pipe(x, y);
                    }
                }
            }
        }
        for step in &boundary_belt_steps {
            if let RouteStep::Surface { x, y, dir } = *step {
                let _ = scratch.place_belt_spec(spec, x, y, dir);
            }
        }
        for &(_, step) in &boundary_pipe_steps {
            if let PipeStep::Pipe { x, y } = step {
                let _ = scratch.place_pipe(x, y);
            }
        }

        // Add pass-through belt nets (completely FREE inside `[x_in_l..=x_in_r] x [0..=y_bot]`!).
        for pt in req.pass_through_belts {
            let (start, end) = if pt.dir == Direction::East {
                ((x_in_l, pt.y_row), (x_in_r, pt.y_row))
            } else {
                ((x_in_r, pt.y_row), (x_in_l, pt.y_row))
            };
            belt_nets.push(UnifiedBeltNet {
                net: ChannelNet {
                    start,
                    start_dir: pt.dir,
                    end,
                    end_dir: pt.dir,
                },
                prefer_y: Some(pt.y_row),
                splitter_refs: Vec::new(),
            });
        }

        // Helper: connect one bus track endpoint `(pin, pin_dir)` to its West/East boundary anchors,
        // placing a free T-splitter ONLY if both anchors exist (`has_west && has_east`).
        let connect_bus_track = |y_row: i32,
                                 dir: Direction,
                                 has_w: bool,
                                 has_e: bool,
                                 is_input: bool,
                                 prioritize_side: bool,
                                 pin: (i32, i32),
                                 pin_dir: Direction,
                                 extra_sp_ref: Option<usize>,
                                 splitters: &mut Vec<ChannelSplitter>,
                                 reserved: &mut HashSet<(i32, i32)>,
                                 belt_nets: &mut Vec<UnifiedBeltNet>|
         -> bool {
            let mut refs = Vec::new();
            if let Some(r) = extra_sp_ref {
                refs.push(r);
            }
            match (dir, has_w, has_e) {
                (_, false, false) => true,
                (Direction::East, true, false) if is_input => {
                    belt_nets.push(UnifiedBeltNet {
                        net: ChannelNet {
                            start: (x_in_l, y_row),
                            start_dir: Direction::East,
                            end: pin,
                            end_dir: pin_dir,
                        },
                        prefer_y: None,
                        splitter_refs: refs,
                    });
                    true
                }
                (Direction::East, false, true) if !is_input => {
                    belt_nets.push(UnifiedBeltNet {
                        net: ChannelNet {
                            start: pin,
                            start_dir: pin_dir,
                            end: (x_in_r, y_row),
                            end_dir: Direction::East,
                        },
                        prefer_y: None,
                        splitter_refs: refs,
                    });
                    true
                }
                (Direction::West, false, true) if is_input => {
                    belt_nets.push(UnifiedBeltNet {
                        net: ChannelNet {
                            start: (x_in_r, y_row),
                            start_dir: Direction::West,
                            end: pin,
                            end_dir: pin_dir,
                        },
                        prefer_y: None,
                        splitter_refs: refs,
                    });
                    true
                }
                (Direction::West, true, false) if !is_input => {
                    belt_nets.push(UnifiedBeltNet {
                        net: ChannelNet {
                            start: pin,
                            start_dir: pin_dir,
                            end: (x_in_l, y_row),
                            end_dir: Direction::West,
                        },
                        prefer_y: None,
                        splitter_refs: refs,
                    });
                    true
                }
                (d, true, true) if matches!(d, Direction::East | Direction::West) => {
                    let pref_x = pin.0.clamp(x_in_l + 1, (x_in_r - 1).max(x_in_l + 1));
                    let pref_y = y_row.clamp(0, (y_bot - 1).max(0));
                    let Some((sx, sy, sd)) = find_splitter_spot_lns(
                        &scratch,
                        &[d, Direction::South, Direction::North],
                        pref_x,
                        pref_y,
                        x_in_l + 1,
                        (x_in_r - 1).max(x_in_l + 1),
                        0,
                        (y_bot - 1).max(0),
                        reserved,
                        &heat,
                        jitter,
                    ) else {
                        return false;
                    };
                    // Choose pin 0 (left) vs pin 1 (right) matching priority semantics:
                    // - East / North: bus = left (0), branch = right (1)
                    // - West / South: bus = right (1), branch = left (0)
                    let (bus_in_i, branch_in_i, bus_out_i, branch_out_i) = match sd {
                        Direction::East | Direction::North => (0, 1, 0, 1),
                        Direction::West | Direction::South => (1, 0, 1, 0),
                    };
                    let pin_side = |idx: usize| if idx == 0 { "left" } else { "right" }.to_string();
                    // Priority wiring:
                    // - Inputs: prioritize the branch tap when `prioritize_side` (overflow /
                    //   track-depleting / >50%-demand tap); otherwise split 50/50.
                    // - Outputs: prioritize upstream bus input (`bus_in_i`) ONLY when `prioritize_side`
                    //   (non-overflow 2-track seam-crossing lower band, so upstream drains 100% and
                    //   this branch spills excess cleanly onto its upper band). All 1-track and
                    //   co-product output merges stay 50/50 so parallel/co-product producers share
                    //   the bus equally without deadlocking each other.
                    let (in_prio, out_prio) = if is_input {
                        let out_p = prioritize_side.then(|| pin_side(branch_out_i));
                        (None, out_p)
                    } else {
                        let in_p = prioritize_side.then(|| pin_side(bus_in_i));
                        (in_p, Some(pin_side(bus_out_i)))
                    };
                    let sp = ChannelSplitter {
                        x: sx,
                        y: sy,
                        dir: sd,
                        input_priority: in_prio,
                        output_priority: out_prio,
                        filter: None,
                    };
                    let sp_idx = splitters.len();
                    refs.push(sp_idx);
                    for &(ox, oy) in &sp.occupied_tiles() {
                        reserved.insert((ox, oy));
                    }
                    for &(px, py) in sp.input_pins().iter().chain(sp.output_pins().iter()) {
                        reserved.insert((px, py));
                    }
                    let in_pins = sp.input_pins();
                    let out_pins = sp.output_pins();
                    let (w_pt, e_pt) = ((x_in_l, y_row), (x_in_r, y_row));
                    let (bus_src, bus_dst) = if d == Direction::East { (w_pt, e_pt) } else { (e_pt, w_pt) };
                    if is_input {
                        belt_nets.push(UnifiedBeltNet {
                            net: ChannelNet { start: bus_src, start_dir: d, end: in_pins[bus_in_i], end_dir: sd },
                            prefer_y: None,
                            splitter_refs: vec![sp_idx],
                        });
                        belt_nets.push(UnifiedBeltNet {
                            net: ChannelNet { start: out_pins[bus_out_i], start_dir: sd, end: bus_dst, end_dir: d },
                            prefer_y: None,
                            splitter_refs: vec![sp_idx],
                        });
                        belt_nets.push(UnifiedBeltNet {
                            net: ChannelNet { start: out_pins[branch_out_i], start_dir: sd, end: pin, end_dir: pin_dir },
                            prefer_y: None,
                            splitter_refs: refs,
                        });
                    } else {
                        belt_nets.push(UnifiedBeltNet {
                            net: ChannelNet { start: bus_src, start_dir: d, end: in_pins[bus_in_i], end_dir: sd },
                            prefer_y: None,
                            splitter_refs: vec![sp_idx],
                        });
                        belt_nets.push(UnifiedBeltNet {
                            net: ChannelNet { start: pin, start_dir: pin_dir, end: in_pins[branch_in_i], end_dir: sd },
                            prefer_y: None,
                            splitter_refs: refs,
                        });
                        belt_nets.push(UnifiedBeltNet {
                            net: ChannelNet { start: out_pins[bus_out_i], start_dir: sd, end: bus_dst, end_dir: d },
                            prefer_y: None,
                            splitter_refs: vec![sp_idx],
                        });
                    }
                    splitters.push(sp);
                    true
                }
                _ => false,
            }
        };

        // 2. Single-track ports.
        for t in req.single_tracks {
            let pin_dir = if t.is_branch_input { Direction::South } else { Direction::North };
            if !connect_bus_track(
                t.y_row, t.dir, t.has_west_anchor, t.has_east_anchor, t.is_branch_input,
                if t.is_branch_input { t.is_overflow } else { true },
                (t.branch_x, y_bot), pin_dir, None, &mut splitters, &mut reserved, &mut belt_nets,
            ) {
                ok = false;
                break;
            }
        }
        if !ok {
            continue;
        }

        // 3. Lane-shared opposing T-merge inputs (west -> East into `(shared_x, y_bot)`, east -> West).
        for ls in req.lane_shares {
            for (tracks, pin, pin_dir) in [
                (&ls.west_tracks, (ls.shared_x - 1, y_bot), Direction::East),
                (&ls.east_tracks, (ls.shared_x + 1, y_bot), Direction::West),
            ] {
                if tracks.len() == 1 {
                    let t = &tracks[0];
                    if !connect_bus_track(
                        t.y_row, t.dir, t.has_west_anchor, t.has_east_anchor, true, t.is_overflow,
                        pin, pin_dir, None, &mut splitters, &mut reserved, &mut belt_nets,
                    ) {
                        ok = false;
                        break;
                    }
                } else if tracks.len() == 2 {
                    let pref_y = ((tracks[0].y_row + y_bot) / 2).clamp(0, (y_bot - 1).max(0));
                    let Some((sx, sy, sd)) = find_splitter_spot_lns(
                        &scratch,
                        &[Direction::South, Direction::East, Direction::West],
                        pin.0.clamp(x_in_l + 1, (x_in_r - 1).max(x_in_l + 1)),
                        pref_y,
                        x_in_l + 1,
                        (x_in_r - 1).max(x_in_l + 1),
                        0,
                        (y_bot - 1).max(0),
                        &reserved,
                        &heat,
                        jitter,
                    ) else {
                        ok = false;
                        break;
                    };
                    let sp = ChannelSplitter {
                        x: sx,
                        y: sy,
                        dir: sd,
                        input_priority: Some("right".into()),
                        output_priority: Some("right".into()),
                        filter: None,
                    };
                    let sp_idx = splitters.len();
                    for &(ox, oy) in &sp.occupied_tiles() {
                        reserved.insert((ox, oy));
                    }
                    for &(px, py) in sp.input_pins().iter().chain(sp.output_pins().iter()) {
                        reserved.insert((px, py));
                    }
                    let in_pins = sp.input_pins();
                    let out_pins = sp.output_pins();
                    splitters.push(sp);
                    if !connect_bus_track(
                        tracks[0].y_row, tracks[0].dir, tracks[0].has_west_anchor, tracks[0].has_east_anchor,
                        true, tracks[0].is_overflow, in_pins[1], sd, Some(sp_idx),
                        &mut splitters, &mut reserved, &mut belt_nets,
                    ) || !connect_bus_track(
                        tracks[1].y_row, tracks[1].dir, tracks[1].has_west_anchor, tracks[1].has_east_anchor,
                        true, tracks[1].is_overflow, in_pins[0], sd, Some(sp_idx),
                        &mut splitters, &mut reserved, &mut belt_nets,
                    ) {
                        ok = false;
                        break;
                    }
                    belt_nets.push(UnifiedBeltNet {
                        net: ChannelNet {
                            start: out_pins[1],
                            start_dir: sd,
                            end: pin,
                            end_dir: pin_dir,
                        },
                        prefer_y: None,
                        splitter_refs: vec![sp_idx],
                    });
                } else {
                    ok = false;
                    break;
                }
            }
            if !ok {
                break;
            }
        }
        if !ok {
            continue;
        }

        // 4. Two-track merge/split ports.
        for tp in req.two_track_ports {
            let pref_dir = if tp.is_branch_input { Direction::South } else { Direction::North };
            let alt_dirs = if tp.is_branch_input {
                [Direction::South, Direction::East, Direction::West]
            } else {
                [Direction::North, Direction::East, Direction::West]
            };
            let pref_y = ((tp.tracks[0].y_row + y_bot) / 2).clamp(0, (y_bot - 1).max(0));
            let Some((sx, sy, sd)) = find_splitter_spot_lns(
                &scratch,
                &alt_dirs,
                tp.branch_x.clamp(x_in_l + 1, (x_in_r - 1).max(x_in_l + 1)),
                pref_y,
                x_in_l + 1,
                (x_in_r - 1).max(x_in_l + 1),
                0,
                (y_bot - 1).max(0),
                &reserved,
                &heat,
                jitter,
            ) else {
                ok = false;
                break;
            };
            let (in_prio, out_prio) = if tp.is_branch_input {
                ("right", "right")
            } else if tp.tracks[0].dir == tp.tracks[1].dir {
                // Same-direction producer crossing two parallel bands `[lower, upper]`:
                // - If `tracks[0]` is an overflow/void track, it never backs up (drains to void),
                //   so fill `tracks[1]` ("right") first so consumers on the upper band are fed.
                // - Otherwise (normal multi-band item), fill the lower band `tracks[0]` ("left")
                //   up to cap first and spill excess onto `tracks[1]` ("right"), matching exact
                //   `[0..cap], [cap..2*cap]` flow bands!
                if tp.tracks[0].is_overflow {
                    ("left", "right")
                } else {
                    ("left", "left")
                }
            } else {
                // Opposite-direction producer (`tracks[0]` = Westbound feedback, `tracks[1]` = Eastbound
                // surplus/overflow): prioritize Westbound feedback (`out_pins[0]` = "left") first!
                ("left", "left")
            };
            let sp = ChannelSplitter {
                x: sx,
                y: sy,
                dir: sd,
                input_priority: Some(in_prio.into()),
                output_priority: Some(out_prio.into()),
                filter: None,
            };
            let sp_idx = splitters.len();
            for &(ox, oy) in &sp.occupied_tiles() {
                reserved.insert((ox, oy));
            }
            for &(px, py) in sp.input_pins().iter().chain(sp.output_pins().iter()) {
                reserved.insert((px, py));
            }
            let in_pins = sp.input_pins();
            let out_pins = sp.output_pins();
            splitters.push(sp);

            if tp.is_branch_input {
                if !connect_bus_track(
                    tp.tracks[0].y_row, tp.tracks[0].dir, tp.tracks[0].has_west_anchor, tp.tracks[0].has_east_anchor,
                    true, tp.tracks[0].is_overflow, in_pins[1], sd, Some(sp_idx),
                    &mut splitters, &mut reserved, &mut belt_nets,
                ) || !connect_bus_track(
                    tp.tracks[1].y_row, tp.tracks[1].dir, tp.tracks[1].has_west_anchor, tp.tracks[1].has_east_anchor,
                    true, tp.tracks[1].is_overflow, in_pins[0], sd, Some(sp_idx),
                    &mut splitters, &mut reserved, &mut belt_nets,
                ) {
                    ok = false;
                    break;
                }
                belt_nets.push(UnifiedBeltNet {
                    net: ChannelNet {
                        start: out_pins[1],
                        start_dir: sd,
                        end: (tp.branch_x, y_bot),
                        end_dir: pref_dir,
                    },
                    prefer_y: None,
                    splitter_refs: vec![sp_idx],
                });
            } else {
                belt_nets.push(UnifiedBeltNet {
                    net: ChannelNet {
                        start: (tp.branch_x, y_bot),
                        start_dir: pref_dir,
                        end: in_pins[0],
                        end_dir: sd,
                    },
                    prefer_y: None,
                    splitter_refs: vec![sp_idx],
                });
                if !connect_bus_track(
                    tp.tracks[0].y_row, tp.tracks[0].dir, tp.tracks[0].has_west_anchor, tp.tracks[0].has_east_anchor,
                    false, true, out_pins[0], sd, Some(sp_idx),
                    &mut splitters, &mut reserved, &mut belt_nets,
                ) || !connect_bus_track(
                    tp.tracks[1].y_row, tp.tracks[1].dir, tp.tracks[1].has_west_anchor, tp.tracks[1].has_east_anchor,
                    false, true, out_pins[1], sd, Some(sp_idx),
                    &mut splitters, &mut reserved, &mut belt_nets,
                ) {
                    ok = false;
                    break;
                }
            }
        }
        if !ok {
            continue;
        }

        // 5. Double-row paired inputs (1-to-2 or 2-to-2 balancer splitter).
        for di in req.dual_inputs {
            let mid_x = ((di.west_x + di.east_x) / 2).clamp(x_in_l + 1, (x_in_r - 1).max(x_in_l + 1));
            let pref_y = ((di.tracks[0].y_row + y_bot) / 2).clamp(0, (y_bot - 1).max(0));
            let Some((sx, sy, sd)) = find_splitter_spot_lns(
                &scratch,
                &[Direction::South, Direction::East, Direction::West],
                mid_x,
                pref_y,
                x_in_l + 1,
                (x_in_r - 1).max(x_in_l + 1),
                0,
                (y_bot - 1).max(0),
                &reserved,
                &heat,
                jitter,
            ) else {
                ok = false;
                break;
            };
            let sp = ChannelSplitter {
                x: sx,
                y: sy,
                dir: sd,
                // When merging 2 tracks for a double-row branch, drain `di.tracks[0]` (upper band,
                // wired to `in_pins[1]` = "right") first so upper lanes never back up while starving lower lanes!
                input_priority: (di.tracks.len() == 2).then(|| "right".into()),
                output_priority: None,
                filter: None,
            };
            let sp_idx = splitters.len();
            for &(ox, oy) in &sp.occupied_tiles() {
                reserved.insert((ox, oy));
            }
            for &(px, py) in sp.input_pins().iter().chain(sp.output_pins().iter()) {
                reserved.insert((px, py));
            }
            let in_pins = sp.input_pins();
            let out_pins = sp.output_pins();
            splitters.push(sp);

            if di.tracks.len() == 1 {
                let t = &di.tracks[0];
                if !connect_bus_track(
                    t.y_row, t.dir, t.has_west_anchor, t.has_east_anchor, true, t.is_overflow,
                    in_pins[1], sd, Some(sp_idx), &mut splitters, &mut reserved, &mut belt_nets,
                ) {
                    ok = false;
                    break;
                }
            } else if di.tracks.len() == 2 {
                let (t0, t1) = (&di.tracks[0], &di.tracks[1]);
                if !connect_bus_track(
                    t0.y_row, t0.dir, t0.has_west_anchor, t0.has_east_anchor, true, t0.is_overflow,
                    in_pins[1], sd, Some(sp_idx), &mut splitters, &mut reserved, &mut belt_nets,
                ) || !connect_bus_track(
                    t1.y_row, t1.dir, t1.has_west_anchor, t1.has_east_anchor, true, t1.is_overflow,
                    in_pins[0], sd, Some(sp_idx), &mut splitters, &mut reserved, &mut belt_nets,
                ) {
                    ok = false;
                    break;
                }
            } else {
                ok = false;
                break;
            }
            let (west_out, east_out) = if out_pins[1].0 <= out_pins[0].0 {
                (out_pins[1], out_pins[0])
            } else {
                (out_pins[0], out_pins[1])
            };
            belt_nets.push(UnifiedBeltNet {
                net: ChannelNet {
                    start: west_out,
                    start_dir: sd,
                    end: (di.west_x, y_bot),
                    end_dir: Direction::South,
                },
                prefer_y: None,
                splitter_refs: vec![sp_idx],
            });
            belt_nets.push(UnifiedBeltNet {
                net: ChannelNet {
                    start: east_out,
                    start_dir: sd,
                    end: (di.east_x, y_bot),
                    end_dir: Direction::South,
                },
                prefer_y: None,
                splitter_refs: vec![sp_idx],
            });
        }
        if !ok {
            continue;
        }

        // 6. Catalyst self-loops (branch output feeds back with priority into branch input!).
        for cl in req.catalyst_loops {
            let mid_x = cl.out_x.clamp(x_in_l + 1, (x_in_r - 1).max(x_in_l + 1));
            let pref_y = ((cl.track.y_row + y_bot) / 2).clamp(0, (y_bot - 1).max(0));
            let Some((sx, sy, sd)) = find_splitter_spot_lns(
                &scratch,
                &[Direction::South, Direction::West, Direction::East],
                mid_x,
                pref_y,
                x_in_l + 1,
                (x_in_r - 1).max(x_in_l + 1),
                0,
                (y_bot - 1).max(0),
                &reserved,
                &heat,
                jitter,
            ) else {
                ok = false;
                break;
            };
            // Priority input = branch output (`in_pins[0]` = left), Priority output = branch input (`out_pins[0]` = left)!
            let sp = ChannelSplitter {
                x: sx,
                y: sy,
                dir: sd,
                input_priority: Some("left".into()),
                output_priority: Some("left".into()),
                filter: None,
            };
            let sp_idx = splitters.len();
            for &(ox, oy) in &sp.occupied_tiles() {
                reserved.insert((ox, oy));
            }
            for &(px, py) in sp.input_pins().iter().chain(sp.output_pins().iter()) {
                reserved.insert((px, py));
            }
            let in_pins = sp.input_pins();
            let out_pins = sp.output_pins();
            splitters.push(sp);

            // Branch output -> priority input `in_pins[0]`!
            belt_nets.push(UnifiedBeltNet {
                net: ChannelNet {
                    start: (cl.out_x, y_bot),
                    start_dir: Direction::North,
                    end: in_pins[0],
                    end_dir: sd,
                },
                prefer_y: None,
                splitter_refs: vec![sp_idx],
            });
            // Priority output `out_pins[0]` -> branch input(s)!
            if cl.in_xs.len() == 1 {
                belt_nets.push(UnifiedBeltNet {
                    net: ChannelNet {
                        start: out_pins[0],
                        start_dir: sd,
                        end: (cl.in_xs[0], y_bot),
                        end_dir: Direction::South,
                    },
                    prefer_y: None,
                    splitter_refs: vec![sp_idx],
                });
            } else if cl.in_xs.len() == 2 {
                // Split recycled stream across both double-row columns.
                let Some((bx, by, bd)) = find_splitter_spot_lns(
                    &scratch,
                    &[Direction::South, Direction::East, Direction::West],
                    (cl.in_xs[0] + cl.in_xs[1]) / 2,
                    (y_bot - 2).max(0),
                    x_in_l + 1,
                    (x_in_r - 1).max(x_in_l + 1),
                    0,
                    (y_bot - 1).max(0),
                    &reserved,
                    &heat,
                    jitter,
                ) else {
                    ok = false;
                    break;
                };
                let bsp = ChannelSplitter {
                    x: bx,
                    y: by,
                    dir: bd,
                    input_priority: None,
                    output_priority: None,
                    filter: None,
                };
                let bsp_idx = splitters.len();
                for &(ox, oy) in &bsp.occupied_tiles() {
                    reserved.insert((ox, oy));
                }
                for &(px, py) in bsp.input_pins().iter().chain(bsp.output_pins().iter()) {
                    reserved.insert((px, py));
                }
                let bin = bsp.input_pins();
                let bout = bsp.output_pins();
                splitters.push(bsp);
                belt_nets.push(UnifiedBeltNet {
                    net: ChannelNet {
                        start: out_pins[0],
                        start_dir: sd,
                        end: bin[0],
                        end_dir: bd,
                    },
                    prefer_y: None,
                    splitter_refs: vec![sp_idx, bsp_idx],
                });
                belt_nets.push(UnifiedBeltNet {
                    net: ChannelNet {
                        start: bout[0],
                        start_dir: bd,
                        end: (cl.in_xs[0], y_bot),
                        end_dir: Direction::South,
                    },
                    prefer_y: None,
                    splitter_refs: vec![bsp_idx],
                });
                belt_nets.push(UnifiedBeltNet {
                    net: ChannelNet {
                        start: bout[1],
                        start_dir: bd,
                        end: (cl.in_xs[1], y_bot),
                        end_dir: Direction::South,
                    },
                    prefer_y: None,
                    splitter_refs: vec![bsp_idx],
                });
            }
            // Bus side: if net producer -> `out_pins[1]` feeds bus; if net consumer -> bus taps into `in_pins[1]`!
            let t = &cl.track;
            if cl.net_producer {
                if !connect_bus_track(
                    t.y_row, t.dir, t.has_west_anchor, t.has_east_anchor, false, false,
                    out_pins[1], sd, Some(sp_idx), &mut splitters, &mut reserved, &mut belt_nets,
                ) {
                    ok = false;
                    break;
                }
            } else if !connect_bus_track(
                t.y_row, t.dir, t.has_west_anchor, t.has_east_anchor, true, t.is_overflow,
                in_pins[1], sd, Some(sp_idx), &mut splitters, &mut reserved, &mut belt_nets,
            ) {
                ok = false;
                break;
            }
        }
        if !ok {
            continue;
        }

        // 7. Multi-output mixed filter chain with Filter+Merge fusion + LNS congestion-aware placement!
        if let Some((src_x, raw_items)) = req.mixed_output
            && raw_items.len() >= 2
        {
            let mut order: Vec<usize> = (0..raw_items.len()).collect();
            // Extract unique/unshared products (not merging onto an already-occupied passing bus)
            // before shared-bus co-products so another producer's backpressure can never deadlock
            // a mixed-output recycler before its unique co-product escapes (e.g. LDS copper-plate vs plastic-bar).
            let is_shared_non_ovf = |i: usize| {
                let t = &raw_items[i].tracks[0];
                !t.is_overflow && t.has_west_anchor && t.has_east_anchor
            };
            match strategy {
                FilterOrderStrategy::DescRow => {
                    order.sort_by_key(|&i| (is_shared_non_ovf(i), std::cmp::Reverse(raw_items[i].tracks[0].y_row), raw_items[i].tracks[0].dir == Direction::East));
                }
                FilterOrderStrategy::AscRow => {
                    order.sort_by_key(|&i| (is_shared_non_ovf(i), raw_items[i].tracks[0].y_row, raw_items[i].tracks[0].dir == Direction::West));
                }
                FilterOrderStrategy::WestFirst => {
                    order.sort_by_key(|&i| (is_shared_non_ovf(i), raw_items[i].tracks[0].dir != Direction::West, std::cmp::Reverse(raw_items[i].tracks[0].y_row)));
                }
                FilterOrderStrategy::EastFirst => {
                    order.sort_by_key(|&i| (is_shared_non_ovf(i), raw_items[i].tracks[0].dir != Direction::East, std::cmp::Reverse(raw_items[i].tracks[0].y_row)));
                }
                FilterOrderStrategy::SpreadCenter => {
                    let mid = y_bot / 2;
                    order.sort_by_key(|&i| (is_shared_non_ovf(i), (raw_items[i].tracks[0].y_row - mid).abs(), raw_items[i].tracks[0].y_row));
                }
            }

            let mut cur_rem_pin = (src_x, y_bot);
            let mut cur_rem_dir = Direction::North;
            let mut prev_sp_ref: Option<usize> = None;

            let connect_item_tracks = |it: &SegmentFilterItemSpec,
                                       pin: (i32, i32),
                                       pin_dir: Direction,
                                       sp_ref: Option<usize>,
                                       splitters: &mut Vec<ChannelSplitter>,
                                       reserved: &mut HashSet<(i32, i32)>,
                                       belt_nets: &mut Vec<UnifiedBeltNet>|
             -> bool {
                let tracks = &it.tracks;
                if !it.catalyst_in_xs.is_empty() && tracks.len() == 1 {
                    // Catalyst feedback on a filtered mixed output (e.g. Kovarex U-235 / U-238):
                    // priority-in from `pin` -> priority-out to `catalyst_in_xs`, secondary side to bus track!
                    let t = &tracks[0];
                    let mid_x = it.catalyst_in_xs[0].clamp(x_in_l + 1, (x_in_r - 1).max(x_in_l + 1));
                    let pref_y = ((t.y_row + y_bot) / 2).clamp(0, (y_bot - 1).max(0));
                    let Some((sx, sy, sd)) = find_splitter_spot_lns(
                        &scratch,
                        &[Direction::South, Direction::West, Direction::East],
                        mid_x,
                        pref_y,
                        x_in_l + 1,
                        (x_in_r - 1).max(x_in_l + 1),
                        0,
                        (y_bot - 1).max(0),
                        reserved,
                        &heat,
                        jitter,
                    ) else {
                        return false;
                    };
                    let sp = ChannelSplitter {
                        x: sx,
                        y: sy,
                        dir: sd,
                        input_priority: Some("left".into()),
                        output_priority: Some("left".into()),
                        filter: None,
                    };
                    let c_idx = splitters.len();
                    for &(ox, oy) in &sp.occupied_tiles() {
                        reserved.insert((ox, oy));
                    }
                    for &(px, py) in sp.input_pins().iter().chain(sp.output_pins().iter()) {
                        reserved.insert((px, py));
                    }
                    let cin = sp.input_pins();
                    let cout = sp.output_pins();
                    splitters.push(sp);
                    let mut refs = vec![c_idx];
                    if let Some(r) = sp_ref {
                        refs.push(r);
                    }
                    belt_nets.push(UnifiedBeltNet {
                        net: ChannelNet { start: pin, start_dir: pin_dir, end: cin[0], end_dir: sd },
                        prefer_y: None,
                        splitter_refs: refs,
                    });
                    if it.catalyst_in_xs.len() == 1 {
                        belt_nets.push(UnifiedBeltNet {
                            net: ChannelNet { start: cout[0], start_dir: sd, end: (it.catalyst_in_xs[0], y_bot), end_dir: Direction::South },
                            prefer_y: None,
                            splitter_refs: vec![c_idx],
                        });
                    } else if it.catalyst_in_xs.len() == 2 {
                        let Some((bx, by, bd)) = find_splitter_spot_lns(
                            &scratch,
                            &[Direction::South, Direction::East, Direction::West],
                            (it.catalyst_in_xs[0] + it.catalyst_in_xs[1]) / 2,
                            (y_bot - 2).max(0),
                            x_in_l + 1,
                            (x_in_r - 1).max(x_in_l + 1),
                            0,
                            (y_bot - 1).max(0),
                            reserved,
                            &heat,
                            jitter,
                        ) else {
                            return false;
                        };
                        let bsp = ChannelSplitter { x: bx, y: by, dir: bd, input_priority: None, output_priority: None, filter: None };
                        let b_idx = splitters.len();
                        for &(ox, oy) in &bsp.occupied_tiles() { reserved.insert((ox, oy)); }
                        for &(px, py) in bsp.input_pins().iter().chain(bsp.output_pins().iter()) { reserved.insert((px, py)); }
                        let bin = bsp.input_pins();
                        let bout = bsp.output_pins();
                        splitters.push(bsp);
                        belt_nets.push(UnifiedBeltNet { net: ChannelNet { start: cout[0], start_dir: sd, end: bin[0], end_dir: bd }, prefer_y: None, splitter_refs: vec![c_idx, b_idx] });
                        belt_nets.push(UnifiedBeltNet { net: ChannelNet { start: bout[0], start_dir: bd, end: (it.catalyst_in_xs[0], y_bot), end_dir: Direction::South }, prefer_y: None, splitter_refs: vec![b_idx] });
                        belt_nets.push(UnifiedBeltNet { net: ChannelNet { start: bout[1], start_dir: bd, end: (it.catalyst_in_xs[1], y_bot), end_dir: Direction::South }, prefer_y: None, splitter_refs: vec![b_idx] });
                    }
                    if it.net_producer {
                        connect_bus_track(t.y_row, t.dir, t.has_west_anchor, t.has_east_anchor, false, false, cout[1], sd, Some(c_idx), splitters, reserved, belt_nets)
                    } else {
                        connect_bus_track(t.y_row, t.dir, t.has_west_anchor, t.has_east_anchor, true, t.is_overflow, cin[1], sd, Some(c_idx), splitters, reserved, belt_nets)
                    }
                } else if tracks.len() == 1 {
                    let t = &tracks[0];
                    connect_bus_track(
                        t.y_row, t.dir, t.has_west_anchor, t.has_east_anchor, false, false,
                        pin, pin_dir, sp_ref, splitters, reserved, belt_nets,
                    )
                } else if tracks.len() == 2 {
                    let pref_x = pin.0.clamp(x_in_l + 1, (x_in_r - 1).max(x_in_l + 1));
                    let pref_y = ((pin.1 + tracks[0].y_row) / 2).clamp(0, (y_bot - 1).max(0));
                    let Some((sx, sy, sd)) = find_splitter_spot_lns(
                        &scratch,
                        &[Direction::North, Direction::East, Direction::West],
                        pref_x,
                        pref_y,
                        x_in_l + 1,
                        (x_in_r - 1).max(x_in_l + 1),
                        0,
                        (y_bot - 1).max(0),
                        reserved,
                        &heat,
                        jitter,
                    ) else {
                        return false;
                    };
                    let (t0, t1) = (&tracks[0], &tracks[1]);
                    // Same direction (`[lower, upper]`): prioritize upper band (`out_p[1]` = "right").
                    // Opposite direction (`[Westbound feedback, Eastbound overflow]`): prioritize Westbound (`out_p[0]` = "left").
                    let out_p_side = if t0.dir == t1.dir { "right" } else { "left" };
                    let sp = ChannelSplitter {
                        x: sx,
                        y: sy,
                        dir: sd,
                        input_priority: Some("left".into()),
                        output_priority: Some(out_p_side.into()),
                        filter: None,
                    };
                    let idx = splitters.len();
                    for &(ox, oy) in &sp.occupied_tiles() {
                        reserved.insert((ox, oy));
                    }
                    for &(px, py) in sp.input_pins().iter().chain(sp.output_pins().iter()) {
                        reserved.insert((px, py));
                    }
                    let in_p = sp.input_pins()[0];
                    let out_p = sp.output_pins();
                    splitters.push(sp);
                    let mut refs = vec![idx];
                    if let Some(r) = sp_ref {
                        refs.push(r);
                    }
                    belt_nets.push(UnifiedBeltNet {
                        net: ChannelNet { start: pin, start_dir: pin_dir, end: in_p, end_dir: sd },
                        prefer_y: None,
                        splitter_refs: refs,
                    });
                    connect_bus_track(
                        t0.y_row, t0.dir, t0.has_west_anchor, t0.has_east_anchor, false, false,
                        out_p[0], sd, Some(idx), splitters, reserved, belt_nets,
                    ) && connect_bus_track(
                        t1.y_row, t1.dir, t1.has_west_anchor, t1.has_east_anchor, false, false,
                        out_p[1], sd, Some(idx), splitters, reserved, belt_nets,
                    )
                } else {
                    false
                }
            };

            for (step_idx, &item_i) in order.iter().enumerate() {
                let it = &raw_items[item_i];
                let t0 = &it.tracks[0];
                let target_x = if t0.dir == Direction::West { x_in_l } else { x_in_r };
                let target_pt = (target_x, t0.y_row);

                if step_idx + 1 == order.len() {
                    if !connect_item_tracks(
                        it,
                        cur_rem_pin,
                        cur_rem_dir,
                        prev_sp_ref,
                        &mut splitters,
                        &mut reserved,
                        &mut belt_nets,
                    ) {
                        ok = false;
                        break;
                    }
                    break;
                }

                let next_t0 = &raw_items[order[step_idx + 1]].tracks[0];
                let next_pt = (if next_t0.dir == Direction::West { x_in_l } else { x_in_r }, next_t0.y_row);

                let can_fuse_merge = it.catalyst_in_xs.is_empty()
                    && it.tracks.len() == 1
                    && t0.has_west_anchor
                    && t0.has_east_anchor
                    && matches!(t0.dir, Direction::East | Direction::West);
                let bus_in_pt = if t0.dir == Direction::East { (x_in_l, t0.y_row) } else { (x_in_r, t0.y_row) };
                let bus_out_pt = if t0.dir == Direction::East { (x_in_r, t0.y_row) } else { (x_in_l, t0.y_row) };

                let mut best_cand: Option<(f64, ChannelSplitter, (i32, i32), Option<(i32, i32)>, (i32, i32), (i32, i32))> = None;
                for &d in &[Direction::North, Direction::East, Direction::West, Direction::South] {
                    let (sw, sh) = match d {
                        Direction::North | Direction::South => (2, 1),
                        Direction::East | Direction::West => (1, 2),
                    };
                    let y_hi = (y_bot - sh).max(0);
                    let x_hi = (x_in_r - sw).max(x_in_l + 1);
                    for sy in 0..=y_hi {
                        for sx in (x_in_l + 1)..=x_hi {
                            let cand = ChannelSplitter {
                                x: sx,
                                y: sy,
                                dir: d,
                                input_priority: None,
                                output_priority: None,
                                filter: None,
                            };
                            let occ = cand.occupied_tiles();
                            if occ.iter().any(|&(tx, ty)| !scratch.is_free(tx, ty) || reserved.contains(&(tx, ty))) {
                                continue;
                            }
                            let in_pins = cand.input_pins();
                            let out_pins = cand.output_pins();
                            let pin_ok = |(px, py): (i32, i32)| {
                                px >= x_in_l
                                    && px <= x_in_r
                                    && py >= 0
                                    && py <= y_bot
                                    && scratch.is_free(px, py)
                                    && !reserved.contains(&(px, py))
                            };
                            if !pin_ok(out_pins[0]) || !pin_ok(out_pins[1]) {
                                continue;
                            }
                            let (in_pin, bus_merge_in_pin, in_dist) = if can_fuse_merge {
                                if !pin_ok(in_pins[0]) || !pin_ok(in_pins[1]) {
                                    continue;
                                }
                                let c0 = (in_pins[0].0 - cur_rem_pin.0).abs()
                                    + (in_pins[0].1 - cur_rem_pin.1).abs()
                                    + (in_pins[1].0 - bus_in_pt.0).abs()
                                    + (in_pins[1].1 - bus_in_pt.1).abs();
                                let c1 = (in_pins[1].0 - cur_rem_pin.0).abs()
                                    + (in_pins[1].1 - cur_rem_pin.1).abs()
                                    + (in_pins[0].0 - bus_in_pt.0).abs()
                                    + (in_pins[0].1 - bus_in_pt.1).abs();
                                if c0 <= c1 {
                                    (in_pins[0], Some(in_pins[1]), c0)
                                } else {
                                    (in_pins[1], Some(in_pins[0]), c1)
                                }
                            } else {
                                let ip = match (pin_ok(in_pins[0]), pin_ok(in_pins[1])) {
                                    (true, true) => {
                                        let d0 = (in_pins[0].0 - cur_rem_pin.0).abs() + (in_pins[0].1 - cur_rem_pin.1).abs();
                                        let d1 = (in_pins[1].0 - cur_rem_pin.0).abs() + (in_pins[1].1 - cur_rem_pin.1).abs();
                                        if d0 <= d1 { in_pins[0] } else { in_pins[1] }
                                    }
                                    (true, false) => in_pins[0],
                                    (false, true) => in_pins[1],
                                    (false, false) => continue,
                                };
                                (ip, None, (ip.0 - cur_rem_pin.0).abs() + (ip.1 - cur_rem_pin.1).abs())
                            };
                            let mut h_pen = 0.0f64;
                            for &(tx, ty) in occ.iter().chain(in_pins.iter()).chain(out_pins.iter()) {
                                h_pen += heat.get(&(tx, ty)).copied().unwrap_or(0.0);
                            }
                            for filt_side in 0..2usize {
                                let filt_pin = out_pins[filt_side];
                                let rem_pin = out_pins[1 - filt_side];
                                let filt_dist = (filt_pin.0 - target_pt.0).abs() + (filt_pin.1 - target_pt.1).abs();
                                let rem_dist = (rem_pin.0 - next_pt.0).abs() + (rem_pin.1 - next_pt.1).abs();
                                let row_dist = (filt_pin.1 - t0.y_row).abs();
                                let crowd_pen = if in_dist <= 1 { 8 } else { 0 };
                                let (rdx, rdy) = cur_rem_dir.delta();
                                let hairpin_pen = if (in_pin.0 - cur_rem_pin.0) * rdx + (in_pin.1 - cur_rem_pin.1) * rdy < 0 { 14 } else { 0 };
                                let guide_x = x_in_l + 2 + ((step_idx as i32) * (x_in_r - x_in_l - 4).max(1)) / (order.len().max(2) as i32) + jitter.0;
                                let spread_pen = (sx - guide_x).abs();
                                let score = (in_dist * 2 + filt_dist + row_dist * 3 + rem_dist + spread_pen * 2 + crowd_pen + hairpin_pen) as f64
                                    + h_pen * 6.0;
                                if best_cand.as_ref().is_none_or(|b| score < b.0) {
                                    let sp = ChannelSplitter {
                                        x: sx,
                                        y: sy,
                                        dir: d,
                                        input_priority: None,
                                        output_priority: Some(if filt_side == 0 { "left" } else { "right" }.into()),
                                        filter: Some(parse_sig(&it.item_name)),
                                    };
                                    best_cand = Some((score, sp, in_pin, bus_merge_in_pin, filt_pin, rem_pin));
                                }
                            }
                        }
                    }
                }

                let Some((_, sp, in_pin, bus_merge_in_pin, filt_pin, rem_pin)) = best_cand else {
                    ok = false;
                    break;
                };
                let sp_dir = sp.dir;
                let sp_idx = splitters.len();
                for &(ox, oy) in &sp.occupied_tiles() {
                    reserved.insert((ox, oy));
                }
                reserved.insert(in_pin);
                if let Some(bm) = bus_merge_in_pin {
                    reserved.insert(bm);
                }
                reserved.insert(filt_pin);
                reserved.insert(rem_pin);
                splitters.push(sp);

                let mut chain_refs = vec![sp_idx];
                if let Some(p) = prev_sp_ref {
                    chain_refs.push(p);
                }
                belt_nets.push(UnifiedBeltNet {
                    net: ChannelNet {
                        start: cur_rem_pin,
                        start_dir: cur_rem_dir,
                        end: in_pin,
                        end_dir: sp_dir,
                    },
                    prefer_y: None,
                    splitter_refs: chain_refs,
                });
                if let Some(bm) = bus_merge_in_pin {
                    belt_nets.push(UnifiedBeltNet {
                        net: ChannelNet {
                            start: bus_in_pt,
                            start_dir: t0.dir,
                            end: bm,
                            end_dir: sp_dir,
                        },
                        prefer_y: None,
                        splitter_refs: vec![sp_idx],
                    });
                    belt_nets.push(UnifiedBeltNet {
                        net: ChannelNet {
                            start: filt_pin,
                            start_dir: sp_dir,
                            end: bus_out_pt,
                            end_dir: t0.dir,
                        },
                        prefer_y: None,
                        splitter_refs: vec![sp_idx],
                    });
                } else if !connect_item_tracks(
                    it,
                    filt_pin,
                    sp_dir,
                    Some(sp_idx),
                    &mut splitters,
                    &mut reserved,
                    &mut belt_nets,
                ) {
                    ok = false;
                    break;
                }
                cur_rem_pin = rem_pin;
                cur_rem_dir = sp_dir;
                prev_sp_ref = Some(sp_idx);
            }
        }
        if !ok {
            continue;
        }

        // Skip duplicate splitter layouts (including 0-splitter segments after round 0!).
        let config_sig: Vec<(i32, i32, u8)> = splitters
            .iter()
            .map(|s| (s.x, s.y, s.dir.as_u8()))
            .collect();
        if !seen_configs.insert(config_sig) {
            if splitters.is_empty() {
                break;
            }
            continue;
        }

        // Emit placed splitters into `scratch` and block unused splitter mouths so no belt enters/spills!
        if emit_channel_splitters(&mut scratch, spec, &splitters).is_err() {
            continue;
        }
        let connected_outlets: HashSet<_> = belt_nets.iter().map(|b| b.net.start).collect();
        for (x, y) in splitters.iter().flat_map(ChannelSplitter::output_pins) {
            if !connected_outlets.contains(&(x, y)) && scratch.is_free(x, y) {
                let _ = scratch.place_pipe(x, y);
            }
        }
        let connected_inputs: HashSet<_> = belt_nets.iter().map(|b| b.net.end).collect();
        for (x, y) in splitters.iter().flat_map(ChannelSplitter::input_pins) {
            if !connected_inputs.contains(&(x, y)) && scratch.is_free(x, y) {
                let _ = scratch.place_pipe(x, y);
            }
        }

        let pf_iters = if belt_nets.len() + req.fluid_nets.len() > 24 {
            pf_iters_cap
        } else {
            pf_iters_cap.min(85)
        };
        match route_unified_nets(
            &scratch,
            spec,
            req.pipe_span,
            &belt_nets,
            req.fluid_nets,
            &boundary_pipe_anchors,
            x_in_l,
            x_in_r,
            0,
            y_bot,
            pf_iters,
            stop_flag,
        ) {
            Ok((mut routed_belts, mut routed_pipes)) => {
                if let Some(flag) = stop_flag {
                    flag.store(true, AtomicOrdering::Relaxed);
                }
                routed_belts.push(RoutedNet {
                    steps: boundary_belt_steps,
                });
                // Append boundary pipe anchors to each matching fluid net.
                let mut by_fid: HashMap<usize, Vec<PipeStep>> = HashMap::new();
                for (fid, st) in boundary_pipe_steps {
                    by_fid.entry(fid).or_default().push(st);
                }
                for pn in &mut routed_pipes {
                    if let Some(extra) = by_fid.remove(&pn.fluid_id) {
                        pn.steps.extend(extra);
                    }
                }
                for (fid, steps) in by_fid {
                    routed_pipes.push(RoutedPipeNet { fluid_id: fid, steps });
                }
                return Some(UnifiedSegmentSolution {
                    best_y_bot: y_bot,
                    x_left,
                    x_right,
                    splitters,
                    belt_nets: routed_belts,
                    pipe_nets: routed_pipes,
                });
            }
            Err(fail) => {
                if splitters.is_empty() {
                    break;
                }
                // Accumulate congestion heatmap for the next LNS splitter relocation round!
                for (tile, h) in fail.tile_heat {
                    *heat.entry(tile).or_default() += h;
                }
                let _ = fail.hot_splitters;
            }
        }
    }
    None
}

/// Public entry point: solves a segment using LNS + parallel multi-strategy search for complex
/// mixed-output branches (with atomic early-stop once a clean solution is found!).
pub(crate) fn solve_unified_segment(
    grid: &GridBuilder,
    spec: &BeltSpec,
    req: &UnifiedSegmentRequest<'_>,
    fast_probe: bool,
    parse_sig: &(dyn Fn(&str) -> SignalId + Sync),
) -> Option<UnifiedSegmentSolution> {
    let (lns_rounds, pf_iters) = if fast_probe { (3, 75) } else { (5, 120) };
    let is_complex = req.mixed_output.is_some_and(|(_, items)| items.len() >= 3);
    if !is_complex {
        return solve_segment_single_strategy(
            grid,
            spec,
            req,
            FilterOrderStrategy::DescRow,
            lns_rounds,
            pf_iters,
            None,
            parse_sig,
        );
    }

    // Complex mixed-output filter cascade: run 5 diverse filter orderings in parallel via `std::thread::scope`!
    let strategies = [
        FilterOrderStrategy::DescRow,
        FilterOrderStrategy::AscRow,
        FilterOrderStrategy::WestFirst,
        FilterOrderStrategy::EastFirst,
        FilterOrderStrategy::SpreadCenter,
    ];
    let found_flag = AtomicBool::new(false);
    let results: Vec<Option<UnifiedSegmentSolution>> = std::thread::scope(|s| {
        let handles: Vec<_> = strategies
            .iter()
            .map(|&st| {
                let flag_ref = &found_flag;
                s.spawn(move || {
                    solve_segment_single_strategy(
                        grid,
                        spec,
                        req,
                        st,
                        lns_rounds,
                        pf_iters,
                        Some(flag_ref),
                        parse_sig,
                    )
                })
            })
            .collect();
        handles.into_iter().map(|h| h.join().ok().flatten()).collect()
    });
    results
        .into_iter()
        .flatten()
        .min_by_key(UnifiedSegmentSolution::entity_cost)
}
