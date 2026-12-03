//! Local PathFinder (A* + Negotiated Congestion / Rip-up & Reroute) for bus-to-branch
//! belt channel routing.
//!
//! Replaces rigid staircase templates with obstacle-aware, underground-capable multi-net routing:
//! - Surface belts move 1 tile in any non-reversing cardinal direction with a small `TURN_PENALTY`.
//! - Underground belt pairs (`input` -> `output`) are modeled as single jump edges of length
//!   `2..=(max_underground_gap + 1)` with `UG_PENALTY`, enforcing Factorio's same-axis underground
//!   pairing between mouths of the same tier and direction.
//! - Negotiated congestion (`history` + escalating `present_factor`) rips up and reroutes only
//!   conflicting nets until 0 surface and 0 underground-span conflicts remain.

use std::cmp::Ordering;
use std::collections::{BinaryHeap, HashMap, HashSet};

use crate::belt_routing::BeltPort;
pub(crate) use crate::belt_routing::{RouteStep, RoutedNet};
use crate::bus_fabric::BeltSpec;
use crate::layout::{GridBuilder, LayoutError};
use crate::schema::Direction;

const TURN_PENALTY: f64 = 0.35;
const UG_PENALTY: f64 = 2.2;
const MAX_ITERS: usize = 140;

/// A single directed belt net to route inside the local channel box.
#[derive(Debug, Clone)]
pub(crate) struct ChannelNet {
    /// Entry tile (first belt placed by the router, inclusive) and entry travel direction.
    pub start: (i32, i32),
    pub start_dir: Direction,
    /// Exit tile (last belt placed by the router, inclusive) and required exit facing direction.
    pub end: (i32, i32),
    pub end_dir: Direction,
}

fn crossing_contacts(routes: &[Option<RoutedNet>]) -> Vec<(usize, usize, (i32, i32))> {
    let mut tiles = HashMap::new();
    for (net, route) in routes.iter().enumerate() {
        let Some(route) = route else { continue };
        for &step in &route.steps {
            match step {
                RouteStep::Surface { x, y, dir } => {
                    tiles.insert((x, y), (net, dir, BeltPort::Surface));
                }
                RouteStep::Underground {
                    x0,
                    y0,
                    x1,
                    y1,
                    dir,
                } => {
                    tiles.insert((x0, y0), (net, dir, BeltPort::UndergroundInput));
                    tiles.insert((x1, y1), (net, dir, BeltPort::UndergroundOutput));
                }
            }
        }
    }
    let mut contacts = Vec::new();
    for (&(x, y), &(source, dir, mouth)) in &tiles {
        let (dx, dy) = dir.delta();
        let target = (x + dx, y + dy);
        if let Some(&(dest, facing, target_mouth)) = tiles.get(&target)
            && source != dest
            && mouth.connects_to(dir, target_mouth, facing)
        {
            contacts.push((source, dest, target));
        }
    }
    contacts
}

#[derive(Clone, Copy, PartialEq)]
struct HeapNode {
    f: f64,
    g: f64,
    x: i32,
    y: i32,
    dir_idx: u8,
}

impl Eq for HeapNode {}

impl Ord for HeapNode {
    fn cmp(&self, other: &Self) -> Ordering {
        other
            .f
            .total_cmp(&self.f)
            .then_with(|| other.g.total_cmp(&self.g))
    }
}

impl PartialOrd for HeapNode {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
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

/// Route all `nets` inside `[x_min..=x_max] x [y_min..=y_max]` using PathFinder negotiated congestion.
/// Returns `Some(routed_nets)` with 0 collisions and 0 underground interleaving conflicts, or `None`
/// if the channel is too tight to converge within `MAX_ITERS` (caller falls back cleanly).
pub(crate) fn route_channel_nets(
    grid: &GridBuilder,
    spec: &BeltSpec,
    nets: &[ChannelNet],
    fluid_columns: &[i32],
    x_min: i32,
    x_max: i32,
    y_min: i32,
    y_max: i32,
) -> Option<Vec<RoutedNet>> {
    route_channel_nets_guarded(
        grid,
        spec,
        nets,
        fluid_columns,
        &[],
        x_min,
        x_max,
        y_min,
        y_max,
    )
}

pub(crate) fn route_channel_nets_guarded(
    grid: &GridBuilder,
    spec: &BeltSpec,
    nets: &[ChannelNet],
    fluid_columns: &[i32],
    no_surface_rows: &[i32],
    x_min: i32,
    x_max: i32,
    y_min: i32,
    y_max: i32,
) -> Option<Vec<RoutedNet>> {
    if nets.is_empty() {
        return Some(Vec::new());
    }
    let w = (x_max - x_min + 1) as usize;
    let h = (y_max - y_min + 1) as usize;
    if w == 0 || h == 0 || w * h > 120_000 {
        return None;
    }

    let idx_of = |x: i32, y: i32| -> usize { ((y - y_min) as usize) * w + ((x - x_min) as usize) };
    let in_bounds = |x: i32, y: i32| -> bool { x >= x_min && x <= x_max && y >= y_min && y <= y_max };

    // Static obstacles from already-placed entities in `grid`.
    let mut blocked = vec![false; w * h];
    let mut tunnel_mouth = vec![None; w * h];
    for y in y_min..=y_max {
        for x in x_min..=x_max {
            let index = idx_of(x, y);
            blocked[index] = !grid.belt_tile_is_free(x, y);
            if let Some(entity) = grid.entity_at(x, y).filter(|e| e.name == spec.underground_name) {
                tunnel_mouth[index] = Some(crate::topology::dir(entity));
            }
        }
    }
    // Terminals are occupied by their own nets even before those nets are routed.
    let mut terminal_owner = vec![None; w * h];
    for (i, net) in nets.iter().enumerate() {
        if !in_bounds(net.start.0, net.start.1) || !in_bounds(net.end.0, net.end.1) {
            return None;
        }
        for (x, y) in [net.start, net.end] {
            let index = idx_of(x, y);
            if blocked[index] || terminal_owner[index].is_some_and(|owner| owner != i) {
                return None;
            }
            terminal_owner[index] = Some(i);
        }
    }

    let fluid_col_set: HashSet<i32> = fluid_columns.iter().copied().collect();
    let no_surf_set: HashSet<i32> = no_surface_rows.iter().copied().collect();
    // Fluid columns prefer underground belt crossings so the vertical pipe never gets pinched by
    // two adjacent horizontal belts (adding a small soft penalty on surface tiles in fluid columns).
    let max_jump = spec.max_underground_span();

    // Underground pairs can cross facing different directions. Only a mouth
    // facing the same direction can interrupt the intended pair.
    let n_cells = w * h;
    let mut surf_occ = vec![0u16; n_cells];
    let mut surf_hist = vec![0.0f64; n_cells];
    let mut tunnel_occ: [Vec<u16>; 4] = std::array::from_fn(|_| vec![0; n_cells]);
    let mut tunnel_hist: [Vec<f64>; 4] = std::array::from_fn(|_| vec![0.0; n_cells]);

    let mut routes: Vec<Option<RoutedNet>> = vec![None; nets.len()];

    let apply_route = |route: &RoutedNet,
                       delta: i32,
                       surf_occ: &mut [u16],
                       tunnel_occ: &mut [Vec<u16>; 4]| {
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
                    let span_occ = &mut tunnel_occ[dir_to_idx(dir) as usize];
                    let mut cx = x0;
                    let mut cy = y0;
                    loop {
                        let ci = idx_of(cx, cy);
                        span_occ[ci] = (span_occ[ci] as i32 + delta).max(0) as u16;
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

    let route_has_conflict = |route: &RoutedNet,
                              surf_occ: &[u16],
                              tunnel_occ: &[Vec<u16>; 4]|
     -> bool {
        for step in &route.steps {
            match *step {
                RouteStep::Surface { x, y, .. } => {
                    if surf_occ[idx_of(x, y)] > 1 {
                        return true;
                    }
                    // Also check fluid column consecutive-row pinch: if a surface belt sits on a
                    // fluid column and y-1 or y+1 also has a surface belt, pipes can't jump both.
                    if fluid_col_set.contains(&x)
                        && ((y > y_min && (surf_occ[idx_of(x, y - 1)] > 0 || blocked[idx_of(x, y - 1)]))
                            || (y < y_max && (surf_occ[idx_of(x, y + 1)] > 0 || blocked[idx_of(x, y + 1)])))
                    {
                        return true;
                    }
                }
                RouteStep::Underground { x0, y0, x1, y1, dir } => {
                    if surf_occ[idx_of(x0, y0)] > 1 || surf_occ[idx_of(x1, y1)] > 1 {
                        return true;
                    }
                    let (dx, dy) = dir.delta();
                    let span_occ = &tunnel_occ[dir_to_idx(dir) as usize];
                    let mut cx = x0;
                    let mut cy = y0;
                    loop {
                        if span_occ[idx_of(cx, cy)] > 1 {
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

    // Route longer/harder nets first on iteration 0.
    let mut order: Vec<usize> = (0..nets.len()).collect();
    order.sort_by_key(|&i| {
        let n = &nets[i];
        std::cmp::Reverse((n.start.0 - n.end.0).abs() + (n.start.1 - n.end.1).abs())
    });

    // Reusable A* scratch buffers (4 directions per tile).
    let n_states = n_cells * 4;
    let mut g_score = vec![f64::INFINITY; n_states];
    let mut parent_state = vec![u32::MAX; n_states];
    let mut parent_step: Vec<Option<RouteStep>> = vec![None; n_states];
    let mut visited_stamp = vec![0u32; n_states];
    let mut cur_stamp = 0u32;

    let mut present_factor = 0.5f64;

    let max_iters = if nets.len() > 20 { 200 } else { MAX_ITERS };
    let mut contacted = vec![false; nets.len()];
    for iter in 0..max_iters {
        let mut any_rerouted = false;
        for &net_i in &order {
            if iter > 0 {
                if let Some(ref r) = routes[net_i] {
                    if !contacted[net_i] && !route_has_conflict(r, &surf_occ, &tunnel_occ) {
                        continue;
                    }
                    apply_route(r, -1, &mut surf_occ, &mut tunnel_occ);
                }
            }
            any_rerouted = true;
            let net = &nets[net_i];
            let can_occupy = |index: usize| {
                !blocked[index] && terminal_owner[index].is_none_or(|owner| owner == net_i)
            };
            cur_stamp = cur_stamp.wrapping_add(1);
            if cur_stamp == 0 {
                visited_stamp.fill(0);
                cur_stamp = 1;
            }

            let mut heap = BinaryHeap::new();
            let s_dir = dir_to_idx(net.start_dir);
            let s_state = idx_of(net.start.0, net.start.1) * 4 + s_dir as usize;
            visited_stamp[s_state] = cur_stamp;
            g_score[s_state] = 0.0;
            parent_state[s_state] = u32::MAX;
            parent_step[s_state] = None;
            let h0 = ((net.start.0 - net.end.0).abs() + (net.start.1 - net.end.1).abs()) as f64;
            heap.push(HeapNode {
                f: h0,
                g: 0.0,
                x: net.start.0,
                y: net.start.1,
                dir_idx: s_dir,
            });

            let mut goal_state: Option<usize> = None;

            while let Some(node) = heap.pop() {
                let st = idx_of(node.x, node.y) * 4 + node.dir_idx as usize;
                if node.g > g_score[st] + 1e-9 {
                    continue;
                }
                let cur_dir = idx_to_dir(node.dir_idx);
                if (node.x, node.y) == net.end {
                    // At `end`, we just need to make sure we didn't enter from the opposite of `end_dir`.
                    if cur_dir != net.end_dir.opposite() {
                        goal_state = Some(st);
                        break;
                    }
                    continue;
                }

                // 1. Surface belt transitions: step 1 tile in any non-reversing cardinal direction.
                for nd_i in 0..4u8 {
                    let nd = idx_to_dir(nd_i);
                    if nd == cur_dir.opposite() {
                        continue;
                    }
                    let (dx, dy) = nd.delta();
                    let nx = node.x + dx;
                    let ny = node.y + dy;
                    if !in_bounds(nx, ny) {
                        continue;
                    }
                    let ni = idx_of(nx, ny);
                    if !can_occupy(ni) || (no_surf_set.contains(&ny) && (nx, ny) != net.end) {
                        continue;
                    }
                    // On a fluid column, avoid placing a surface belt right next to another occupied row.
                    let mut extra = if nd != cur_dir { TURN_PENALTY } else { 0.0 };
                    if fluid_col_set.contains(&nx) {
                        extra += 1.5;
                        if (ny > y_min && (surf_occ[idx_of(nx, ny - 1)] > 0 || blocked[idx_of(nx, ny - 1)]))
                            || (ny < y_max && (surf_occ[idx_of(nx, ny + 1)] > 0 || blocked[idx_of(nx, ny + 1)]))
                        {
                            extra += 8.0 * present_factor;
                        }
                    }
                    let occ = surf_occ[ni] as f64;
                    let tile_cost = (1.0 + surf_hist[ni]) * (1.0 + present_factor * occ);
                    let ng = node.g + tile_cost + extra;
                    let nst = ni * 4 + nd_i as usize;
                    if visited_stamp[nst] != cur_stamp || ng < g_score[nst] - 1e-9 {
                        visited_stamp[nst] = cur_stamp;
                        g_score[nst] = ng;
                        parent_state[nst] = st as u32;
                        parent_step[nst] = Some(RouteStep::Surface {
                            x: node.x,
                            y: node.y,
                            dir: nd,
                        });
                        let nh = ((nx - net.end.0).abs() + (ny - net.end.1).abs()) as f64;
                        heap.push(HeapNode {
                            f: ng + nh,
                            g: ng,
                            x: nx,
                            y: ny,
                            dir_idx: nd_i,
                        });
                    }
                }

                // 2. Underground belt jump edges: dive at `(node.x, node.y)` facing `nd`, emerge at
                //    `(node.x + dx*jump, node.y + dy*jump)` facing `nd`.
                //    Enter in the travel direction so the tunnel carries both belt lanes.
                for nd_i in 0..4u8 {
                    let nd = idx_to_dir(nd_i);
                    if nd != cur_dir {
                        continue;
                    }
                    let (dx, dy) = nd.delta();
                    let span_occ = &tunnel_occ[nd_i as usize];
                    let span_hist = &tunnel_hist[nd_i as usize];
                    let mut span_pen = 0.0f64;

                    // Accumulate underground span congestion along the jump.
                    let start_ci = idx_of(node.x, node.y);
                    if span_occ[start_ci] > 0 {
                        span_pen += (1.0 + span_hist[start_ci]) * present_factor * (span_occ[start_ci] as f64) * 2.0;
                    }
                    for jump in 2..=max_jump {
                        let mx = node.x + dx * (jump - 1);
                        let my = node.y + dy * (jump - 1);
                        if !in_bounds(mx, my) {
                            break;
                        }
                        let mi = idx_of(mx, my);
                        if tunnel_mouth[mi] == Some(nd) {
                            break;
                        }
                        if span_occ[mi] > 0 {
                            span_pen += (1.0 + span_hist[mi]) * present_factor * (span_occ[mi] as f64) * 2.0;
                        }
                        let ex = node.x + dx * jump;
                        let ey = node.y + dy * jump;
                        if !in_bounds(ex, ey) {
                            break;
                        }
                        let ei = idx_of(ex, ey);
                        if !can_occupy(ei) || (no_surf_set.contains(&ey) && (ex, ey) != net.end) {
                            continue;
                        }
                        let end_span = if span_occ[ei] > 0 {
                            (1.0 + span_hist[ei]) * present_factor * (span_occ[ei] as f64) * 2.0
                        } else {
                            0.0
                        };
                        let end_surf = (1.0 + surf_hist[ei]) * (1.0 + present_factor * (surf_occ[ei] as f64));
                        // If the underground output itself IS `net.end`, land directly on `net.end`
                        // (only if `nd == net.end_dir`). Otherwise, advance A* state to `(ex + dx, ey + dy)`
                        // — the tile the underground output pushes into — so `(ex, ey)` is never overwritten!
                        let (tx, ty, extra_step_c) = if (ex, ey) == net.end {
                            if nd != net.end_dir {
                                continue;
                            }
                            (ex, ey, 0.0)
                        } else {
                            let ax = ex + dx;
                            let ay = ey + dy;
                            if !in_bounds(ax, ay)
                                || !can_occupy(idx_of(ax, ay))
                                || (no_surf_set.contains(&ay) && (ax, ay) != net.end)
                            {
                                continue;
                            }
                            let ai = idx_of(ax, ay);
                            let ac = (1.0 + surf_hist[ai]) * (1.0 + present_factor * (surf_occ[ai] as f64));
                            (ax, ay, ac)
                        };
                        let ti = idx_of(tx, ty);
                        let ng = node.g + (jump as f64) * 0.9 + UG_PENALTY + span_pen + end_span + end_surf + extra_step_c;
                        let nst = ti * 4 + nd_i as usize;
                        if visited_stamp[nst] != cur_stamp || ng < g_score[nst] - 1e-9 {
                            visited_stamp[nst] = cur_stamp;
                            g_score[nst] = ng;
                            parent_state[nst] = st as u32;
                            parent_step[nst] = Some(RouteStep::Underground {
                                x0: node.x,
                                y0: node.y,
                                x1: ex,
                                y1: ey,
                                dir: nd,
                            });
                            let nh = ((tx - net.end.0).abs() + (ty - net.end.1).abs()) as f64;
                            heap.push(HeapNode {
                                f: ng + nh,
                                g: ng,
                                x: tx,
                                y: ty,
                                dir_idx: nd_i,
                            });
                        }
                    }
                }
            }

            let gs = goal_state?;
            // Reconstruct path steps from `s_state` -> `gs`.
            let mut rev_steps = Vec::new();
            let mut cur = gs;
            let mut landed_on_end_by_ug = false;
            if let Some(RouteStep::Underground { x1, y1, .. }) = parent_step[cur] {
                if (x1, y1) == net.end {
                    landed_on_end_by_ug = true;
                }
            }
            while parent_state[cur] != u32::MAX {
                if let Some(st_step) = parent_step[cur] {
                    rev_steps.push(st_step);
                }
                cur = parent_state[cur] as usize;
            }
            rev_steps.reverse();
            // Add final surface belt on `net.end` facing `net.end_dir` unless we already landed on
            // `net.end` with an `Underground` output!
            if !landed_on_end_by_ug {
                rev_steps.push(RouteStep::Surface {
                    x: net.end.0,
                    y: net.end.1,
                    dir: net.end_dir,
                });
            }
            let routed = RoutedNet { steps: rev_steps };
            apply_route(&routed, 1, &mut surf_occ, &mut tunnel_occ);
            routes[net_i] = Some(routed);
        }

        if !any_rerouted {
            // 0 conflicts across all nets!
            break;
        }
        // Check if any conflicts remain after this pass; if not, we converged!
        let mut conflicts = 0usize;
        for i in 0..n_cells {
            if surf_occ[i] > 1 {
                surf_hist[i] += 0.6;
                conflicts += 1;
            }
            for (occ, history) in tunnel_occ.iter().zip(&mut tunnel_hist) {
                if occ[i] > 1 {
                    history[i] += 0.8;
                    conflicts += 1;
                }
            }
        }
        // Also check fluid-column surface pinch.
        let mut pinch = false;
        for r_opt in &routes {
            if let Some(r) = r_opt {
                if route_has_conflict(r, &surf_occ, &tunnel_occ) {
                    pinch = true;
                    break;
                }
            }
        }
        contacted.fill(false);
        for (source, target, (x, y)) in crossing_contacts(&routes) {
            contacted[source] = true;
            contacted[target] = true;
            surf_hist[idx_of(x, y)] += 1.2;
            conflicts += 1;
        }
        if conflicts == 0 && !pinch {
            let out: Option<Vec<RoutedNet>> = routes.into_iter().collect();
            return out;
        }
        present_factor = (present_factor * 1.18).min(40.0);
    }

    None
}

/// Emit a converged set of `RoutedNet`s directly into `grid`.
pub(crate) fn emit_routed_nets(
    grid: &mut GridBuilder,
    spec: &BeltSpec,
    routed: &[RoutedNet],
) -> Result<(), LayoutError> {
    grid.place_belt_batch(|grid| {
        for step in routed.iter().flat_map(|net| &net.steps) {
            match *step {
                RouteStep::Surface { x, y, dir } => {
                    grid.place_belt_spec(spec, x, y, dir)?;
                }
                RouteStep::Underground { x0, y0, x1, y1, dir } => {
                    grid.place_underground_spec(spec, x0, y0, dir, "input")?;
                    grid.place_underground_spec(spec, x1, y1, dir, "output")?;
                }
            }
        }
        Ok(())
    })
}

/// A free-placed `2x1` / `1x2` splitter node inside the channel routing space.
/// Accepts up to 2 inputs and produces up to 2 outputs (used for both 2-track merge/split
/// and filtered multi-output sorting).
#[derive(Debug, Clone)]
pub(crate) struct ChannelSplitter {
    pub x: i32,
    pub y: i32,
    pub dir: Direction,
    pub input_priority: Option<String>,
    pub output_priority: Option<String>,
    pub filter: Option<crate::schema::SignalId>,
}

impl ChannelSplitter {
    pub(crate) fn size(&self) -> (i32, i32) {
        match self.dir {
            Direction::North | Direction::South => (2, 1),
            Direction::East | Direction::West => (1, 2),
        }
    }

    pub(crate) fn occupied_tiles(&self) -> [(i32, i32); 2] {
        let (w, _h) = self.size();
        if w == 2 {
            [(self.x, self.y), (self.x + 1, self.y)]
        } else {
            [(self.x, self.y), (self.x, self.y + 1)]
        }
    }

    /// Returns `(left_in_tile, right_in_tile)` — the external tiles immediately behind the
    /// splitter's two input ports (facing `self.dir`).
    pub(crate) fn input_pins(&self) -> [(i32, i32); 2] {
        match self.dir {
            Direction::North => [(self.x, self.y + 1), (self.x + 1, self.y + 1)],
            Direction::South => [(self.x + 1, self.y - 1), (self.x, self.y - 1)],
            Direction::East => [(self.x - 1, self.y), (self.x - 1, self.y + 1)],
            Direction::West => [(self.x + 1, self.y + 1), (self.x + 1, self.y)],
        }
    }

    /// Returns `(left_out_tile, right_out_tile)` — the external tiles immediately in front of
    /// the splitter's two output ports (facing `self.dir`).
    pub(crate) fn output_pins(&self) -> [(i32, i32); 2] {
        match self.dir {
            Direction::North => [(self.x, self.y - 1), (self.x + 1, self.y - 1)],
            Direction::South => [(self.x + 1, self.y + 1), (self.x, self.y + 1)],
            Direction::East => [(self.x + 1, self.y), (self.x + 1, self.y + 1)],
            Direction::West => [(self.x - 1, self.y + 1), (self.x - 1, self.y)],
        }
    }
}

/// Search for a free `2x1` North/South splitter position `(sx, sy)` inside `[x_min..=x_max] x [y_min..=y_max]`
/// closest to `preferred_x` (with free input/output pin clearance and avoiding `fluid_columns` and `reserved`).
pub(crate) fn find_free_splitter_spot(
    grid: &GridBuilder,
    dir: Direction,
    preferred_x: i32,
    preferred_y: i32,
    x_min: i32,
    x_max: i32,
    y_min: i32,
    y_max: i32,
    reserved: &HashSet<(i32, i32)>,
    fluid_columns: &[i32],
) -> Option<(i32, i32)> {
    let fluid_set: HashSet<i32> = fluid_columns.iter().copied().collect();
    let mut best: Option<((i32, i32), i32)> = None;
    for sy in y_min..=y_max {
        for sx in x_min..=x_max {
            let cand = ChannelSplitter {
                x: sx,
                y: sy,
                dir,
                input_priority: None,
                output_priority: None,
                filter: None,
            };
            let tiles = cand.occupied_tiles();
            if tiles
                .iter()
                .any(|&(tx, ty)| !grid.belt_tile_is_free(tx, ty) || reserved.contains(&(tx, ty)) || fluid_set.contains(&tx))
            {
                continue;
            }
            // Ensure at least the required pins are free inside the channel.
            let pins_ok = cand
                .input_pins()
                .iter()
                .chain(cand.output_pins().iter())
                .all(|&(px, py)| py >= 0 && !fluid_set.contains(&px) && grid.belt_tile_is_free(px, py) && !reserved.contains(&(px, py)));
            if !pins_ok {
                continue;
            }
            let score = (sx - preferred_x).abs() * 2 + (sy - preferred_y).abs() * 3;
            if best.as_ref().is_none_or(|(_, bs)| score < *bs) {
                best = Some(((sx, sy), score));
            }
        }
    }
    best.map(|(pos, _)| pos)
}

/// Emit free-placed `ChannelSplitter` nodes into `grid` (before routing their incident belt nets).
pub(crate) fn emit_channel_splitters(
    grid: &mut GridBuilder,
    spec: &BeltSpec,
    splitters: &[ChannelSplitter],
) -> Result<(), LayoutError> {
    for sp in splitters {
        let (w, h) = sp.size();
        let in_p = sp.input_priority.clone();
        let out_p = sp.output_priority.clone();
        let flt = sp.filter.clone();
        grid.place_rect(&spec.splitter_name, sp.x, sp.y, w, h, Some(sp.dir), |e| {
            e.input_priority = in_p;
            e.output_priority = out_p;
            e.filter = flt;
        })?;
    }
    Ok(())
}

/// Build a compact 2D folded serpentine filter-splitter tree for `K >= 6` multi-output branches
/// (e.g. `scrap-recycling` with 12 outputs), cutting sorting-cascade width nearly in half!
///
/// Layout (all placed as `ChannelSplitter` nodes + PathFinder-routed exit belts):
/// - Row 1 (`y_bot = y_top + 3`, going East): filters `items[0..half]` at `x = start_x + 4*i`,
///   exiting North at `start_x + 4*i + 1` (interleaved odd offsets `+1, +5, +9, ...`).
/// - U-turn North at `turn_x = start_x + 4*half` from `y_bot + 1` up to `y_top + 1`.
/// - Row 2 (`y_top`, going West): filters `items[half..K-1]` at `x = start_x + 4*k + 2`,
///   exiting North at `start_x + 4*k + 1`? Wait: West-facing splitter at `sx` exits North-West
///   at `sx - 1` -> choose `sx = start_x + 4*k + 3` so its North-West exit is `start_x + 4*k + 2`
///   (interleaved even offsets `+2, +6, +10, ...` — ZERO column collision with Row 1!).
/// - Final item `items[K-1]` exits West from the last Row-2 splitter and turns North!
///
/// Returns `Vec<(item_name, rate, exit_x)>` ready for `ItemRouter`, plus the rightmost X used.
pub(crate) fn place_2d_filter_tree(
    grid: &mut GridBuilder,
    spec: &BeltSpec,
    items: &[(String, f64)],
    start_x: i32,
    y_sort: i32,
    y_bus_end: i32,
    parse_sig: impl Fn(&str) -> crate::schema::SignalId,
) -> Result<(Vec<(String, f64, i32)>, i32), LayoutError> {
    let k = items.len();
    assert!(k >= 4, "place_2d_filter_tree requires k >= 4");
    let half = k / 2;
    let rem = k - half;

    // Ultra-compact 4-tile pitch, 5-tile tall 2-row serpentine filter tree:
    // - Row 1 (East-facing) at `y_bot = y_sort + 3` (`y_bot, y_bot + 1`), splitters at `base_x + i * 4`:
    //   filtered exits at `base_x + i * 4 + 1` (`1, 5, 9, ...`), jumping underground across Row 2!
    // - Row 2 (West-facing) at `y_top = y_sort` (`y_top, y_top + 1`), splitters at `base_x + slot * 4`:
    //   filtered exits at `base_x + slot * 4 - 1` (`..., 11, 7, 3`), final unfiltered at `base_x - 1`!
    // All `k` exits sit at exact 2-tile uniform spacing (`-1, 1, 3, 5, ...`) with ZERO splitter collisions!
    let y_top = y_sort;
    let y_bot = y_sort + 4;
    let base_x = start_x + 2;

    // Entry belt from `start_x` to `base_x - 1` along `y_bot + 1` (East).
    for x in start_x..base_x {
        grid.place_belt_spec(spec, x, y_bot + 1, Direction::East)?;
    }

    let mut splitters: Vec<ChannelSplitter> = Vec::with_capacity(k - 1);
    let mut row1_exits: Vec<(String, f64, i32)> = Vec::with_capacity(half);
    let mut row2_exits: Vec<(String, f64, i32)> = Vec::with_capacity(rem);

    // Row 1 (East-facing): `i = 0..half`
    for i in 0..half {
        let sx = base_x + (i as i32) * 4;
        let (ref name, rate) = items[i];
        splitters.push(ChannelSplitter {
            x: sx,
            y: y_bot,
            dir: Direction::East,
            input_priority: None,
            output_priority: Some("left".into()), // North = filtered
            filter: Some(parse_sig(name)),
        });
        row1_exits.push((name.clone(), rate, sx + 1));
    }

    // Row 2 (West-facing): `j = 0..(rem - 1)` at `slot = half - 1 - j`
    for j in 0..(rem.saturating_sub(1)) {
        let slot = (half as i32) - 1 - (j as i32);
        let sx = base_x + slot * 4;
        let (ref name, rate) = items[half + j];
        splitters.push(ChannelSplitter {
            x: sx,
            y: y_top,
            dir: Direction::West,
            input_priority: None,
            output_priority: Some("right".into()), // North = filtered for West-facing splitter
            filter: Some(parse_sig(name)),
        });
        row2_exits.push((name.clone(), rate, sx - 1));
    }
    emit_channel_splitters(grid, spec, &splitters)?;

    // Place Row 1 unfiltered remainder belts along `y_bot + 1` (East) up to `actual_turn_x`.
    let actual_turn_x = base_x + ((half as i32) - 1) * 4 + 3;
    for i in 0..half {
        let sx = base_x + (i as i32) * 4;
        let stop = if i + 1 == half { actual_turn_x } else { sx + 4 };
        for x in (sx + 1)..stop {
            grid.place_belt_spec(spec, x, y_bot + 1, Direction::East)?;
        }
    }
    // U-turn at `actual_turn_x`: climb North from `y_bot + 1` to `y_top + 1`, then face West into Row 2!
    grid.place_belt_spec(spec, actual_turn_x, y_bot + 1, Direction::North)?;
    for y in (y_top + 2)..=y_bot {
        grid.place_belt_spec(spec, actual_turn_x, y, Direction::North)?;
    }
    grid.place_belt_spec(spec, actual_turn_x, y_top + 1, Direction::West)?;
    // Connect U-turn `(actual_turn_x - 1 ..= first_row2_sx + 1)` West into first Row 2 splitter!
    if rem >= 2 {
        let first_r2_sx = base_x + ((half as i32) - 1) * 4;
        for x in ((first_r2_sx + 1)..actual_turn_x).rev() {
            grid.place_belt_spec(spec, x, y_top + 1, Direction::West)?;
        }
    }

    // Place Row 2 unfiltered remainder belts along `y_top + 1` (West).
    // An odd item count uses the leftmost splitter in both rows. Leave distinct
    // columns for its filtered output and the final remainder.
    let last_splitter_x = base_x + (half as i32 - rem as i32 + 1) * 4;
    let final_col = (base_x - 1).min(last_splitter_x - 3);
    for j in 0..(rem.saturating_sub(1)) {
        let slot = (half as i32) - 1 - (j as i32);
        let sx = base_x + slot * 4;
        let next_stop = if j + 1 == rem - 1 { final_col } else { sx - 3 };
        for x in (next_stop..sx).rev() {
            let d = if j + 1 == rem - 1 && x == next_stop {
                Direction::North
            } else {
                Direction::West
            };
            grid.place_belt_spec(spec, x, y_top + 1, d)?;
        }
    }
    let last_col = if rem >= 2 { final_col } else { actual_turn_x };
    let (ref last_name, last_rate) = items[k - 1];
    row2_exits.push((last_name.clone(), last_rate, last_col));

    // Route ALL `k` filtered exits North to `y_bus_end` via PathFinder!
    // Row 1 exits jump cleanly underground over Row 2's Westbound remainder belt!
    let mut pf_nets = Vec::with_capacity(k);
    let mut x_min = start_x.min(last_col);
    let mut x_max = actual_turn_x;
    for &(_, _, col) in &row1_exits {
        x_min = x_min.min(col);
        x_max = x_max.max(col);
        // Row 1 splitters face East -> output enters `(col, y_bot)` moving East!
        // PathFinder MUST place a North surface corner belt at `(col, y_bot)` before diving underground!
        pf_nets.push(ChannelNet {
            start: (col, y_bot),
            start_dir: Direction::East,
            end: (col, y_bus_end),
            end_dir: Direction::North,
        });
    }
    for (idx_r2, &(_, _, col)) in row2_exits.iter().enumerate() {
        x_min = x_min.min(col);
        x_max = x_max.max(col);
        // Row 2 splitters face West (except the final unfiltered belt which already turns North at `y_top + 1`).
        let s_dir = if idx_r2 + 1 == row2_exits.len() {
            Direction::North
        } else {
            Direction::West
        };
        pf_nets.push(ChannelNet {
            start: (col, y_top),
            start_dir: s_dir,
            end: (col, y_bus_end),
            end_dir: Direction::North,
        });
    }

    let routed = route_channel_nets(
        grid,
        spec,
        &pf_nets,
        &[],
        x_min - 1,
        x_max + 1,
        y_bus_end,
        y_bot,
    )
    .ok_or(LayoutError::FilterTreeRouting)?;
    emit_routed_nets(grid, spec, &routed)?;

    let mut ports_out = Vec::with_capacity(k);
    ports_out.extend(row1_exits);
    ports_out.extend(row2_exits);
    Ok((ports_out, actual_turn_x + 1))
}

/// Specification of one active bus item inside a partition `[x_left ..= x_right]`.
/// Only the West/East boundary anchors `(x_left, y_row)` and `(x_right, y_row)` are fixed;
/// the interior path and T-splitter placement deform freely inside the partition!
#[derive(Debug, Clone)]
pub(crate) struct PartitionBusTrackSpec {
    pub y_row: i32,
    pub dir: Direction,
    /// Present when this track enters/exits at the West boundary anchor `(x_left, y_row)`.
    pub has_west_anchor: bool,
    /// Present when this track enters/exits at the East boundary anchor `(x_right, y_row)`.
    pub has_east_anchor: bool,
    /// Branch machine-side terminal X at `y = y_branch_top` and whether it is a branch input (`true`)
    /// or branch output (`false`).
    pub branch_x: i32,
    pub is_branch_input: bool,
    /// Whether this track is an overflow track (gives priority to branch tap).
    pub is_overflow: bool,
}

/// Result of `route_partition_bus_compact`: the minimum achievable channel height `best_y_bottom`,
/// all free-placed T-splitters, and all converged belt routes.
#[derive(Debug, Clone)]
pub(crate) struct PartitionBusSolution {
    #[allow(dead_code)]
    pub best_y_bottom: i32,
    pub splitters: Vec<ChannelSplitter>,
    pub nets: Vec<RoutedNet>,
}

/// Unified Partition-Level Bus + Branch Router:
/// Fixes ONLY the West/East partition boundary anchors `(x_left, y_row)` & `(x_right, y_row)`
/// and branch terminals `(branch_x, y_bot)`, places zero splitters on direct-launch /
/// direct-termination tracks, freely optimizes T-splitter positions on pass-through tracks,
/// keeps `protected_rows` (pass-through bus lanes & fluid rows) clear for underground hops,
/// and iteratively shrinks vertical routing height to find the most compact collision-free layout!
#[allow(dead_code)]
pub(crate) fn route_partition_bus_compact(
    grid: &GridBuilder,
    spec: &BeltSpec,
    tracks: &[PartitionBusTrackSpec],
    protected_rows: &[i32],
    fluid_columns: &[i32],
    x_left: i32,
    x_right: i32,
    y_bus_top: i32,
    y_min_bottom: i32,
    y_max_bottom: i32,
) -> Option<PartitionBusSolution> {
    let protected_set: HashSet<i32> = protected_rows.iter().copied().collect();

    for y_bot in y_min_bottom..=y_max_bottom {
        let mut splitters = Vec::new();
        let mut reserved: HashSet<(i32, i32)> = HashSet::new();
        let mut nets = Vec::new();
        let mut ok = true;

        // Reserve all fixed boundary anchors and branch terminals so splitters never sit on them.
        for t in tracks {
            if t.has_west_anchor {
                reserved.insert((x_left, t.y_row));
            }
            if t.has_east_anchor {
                reserved.insert((x_right, t.y_row));
            }
            reserved.insert((t.branch_x, y_bot));
        }

        // Build base scratch grid with existing obstacles + protected pass-through/fluid rows.
        let mut scratch = GridBuilder::new();
        for y in y_bus_top..=y_bot {
            let is_prot = protected_set.contains(&y);
            for x in x_left..=x_right {
                if !grid.belt_tile_is_free(x, y) || (is_prot && !reserved.contains(&(x, y))) {
                    let _ = scratch.place_pipe(x, y);
                }
            }
        }

        // Emit fixed straight horizontal boundary-anchor belts at `(x_left, y_row)` and
        // `(x_right, y_row)` so adjacent partitions & fold seams always see plain horizontal belts!
        let mut boundary_steps: Vec<RouteStep> = Vec::new();
        for t in tracks {
            if t.has_west_anchor {
                boundary_steps.push(RouteStep::Surface { x: x_left, y: t.y_row, dir: t.dir });
                let _ = scratch.place_pipe(x_left, t.y_row);
            }
            if t.has_east_anchor {
                boundary_steps.push(RouteStep::Surface { x: x_right, y: t.y_row, dir: t.dir });
                let _ = scratch.place_pipe(x_right, t.y_row);
            }
        }
        let x_in_l = x_left + 1;
        let x_in_r = x_right - 1;
        if x_in_l > x_in_r {
            continue;
        }

        for t in tracks {
            match (t.dir, t.has_west_anchor, t.has_east_anchor) {
                // Eastbound direct termination (no East continuation): 0 splitters!
                (Direction::East, true, false) if t.is_branch_input => {
                    nets.push(ChannelNet {
                        start: (x_in_l, t.y_row),
                        start_dir: Direction::East,
                        end: (t.branch_x, y_bot),
                        end_dir: Direction::South,
                    });
                }
                // Eastbound direct launch (no West incoming): 0 splitters!
                (Direction::East, false, true) if !t.is_branch_input => {
                    nets.push(ChannelNet {
                        start: (t.branch_x, y_bot),
                        start_dir: Direction::North,
                        end: (x_in_r, t.y_row),
                        end_dir: Direction::East,
                    });
                }
                // Westbound direct termination (no West continuation): 0 splitters!
                (Direction::West, false, true) if t.is_branch_input => {
                    nets.push(ChannelNet {
                        start: (x_in_r, t.y_row),
                        start_dir: Direction::West,
                        end: (t.branch_x, y_bot),
                        end_dir: Direction::South,
                    });
                }
                // Westbound direct launch (no East incoming): 0 splitters!
                (Direction::West, true, false) if !t.is_branch_input => {
                    nets.push(ChannelNet {
                        start: (t.branch_x, y_bot),
                        start_dir: Direction::North,
                        end: (x_in_l, t.y_row),
                        end_dir: Direction::West,
                    });
                }
                // True T-junction (enters one side AND exits the other): freely place a 1x2
                // `ChannelSplitter` anywhere in the open 2D interior `[x_in_l..=x_in_r]`!
                (dir, true, true) if matches!(dir, Direction::East | Direction::West) => {
                    let sp_min_x = x_in_l + 1;
                    let sp_max_x = x_in_r - 1;
                    if sp_min_x > sp_max_x {
                        ok = false;
                        break;
                    }
                    let pref_x = t.branch_x.clamp(sp_min_x, sp_max_x);
                    let pref_y = t.y_row.clamp(y_bus_top, (y_bot - 2).max(y_bus_top));
                    let Some((sx, sy)) = find_free_splitter_spot(
                        &scratch,
                        dir,
                        pref_x,
                        pref_y,
                        sp_min_x,
                        sp_max_x,
                        y_bus_top,
                        (y_bot - 2).max(y_bus_top),
                        &reserved,
                        fluid_columns,
                    ) else {
                        ok = false;
                        break;
                    };
                    let (in_prio, out_prio) = if t.is_branch_input {
                        let out_p = if t.is_overflow {
                            Some(if dir == Direction::West { "left" } else { "right" }.to_string())
                        } else {
                            None
                        };
                        (None, out_p)
                    } else {
                        let p = if dir == Direction::West { "right" } else { "left" }.to_string();
                        (Some(p.clone()), Some(p))
                    };
                    let sp = ChannelSplitter {
                        x: sx,
                        y: sy,
                        dir,
                        input_priority: in_prio,
                        output_priority: out_prio,
                        filter: None,
                    };
                    for &(ox, oy) in &sp.occupied_tiles() {
                        reserved.insert((ox, oy));
                    }
                    for &(px, py) in sp.input_pins().iter().chain(sp.output_pins().iter()) {
                        reserved.insert((px, py));
                    }
                    let in_pins = sp.input_pins();
                    let out_pins = sp.output_pins();
                    if dir == Direction::East {
                        if t.is_branch_input {
                            nets.push(ChannelNet { start: (x_in_l, t.y_row), start_dir: Direction::East, end: in_pins[0], end_dir: Direction::East });
                            nets.push(ChannelNet { start: out_pins[0], start_dir: Direction::East, end: (x_in_r, t.y_row), end_dir: Direction::East });
                            nets.push(ChannelNet { start: out_pins[1], start_dir: Direction::East, end: (t.branch_x, y_bot), end_dir: Direction::South });
                        } else {
                            nets.push(ChannelNet { start: (x_in_l, t.y_row), start_dir: Direction::East, end: in_pins[0], end_dir: Direction::East });
                            nets.push(ChannelNet { start: (t.branch_x, y_bot), start_dir: Direction::North, end: in_pins[1], end_dir: Direction::East });
                            nets.push(ChannelNet { start: out_pins[0], start_dir: Direction::East, end: (x_in_r, t.y_row), end_dir: Direction::East });
                        }
                    } else {
                        if t.is_branch_input {
                            nets.push(ChannelNet { start: (x_in_r, t.y_row), start_dir: Direction::West, end: in_pins[1], end_dir: Direction::West });
                            nets.push(ChannelNet { start: out_pins[1], start_dir: Direction::West, end: (x_in_l, t.y_row), end_dir: Direction::West });
                            nets.push(ChannelNet { start: out_pins[0], start_dir: Direction::West, end: (t.branch_x, y_bot), end_dir: Direction::South });
                        } else {
                            nets.push(ChannelNet { start: (x_in_r, t.y_row), start_dir: Direction::West, end: in_pins[1], end_dir: Direction::West });
                            nets.push(ChannelNet { start: (t.branch_x, y_bot), start_dir: Direction::North, end: in_pins[0], end_dir: Direction::West });
                            nets.push(ChannelNet { start: out_pins[1], start_dir: Direction::West, end: (x_in_l, t.y_row), end_dir: Direction::West });
                        }
                    }
                    splitters.push(sp);
                }
                _ => {
                    ok = false;
                    break;
                }
            }
        }
        if !ok {
            continue;
        }

        if emit_channel_splitters(&mut scratch, spec, &splitters).is_err() {
            continue;
        }
        if let Some(mut routed) = route_channel_nets(
            &scratch,
            spec,
            &nets,
            fluid_columns,
            x_in_l,
            x_in_r,
            y_bus_top,
            y_bot,
        ) {
            routed.push(RoutedNet { steps: boundary_steps });
            return Some(PartitionBusSolution {
                best_y_bottom: y_bot,
                splitters,
                nets: routed,
            });
        }
    }
    None
}

/// One item output carried on a branch's mixed output belt, to be freely filtered and routed
/// directly to its target bus track inside the partition (including bus-deferred filtering!).
#[derive(Debug, Clone)]
pub(crate) struct FreeFilterItemSpec {
    pub item_name: String,
    pub tracks: Vec<PartitionBusTrackSpec>,
}

/// A 2-track branch input or output port (e.g. high-throughput `scrap` 2-belt feed) merged/split
/// via a freely placed `ChannelSplitter` inside the SAME partition search (zero right-side exile!).
#[derive(Debug, Clone)]
pub(crate) struct FreeTwoTrackPortSpec {
    pub branch_x: i32,
    pub is_branch_input: bool,
    pub tracks: [PartitionBusTrackSpec; 2],
}

/// Double-row paired input (same item feeding both `west_x` and `east_x` of a double-row branch)
/// fed from 1 track (1-to-2 free splitter) or 2 tracks (2-to-2 free balancer splitter)!
#[derive(Debug, Clone)]
pub(crate) struct FreeDualInputSpec {
    pub west_x: i32,
    pub east_x: i32,
    pub tracks: Vec<PartitionBusTrackSpec>,
}

/// Unified Free-Evolution Partition Solver:
/// Only the West/East partition boundary anchors `(x_left, y_row)` / `(x_right, y_row)` and
/// machine-side belt endpoints are fixed. Every filter splitter (4 orientations x 2 filter sides),
/// 2-track merge/split splitter, bus T-splitter, and connecting belt/underground is freely placed
/// and routed across the ENTIRE open 2D partition canvas (including open/non-protected item-bus
/// rows above the fluid bus!) by PathFinder A* + Negotiated Congestion.
pub(crate) fn solve_free_partition(
    grid: &GridBuilder,
    spec: &BeltSpec,
    single_tracks: &[PartitionBusTrackSpec],
    two_track_ports: &[FreeTwoTrackPortSpec],
    dual_inputs: &[FreeDualInputSpec],
    mixed_output: Option<(i32, &[FreeFilterItemSpec])>,
    fluid_rows: &[i32],
    pass_through_rows: &[i32],
    fluid_columns: &[i32],
    x_left: i32,
    x_right: i32,
    y_bus_top: i32,
    y_min_bottom: i32,
    y_max_bottom: i32,
    parse_sig: impl Fn(&str) -> crate::schema::SignalId,
) -> Option<PartitionBusSolution> {
    let fluid_row_set: HashSet<i32> = fluid_rows.iter().copied().collect();
    let pass_row_set: HashSet<i32> = pass_through_rows.iter().copied().collect();
    let fluid_set: HashSet<i32> = fluid_columns.iter().copied().collect();

    for y_bot in y_min_bottom..=y_max_bottom {
        let mut splitters: Vec<ChannelSplitter> = Vec::new();
        let mut reserved: HashSet<(i32, i32)> = HashSet::new();
        let mut nets: Vec<ChannelNet> = Vec::new();
        let mut boundary_steps: Vec<RouteStep> = Vec::new();
        let mut ok = true;

        // 1. Reserve all fixed boundary anchors & branch terminals.
        let mut anchor_specs: Vec<(i32, Direction, bool, bool)> = Vec::new();
        for t in single_tracks {
            anchor_specs.push((t.y_row, t.dir, t.has_west_anchor, t.has_east_anchor));
            reserved.insert((t.branch_x, y_bot));
        }
        for tp in two_track_ports {
            reserved.insert((tp.branch_x, y_bot));
            for t in &tp.tracks {
                anchor_specs.push((t.y_row, t.dir, t.has_west_anchor, t.has_east_anchor));
            }
        }
        for di in dual_inputs {
            reserved.insert((di.west_x, y_bot));
            reserved.insert((di.east_x, y_bot));
            for t in &di.tracks {
                anchor_specs.push((t.y_row, t.dir, t.has_west_anchor, t.has_east_anchor));
            }
        }
        if let Some((src_x, items)) = mixed_output {
            reserved.insert((src_x, y_bot));
            for it in items {
                for t in &it.tracks {
                    anchor_specs.push((t.y_row, t.dir, t.has_west_anchor, t.has_east_anchor));
                }
            }
        }
        let x_in_l_pre = x_left + 1;
        let x_in_r_pre = x_right - 1;
        for (y_row, dir, has_w, has_e) in anchor_specs {
            if has_w && reserved.insert((x_left, y_row)) {
                boundary_steps.push(RouteStep::Surface { x: x_left, y: y_row, dir });
                reserved.insert((x_in_l_pre, y_row));
            }
            if has_e && reserved.insert((x_right, y_row)) {
                boundary_steps.push(RouteStep::Surface { x: x_right, y: y_row, dir });
                reserved.insert((x_in_r_pre, y_row));
            }
        }

        let x_in_l = x_left + 1;
        let x_in_r = x_right - 1;
        if x_in_l + 2 > x_in_r {
            continue;
        }

        // Build two scratch grids:
        // - `scratch` (for splitter placement): blocks `grid` obstacles + fluid rows + pass-through bus rows!
        // - `scratch_route` (for PathFinder belt routing): blocks `grid` obstacles + fluid rows + boundary anchors,
        //   leaving pass-through item rows crossable vertically (registered via `mark_foreign_if_item_row`)!
        let mut scratch = GridBuilder::new();
        let mut scratch_route = GridBuilder::new();
        for y in y_bus_top..=y_bot {
            let is_fluid = fluid_row_set.contains(&y);
            let is_pass = pass_row_set.contains(&y);
            for x in x_left..=x_right {
                if !grid.belt_tile_is_free(x, y) || (is_fluid && !reserved.contains(&(x, y))) {
                    let _ = scratch.place_pipe(x, y);
                    if let Some(entity) = grid.entity_at(x, y).filter(|e| e.name == spec.underground_name)
                        && let Some(kind) = entity.io_type.as_deref()
                    {
                        scratch_route.place_underground_spec(spec, x, y, crate::topology::dir(entity), kind).ok()?;
                    } else {
                        scratch_route.place_pipe(x, y).ok()?;
                    }
                } else if is_pass && !reserved.contains(&(x, y)) {
                    let _ = scratch.place_pipe(x, y);
                }
            }
        }
        for step in &boundary_steps {
            if let RouteStep::Surface { x, y, .. } = *step {
                let _ = scratch.place_pipe(x, y);
                let _ = scratch_route.place_pipe(x, y);
            }
        }

        // Helper: connect a single bus track endpoint `(pin, pin_dir)` to its West/East boundary
        // anchors, placing a free T-splitter ONLY if both anchors exist (`has_west && has_east`).
        let connect_bus_track = |y_row: i32,
                                     dir: Direction,
                                     has_w: bool,
                                     has_e: bool,
                                     is_input: bool,
                                     is_overflow: bool,
                                     pin: (i32, i32),
                                     pin_dir: Direction,
                                     splitters: &mut Vec<ChannelSplitter>,
                                     reserved: &mut HashSet<(i32, i32)>,
                                     nets: &mut Vec<ChannelNet>|
         -> bool {
            match (dir, has_w, has_e) {
                (Direction::East, true, false) if is_input => {
                    nets.push(ChannelNet { start: (x_in_l, y_row), start_dir: Direction::East, end: pin, end_dir: pin_dir });
                    true
                }
                (Direction::East, false, true) if !is_input => {
                    nets.push(ChannelNet { start: pin, start_dir: pin_dir, end: (x_in_r, y_row), end_dir: Direction::East });
                    true
                }
                (Direction::West, false, true) if is_input => {
                    nets.push(ChannelNet { start: (x_in_r, y_row), start_dir: Direction::West, end: pin, end_dir: pin_dir });
                    true
                }
                (Direction::West, true, false) if !is_input => {
                    nets.push(ChannelNet { start: pin, start_dir: pin_dir, end: (x_in_l, y_row), end_dir: Direction::West });
                    true
                }
                (d, true, true) if matches!(d, Direction::East | Direction::West) => {
                    let pref_x = pin.0.clamp(x_in_l + 1, x_in_r - 1);
                    let pref_y = y_row.clamp(y_bus_top, (y_bot - 2).max(y_bus_top));
                    let Some((sx, sy)) = find_free_splitter_spot(
                        &scratch,
                        d,
                        pref_x,
                        pref_y,
                        x_in_l + 1,
                        x_in_r - 1,
                        y_bus_top,
                        (y_bot - 2).max(y_bus_top),
                        reserved,
                        fluid_columns,
                    ) else {
                        return false;
                    };
                    let (in_prio, out_prio) = if is_input {
                        let out_p = if is_overflow {
                            Some(if d == Direction::West { "left" } else { "right" }.to_string())
                        } else {
                            None
                        };
                        (None, out_p)
                    } else {
                        let p = if d == Direction::West { "right" } else { "left" }.to_string();
                        (Some(p.clone()), Some(p))
                    };
                    let sp = ChannelSplitter {
                        x: sx,
                        y: sy,
                        dir: d,
                        input_priority: in_prio,
                        output_priority: out_prio,
                        filter: None,
                    };
                    for &(ox, oy) in &sp.occupied_tiles() {
                        reserved.insert((ox, oy));
                    }
                    for &(px, py) in sp.input_pins().iter().chain(sp.output_pins().iter()) {
                        reserved.insert((px, py));
                    }
                    let in_pins = sp.input_pins();
                    let out_pins = sp.output_pins();
                    if d == Direction::East {
                        if is_input {
                            nets.push(ChannelNet { start: (x_in_l, y_row), start_dir: Direction::East, end: in_pins[0], end_dir: Direction::East });
                            nets.push(ChannelNet { start: out_pins[0], start_dir: Direction::East, end: (x_in_r, y_row), end_dir: Direction::East });
                            nets.push(ChannelNet { start: out_pins[1], start_dir: Direction::East, end: pin, end_dir: pin_dir });
                        } else {
                            nets.push(ChannelNet { start: (x_in_l, y_row), start_dir: Direction::East, end: in_pins[0], end_dir: Direction::East });
                            nets.push(ChannelNet { start: pin, start_dir: pin_dir, end: in_pins[1], end_dir: Direction::East });
                            nets.push(ChannelNet { start: out_pins[0], start_dir: Direction::East, end: (x_in_r, y_row), end_dir: Direction::East });
                        }
                    } else if is_input {
                        nets.push(ChannelNet { start: (x_in_r, y_row), start_dir: Direction::West, end: in_pins[1], end_dir: Direction::West });
                        nets.push(ChannelNet { start: out_pins[1], start_dir: Direction::West, end: (x_in_l, y_row), end_dir: Direction::West });
                        nets.push(ChannelNet { start: out_pins[0], start_dir: Direction::West, end: pin, end_dir: pin_dir });
                    } else {
                        nets.push(ChannelNet { start: (x_in_r, y_row), start_dir: Direction::West, end: in_pins[1], end_dir: Direction::West });
                        nets.push(ChannelNet { start: pin, start_dir: pin_dir, end: in_pins[0], end_dir: Direction::West });
                        nets.push(ChannelNet { start: out_pins[1], start_dir: Direction::West, end: (x_in_l, y_row), end_dir: Direction::West });
                    }
                    splitters.push(sp);
                    true
                }
                _ => false,
            }
        };

        // 2. Single-track direct ports
        for t in single_tracks {
            let pin_dir = if t.is_branch_input { Direction::South } else { Direction::North };
            if !connect_bus_track(
                t.y_row,
                t.dir,
                t.has_west_anchor,
                t.has_east_anchor,
                t.is_branch_input,
                t.is_overflow,
                (t.branch_x, y_bot),
                pin_dir,
                &mut splitters,
                &mut reserved,
                &mut nets,
            ) {
                ok = false;
                break;
            }
        }
        if !ok {
            continue;
        }

        // 3. Two-track merge/split ports placed freely inside the SAME partition!
        for tp in two_track_ports {
            let sp_dir = if tp.is_branch_input { Direction::South } else { Direction::North };
            let pref_y = ((tp.tracks[0].y_row + y_bot) / 2).clamp(y_bus_top + 1, (y_bot - 2).max(y_bus_top + 1));
            let Some((sx, sy)) = find_free_splitter_spot(
                &scratch,
                sp_dir,
                tp.branch_x.clamp(x_in_l + 1, x_in_r - 2),
                pref_y,
                x_in_l + 1,
                x_in_r - 2,
                y_bus_top + 1,
                (y_bot - 2).max(y_bus_top + 1),
                &reserved,
                fluid_columns,
            ) else {
                ok = false;
                break;
            };
            let prio = if tp.is_branch_input { "right" } else { "left" };
            let sp = ChannelSplitter {
                x: sx,
                y: sy,
                dir: sp_dir,
                input_priority: Some(prio.into()),
                output_priority: Some(prio.into()),
                filter: None,
            };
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
                // South-facing merge splitter: tracks[0]->in[1](right/prio), tracks[1]->in[0](left), out[1]->branch_x!
                if !connect_bus_track(tp.tracks[0].y_row, tp.tracks[0].dir, tp.tracks[0].has_west_anchor, tp.tracks[0].has_east_anchor, true, tp.tracks[0].is_overflow, in_pins[1], Direction::South, &mut splitters, &mut reserved, &mut nets)
                    || !connect_bus_track(tp.tracks[1].y_row, tp.tracks[1].dir, tp.tracks[1].has_west_anchor, tp.tracks[1].has_east_anchor, true, tp.tracks[1].is_overflow, in_pins[0], Direction::South, &mut splitters, &mut reserved, &mut nets)
                {
                    ok = false;
                    break;
                }
                nets.push(ChannelNet { start: out_pins[1], start_dir: Direction::South, end: (tp.branch_x, y_bot), end_dir: Direction::South });
            } else {
                // North-facing split splitter: branch_x->in[0](left/prio), out[0]->tracks[0], out[1]->tracks[1]!
                nets.push(ChannelNet { start: (tp.branch_x, y_bot), start_dir: Direction::North, end: in_pins[0], end_dir: Direction::North });
                if !connect_bus_track(tp.tracks[0].y_row, tp.tracks[0].dir, tp.tracks[0].has_west_anchor, tp.tracks[0].has_east_anchor, false, tp.tracks[0].is_overflow, out_pins[0], Direction::North, &mut splitters, &mut reserved, &mut nets)
                    || !connect_bus_track(tp.tracks[1].y_row, tp.tracks[1].dir, tp.tracks[1].has_west_anchor, tp.tracks[1].has_east_anchor, false, tp.tracks[1].is_overflow, out_pins[1], Direction::North, &mut splitters, &mut reserved, &mut nets)
                {
                    ok = false;
                    break;
                }
            }
        }
        if !ok {
            continue;
        }

        // 3b. Double-row paired inputs (1-to-2 or 2-to-2 free balancer splitter inside the partition!)
        for di in dual_inputs {
            let mid_x = ((di.west_x + di.east_x) / 2).clamp(x_in_l + 1, x_in_r - 2);
            let pref_y = ((di.tracks[0].y_row + y_bot) / 2).clamp(y_bus_top + 1, (y_bot - 2).max(y_bus_top + 1));
            let Some((sx, sy)) = find_free_splitter_spot(
                &scratch,
                Direction::South,
                mid_x,
                pref_y,
                x_in_l + 1,
                x_in_r - 2,
                y_bus_top + 1,
                (y_bot - 2).max(y_bus_top + 1),
                &reserved,
                fluid_columns,
            ) else {
                ok = false;
                break;
            };
            let sp = ChannelSplitter {
                x: sx,
                y: sy,
                dir: Direction::South,
                input_priority: None,
                output_priority: None,
                filter: None,
            };
            for &(ox, oy) in &sp.occupied_tiles() {
                reserved.insert((ox, oy));
            }
            for &(px, py) in sp.input_pins().iter().chain(sp.output_pins().iter()) {
                reserved.insert((px, py));
            }
            let in_pins = sp.input_pins();
            let out_pins = sp.output_pins();
            splitters.push(sp);

            // South-facing: out[1] = right (West side x), out[0] = left (East side x+1)!
            if di.tracks.len() == 1 {
                let t = &di.tracks[0];
                if !connect_bus_track(t.y_row, t.dir, t.has_west_anchor, t.has_east_anchor, true, t.is_overflow, in_pins[1], Direction::South, &mut splitters, &mut reserved, &mut nets) {
                    ok = false;
                    break;
                }
            } else if di.tracks.len() == 2 {
                let (t0, t1) = (&di.tracks[0], &di.tracks[1]);
                if !connect_bus_track(t0.y_row, t0.dir, t0.has_west_anchor, t0.has_east_anchor, true, t0.is_overflow, in_pins[1], Direction::South, &mut splitters, &mut reserved, &mut nets)
                    || !connect_bus_track(t1.y_row, t1.dir, t1.has_west_anchor, t1.has_east_anchor, true, t1.is_overflow, in_pins[0], Direction::South, &mut splitters, &mut reserved, &mut nets)
                {
                    ok = false;
                    break;
                }
            } else {
                ok = false;
                break;
            }
            nets.push(ChannelNet { start: out_pins[1], start_dir: Direction::South, end: (di.west_x, y_bot), end_dir: Direction::South });
            nets.push(ChannelNet { start: out_pins[0], start_dir: Direction::South, end: (di.east_x, y_bot), end_dir: Direction::South });
        }
        if !ok {
            continue;
        }

        // 4. Free-Placed Multi-Output Filter Chain (4 orientations x 2 filter sides, freely placed
        //    across BOTH open item-bus rows AND the tight channel below — zero hardcoded template!)
        if let Some((src_x, raw_items)) = mixed_output {
            if raw_items.len() >= 2 {
                // Order items by descending `y_row` (lowest bus rows filtered first, highest rows
                // deferred naturally up into the upper bus!).
                let mut order: Vec<usize> = (0..raw_items.len()).collect();
                order.sort_by_key(|&i| (std::cmp::Reverse(raw_items[i].tracks[0].y_row), raw_items[i].tracks[0].dir == Direction::East));

                let mut cur_rem_pin = (src_x, y_bot);
                let mut cur_rem_dir = Direction::North;

                // Helper to connect a filtered output pin to 1 or 2 bus tracks!
                let connect_item_tracks = |tracks: &[PartitionBusTrackSpec],
                                           pin: (i32, i32),
                                           pin_dir: Direction,
                                           splitters: &mut Vec<ChannelSplitter>,
                                           reserved: &mut HashSet<(i32, i32)>,
                                           nets: &mut Vec<ChannelNet>|
                 -> bool {
                    if tracks.len() == 1 {
                        let t = &tracks[0];
                        connect_bus_track(t.y_row, t.dir, t.has_west_anchor, t.has_east_anchor, false, t.is_overflow, pin, pin_dir, splitters, reserved, nets)
                    } else if tracks.len() == 2 {
                        let pref_x = pin.0.clamp(x_in_l + 1, x_in_r - 2);
                        let pref_y = ((pin.1 + tracks[0].y_row) / 2).clamp(y_bus_top + 1, (y_bot - 1).max(y_bus_top + 1));
                        let Some((sx, sy)) = find_free_splitter_spot(
                            &scratch,
                            Direction::North,
                            pref_x,
                            pref_y,
                            x_in_l + 1,
                            x_in_r - 2,
                            y_bus_top + 1,
                            (y_bot - 1).max(y_bus_top + 1),
                            reserved,
                            fluid_columns,
                        ) else {
                            return false;
                        };
                        let sp = ChannelSplitter {
                            x: sx,
                            y: sy,
                            dir: Direction::North,
                            input_priority: Some("left".into()),
                            output_priority: Some("left".into()),
                            filter: None,
                        };
                        for &(ox, oy) in &sp.occupied_tiles() {
                            reserved.insert((ox, oy));
                        }
                        for &(px, py) in sp.input_pins().iter().chain(sp.output_pins().iter()) {
                            reserved.insert((px, py));
                        }
                        let in_p = sp.input_pins()[0];
                        let out_p = sp.output_pins();
                        splitters.push(sp);
                        nets.push(ChannelNet { start: pin, start_dir: pin_dir, end: in_p, end_dir: Direction::North });
                        let (t0, t1) = (&tracks[0], &tracks[1]);
                        connect_bus_track(t0.y_row, t0.dir, t0.has_west_anchor, t0.has_east_anchor, false, t0.is_overflow, out_p[0], Direction::North, splitters, reserved, nets)
                            && connect_bus_track(t1.y_row, t1.dir, t1.has_west_anchor, t1.has_east_anchor, false, t1.is_overflow, out_p[1], Direction::North, splitters, reserved, nets)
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
                        // Last unfiltered item: 0 filter splitters!
                        if !connect_item_tracks(&it.tracks, cur_rem_pin, cur_rem_dir, &mut splitters, &mut reserved, &mut nets) {
                            ok = false;
                            break;
                        }
                        break;
                    }

                    let next_t0 = &raw_items[order[step_idx + 1]].tracks[0];
                    let next_target_x = if next_t0.dir == Direction::West { x_in_l } else { x_in_r };
                    let next_pt = (next_target_x, next_t0.y_row);

                    // Graph Simplification Rule #1 (Filter+Merge Fusion):
                    // If this item has 1 track with BOTH West and East anchors (`has_west && has_east`),
                    // fuse the filter splitter and bus-merge T-splitter into ONE 2-in 2-out splitter:
                    //   in[a] <- mixed remainder belt, in[1-a] <- upstream bus anchor (pure item_i)
                    //   out[filt] -> downstream bus anchor (merged pure item_i!), out[rem] -> next filter!
                    let can_fuse_merge = it.tracks.len() == 1
                        && t0.has_west_anchor
                        && t0.has_east_anchor
                        && matches!(t0.dir, Direction::East | Direction::West);
                    let bus_in_pt = if t0.dir == Direction::East { (x_in_l, t0.y_row) } else { (x_in_r, t0.y_row) };
                    let bus_out_pt = if t0.dir == Direction::East { (x_in_r, t0.y_row) } else { (x_in_l, t0.y_row) };

                    // Freely search ALL `(sx, sy)` in `[x_in_l+1..=x_in_r-1] x [y_bus_top..=y_bot-1]`,
                    // ALL 4 orientations, and BOTH filter output sides (`left` / `right`)!
                    let mut best_cand: Option<(i32, ChannelSplitter, (i32, i32), Option<(i32, i32)>, (i32, i32), (i32, i32))> = None;
                    for &d in &[Direction::North, Direction::East, Direction::West, Direction::South] {
                        let (w, h) = match d {
                            Direction::North | Direction::South => (2, 1),
                            Direction::East | Direction::West => (1, 2),
                        };
                        let y_hi = (y_bot - h).max(y_bus_top);
                        let x_hi = (x_in_r - w).max(x_in_l + 1);
                        for sy in y_bus_top..=y_hi {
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
                                if occ.iter().any(|&(tx, ty)| {
                                    !scratch.is_free(tx, ty)
                                        || reserved.contains(&(tx, ty))
                                        || fluid_set.contains(&tx)
                                }) {
                                    continue;
                                }
                                let in_pins = cand.input_pins();
                                let out_pins = cand.output_pins();
                                let pin_ok = |(px, py): (i32, i32)| {
                                    px >= x_in_l
                                        && px <= x_in_r
                                        && py >= y_bus_top
                                        && py <= y_bot
                                        && scratch.is_free(px, py)
                                        && !reserved.contains(&(px, py))
                                        && !fluid_set.contains(&px)
                                };
                                if !pin_ok(out_pins[0]) || !pin_ok(out_pins[1]) {
                                    continue;
                                }
                                let (in_pin, bus_merge_in_pin, in_dist) = if can_fuse_merge {
                                    if !pin_ok(in_pins[0]) || !pin_ok(in_pins[1]) {
                                        continue;
                                    }
                                    let c0 = (in_pins[0].0 - cur_rem_pin.0).abs() + (in_pins[0].1 - cur_rem_pin.1).abs()
                                        + (in_pins[1].0 - bus_in_pt.0).abs() + (in_pins[1].1 - bus_in_pt.1).abs();
                                    let c1 = (in_pins[1].0 - cur_rem_pin.0).abs() + (in_pins[1].1 - cur_rem_pin.1).abs()
                                        + (in_pins[0].0 - bus_in_pt.0).abs() + (in_pins[0].1 - bus_in_pt.1).abs();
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
                                for filt_side in 0..2usize {
                                    let filt_pin = out_pins[filt_side];
                                    let rem_pin = out_pins[1 - filt_side];
                                    let filt_dist = (filt_pin.0 - target_pt.0).abs() + (filt_pin.1 - target_pt.1).abs();
                                    let rem_dist = (rem_pin.0 - next_pt.0).abs() + (rem_pin.1 - next_pt.1).abs();
                                    let row_dist = (filt_pin.1 - t0.y_row).abs();
                                    let crowd_pen = if in_dist <= 1 { 8 } else { 0 };
                                    let (rdx, rdy) = cur_rem_dir.delta();
                                    let hairpin_pen = if (in_pin.0 - cur_rem_pin.0) * rdx + (in_pin.1 - cur_rem_pin.1) * rdy < 0 { 16 } else { 0 };
                                    let guide_x = x_in_l + 2 + ((step_idx as i32) * (x_in_r - x_in_l - 4).max(1)) / (order.len().max(2) as i32);
                                    let spread_pen = (sx - guide_x).abs();
                                    let score = in_dist * 2 + filt_dist + row_dist * 3 + rem_dist + spread_pen * 2 + crowd_pen + hairpin_pen;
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

                    // Chain net: previous remainder -> this filter splitter's mixed input!
                    nets.push(ChannelNet {
                        start: cur_rem_pin,
                        start_dir: cur_rem_dir,
                        end: in_pin,
                        end_dir: sp_dir,
                    });
                    if let Some(bm) = bus_merge_in_pin {
                        // FUSED 2-in 2-out Filter+Merge:
                        // upstream bus anchor -> `bm` (second input of filter splitter),
                        // `filt_pin` -> downstream bus anchor! ZERO extra T-splitter!
                        nets.push(ChannelNet {
                            start: bus_in_pt,
                            start_dir: t0.dir,
                            end: bm,
                            end_dir: sp_dir,
                        });
                        nets.push(ChannelNet {
                            start: filt_pin,
                            start_dir: sp_dir,
                            end: bus_out_pt,
                            end_dir: t0.dir,
                        });
                    } else if !connect_item_tracks(
                        &it.tracks,
                        filt_pin,
                        sp_dir,
                        &mut splitters,
                        &mut reserved,
                        &mut nets,
                    ) {
                        ok = false;
                        break;
                    }
                    cur_rem_pin = rem_pin;
                    cur_rem_dir = sp_dir;
                }
            }
        }
        if !ok {
            continue;
        }

        if emit_channel_splitters(&mut scratch_route, spec, &splitters).is_err() {
            continue;
        }
        // An unused priority-splitter outlet can still spill when its priority
        // lane backs up. Leave its mouth empty instead of routing another net there.
        let connected_outlets: HashSet<_> = nets.iter().map(|net| net.start).collect();
        for (x, y) in splitters.iter().flat_map(ChannelSplitter::output_pins) {
            if !connected_outlets.contains(&(x, y)) && scratch_route.is_free(x, y) {
                scratch_route.place_pipe(x, y).ok()?;
            }
        }
        let connected_inputs: HashSet<_> = nets.iter().map(|net| net.end).collect();
        for (x, y) in splitters.iter().flat_map(ChannelSplitter::input_pins) {
            if !connected_inputs.contains(&(x, y)) && scratch_route.is_free(x, y) {
                scratch_route.place_pipe(x, y).ok()?;
            }
        }
        if let Some(mut routed) = route_channel_nets_guarded(
            &scratch_route,
            spec,
            &nets,
            fluid_columns,
            pass_through_rows,
            x_in_l,
            x_in_r,
            y_bus_top,
            y_bot,
        ) {
            routed.push(RoutedNet { steps: boundary_steps });
            return Some(PartitionBusSolution {
                best_y_bottom: y_bot,
                splitters,
                nets: routed,
            });
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tunnel_can_cross_an_opposing_mouth_but_not_one_facing_its_direction() {
        let spec = BeltSpec::from_tier(crate::BeltTier::Red);
        let net = ChannelNet {
            start: (0, 0),
            start_dir: Direction::East,
            end: (6, 0),
            end_dir: Direction::East,
        };
        for (facing, routable) in [(Direction::East, false), (Direction::West, true)] {
            let mut grid = GridBuilder::new();
            grid.place_pipe(2, 0).unwrap();
            grid.place_underground_spec(&spec, 3, 0, facing, "input").unwrap();
            grid.place_pipe(4, 0).unwrap();
            assert_eq!(
                route_channel_nets(&grid, &spec, std::slice::from_ref(&net), &[], 0, 6, 0, 0)
                    .is_some(),
                routable,
            );
        }
    }

    #[test]
    fn a_failed_belt_batch_leaves_no_partial_route() {
        let spec = BeltSpec::from_tier(crate::BeltTier::Red);
        let mut grid = GridBuilder::new();
        grid.place_pipe(2, 0).unwrap();
        let route = RoutedNet {
            steps: vec![
                RouteStep::Surface { x: 1, y: 0, dir: Direction::East },
                RouteStep::Surface { x: 2, y: 0, dir: Direction::East },
            ],
        };
        assert!(emit_routed_nets(&mut grid, &spec, &[route]).is_err());
        assert!(grid.is_free(1, 0));
        assert_eq!(grid.entity_at(2, 0).unwrap().name, "pipe");
    }
}
