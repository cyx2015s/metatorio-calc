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

#[cfg(test)]
use std::cmp::Ordering;
#[cfg(test)]
use std::collections::{BinaryHeap, HashSet};
use std::collections::HashMap;

use crate::belt_routing::BeltPort;
pub(crate) use crate::belt_routing::{RouteStep, RoutedNet};
use crate::bus_fabric::BeltSpec;
use crate::layout::{GridBuilder, LayoutError};
use crate::schema::Direction;

#[cfg(test)]
const TURN_PENALTY: f64 = 0.35;
#[cfg(test)]
const UG_PENALTY: f64 = 2.2;
#[cfg(test)]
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

#[cfg(test)]
#[inline]
fn axis_of(d: Direction) -> usize {
    match d {
        Direction::East | Direction::West => 0,
        Direction::North | Direction::South => 1,
    }
}

pub(crate) fn crossing_contacts_pub(
    routes: &[Option<RoutedNet>],
    nets: &[ChannelNet],
    grid: &GridBuilder,
    spec: &BeltSpec,
) -> Vec<(usize, Option<usize>, (i32, i32))> {
    crossing_contacts(routes, nets, grid, spec)
}

fn crossing_contacts(
    routes: &[Option<RoutedNet>],
    nets: &[ChannelNet],
    grid: &GridBuilder,
    spec: &BeltSpec,
) -> Vec<(usize, Option<usize>, (i32, i32))> {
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
        if let Some(&(dest, facing, target_mouth)) = tiles.get(&target) {
            if source != dest && mouth.connects_to(dir, target_mouth, facing) {
                contacts.push((source, Some(dest), target));
            }
        } else if let Some(ent) = grid.entity_at(target.0, target.1)
            && let Some(target_mouth) = BeltPort::from_entity(ent, spec)
        {
            let facing = crate::topology::dir(ent);
            let is_intended_exit = (x, y) == nets[source].end && dir == nets[source].end_dir;
            if !is_intended_exit && mouth.connects_to(dir, target_mouth, facing) {
                contacts.push((source, None, (x, y)));
            }
        }
        // Check if any adjacent static belt/splitter/boundary feeds unintentionally into `(x, y)`.
        for &in_dir in &[Direction::North, Direction::East, Direction::South, Direction::West] {
            let (idx, idy) = in_dir.delta();
            let src = (x - idx, y - idy);
            if tiles.contains_key(&src) {
                continue;
            }
            if let Some(ent) = grid.entity_at(src.0, src.1)
                && let Some(src_mouth) = BeltPort::from_entity(ent, spec)
            {
                let src_dir = crate::topology::dir(ent);
                if src_dir == in_dir && src_mouth.connects_to(src_dir, mouth, dir) {
                    let is_intended_entry = (x, y) == nets[source].start && src_dir == nets[source].start_dir;
                    if !is_intended_entry {
                        contacts.push((source, None, (x, y)));
                    }
                }
            }
        }
    }
    contacts
}

#[cfg(test)]
#[derive(Clone, Copy, PartialEq)]
struct HeapNode {
    f: f64,
    g: f64,
    x: i32,
    y: i32,
    dir_idx: u8,
}

#[cfg(test)]
impl Eq for HeapNode {}

#[cfg(test)]
impl Ord for HeapNode {
    fn cmp(&self, other: &Self) -> Ordering {
        other
            .f
            .total_cmp(&self.f)
            .then_with(|| other.g.total_cmp(&self.g))
    }
}

#[cfg(test)]
impl PartialOrd for HeapNode {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

#[cfg(test)]
#[inline]
fn dir_to_idx(d: Direction) -> u8 {
    match d {
        Direction::North => 0,
        Direction::East => 1,
        Direction::South => 2,
        Direction::West => 3,
    }
}

#[cfg(test)]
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
#[cfg(test)]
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

#[cfg(test)]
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
    let mut tunnel_mouth: Vec<Option<usize>> = vec![None; w * h];
    for y in y_min..=y_max {
        for x in x_min..=x_max {
            let index = idx_of(x, y);
            blocked[index] = !grid.belt_tile_is_free(x, y);
            if let Some(entity) = grid.entity_at(x, y).filter(|e| e.name == spec.underground_name) {
                tunnel_mouth[index] = Some(axis_of(crate::topology::dir(entity)));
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

    // Factorio pairs same-tier underground belts strictly by axis (Horizontal E/W vs Vertical N/S):
    // ANY intervening same-tier same-axis mouth (even opposite direction) breaks the tunnel!
    let n_cells = w * h;
    let mut surf_occ = vec![0u16; n_cells];
    let mut surf_hist = vec![0.0f64; n_cells];
    let mut tunnel_occ: [Vec<u16>; 2] = std::array::from_fn(|_| vec![0; n_cells]);
    let mut tunnel_hist: [Vec<f64>; 2] = std::array::from_fn(|_| vec![0.0; n_cells]);

    let mut routes: Vec<Option<RoutedNet>> = vec![None; nets.len()];

    let apply_route = |route: &RoutedNet,
                       delta: i32,
                       surf_occ: &mut [u16],
                       tunnel_occ: &mut [Vec<u16>; 2]| {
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
                    let span_occ = &mut tunnel_occ[axis_of(dir)];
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
                              tunnel_occ: &[Vec<u16>; 2]|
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
                    let span_occ = &tunnel_occ[axis_of(dir)];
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
                    let is_vert = matches!(nd, Direction::North | Direction::South);
                    if !can_occupy(ni) {
                        continue;
                    }
                    // Never run horizontally along or turn horizontally off a pass-through item bus row;
                    // perpendicular (North/South) single-tile crossings are allowed with a soft penalty
                    // so BusFabric::finalize jumps underneath them horizontally when needed.
                    if no_surf_set.contains(&node.y) && !is_vert {
                        continue;
                    }
                    if no_surf_set.contains(&ny) && (nx, ny) != net.end && !is_vert {
                        continue;
                    }
                    // On a fluid column, avoid placing a surface belt right next to another occupied row.
                    let mut extra = if nd != cur_dir { TURN_PENALTY } else { 0.0 };
                    if no_surf_set.contains(&ny) && (nx, ny) != net.end {
                        extra += 3.5;
                    }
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
                    let ax = axis_of(nd);
                    let span_occ = &tunnel_occ[ax];
                    let span_hist = &tunnel_hist[ax];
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
                        if tunnel_mouth[mi] == Some(ax) {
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
                        if !can_occupy(ei)
                            || (no_surf_set.contains(&ey)
                                && (ex, ey) != net.end
                                && !matches!(nd, Direction::North | Direction::South))
                        {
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
        for (source, target_opt, (x, y)) in crossing_contacts(&routes, nets, grid, spec) {
            contacted[source] = true;
            if let Some(target) = target_opt {
                contacted[target] = true;
            }
            if in_bounds(x, y) {
                surf_hist[idx_of(x, y)] += 1.2;
            }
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

/// Search for a free splitter position `(sx, sy)` inside `[x_min..=x_max] x [y_min..=y_max]`
/// closest to `preferred_x` (with free input/output pin clearance and avoiding `fluid_columns` and `reserved`).
#[cfg(test)]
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

/// Route the same filter graph through a local adapter if the complete bus partition
/// could not be routed as a unit. Each filter and its two edges are routed in a small channel.
#[cfg(test)]
pub(crate) fn route_output_filters(
    grid: &mut GridBuilder,
    spec: &BeltSpec,
    filters: &[crate::schema::SignalId],
    source: (i32, i32),
    first_x: i32,
    exit_y: i32,
) -> Result<Vec<i32>, LayoutError> {
    if filters.len() < 2 {
        return Err(LayoutError::FilterTreeRouting);
    }
    for gap in [3, 4, 6] {
        let x_max = first_x + gap * filters.len() as i32 + 6;
        let mut scratch = GridBuilder::new();
        for y in exit_y..=source.1 {
            for x in source.0..=x_max {
                if !grid.belt_tile_is_free(x, y) {
                    scratch.place_pipe(x, y)?;
                }
            }
        }
        let mut splitters = Vec::new();
        let mut routed = Vec::new();
        let mut exits = Vec::new();
        let mut remainder = source;
        let mut remainder_dir = Direction::North;
        let mut preferred_x = first_x;
        // Once all other items have been removed, the remainder is the final product.
        for filter in &filters[..filters.len() - 1] {
            let reserved = HashSet::from([remainder]);
            let Some((x, y)) = find_free_splitter_spot(
                &scratch,
                Direction::East,
                preferred_x,
                source.1 - 1,
                preferred_x,
                x_max - 3,
                exit_y + 1,
                source.1 - 1,
                &reserved,
                &[],
            ) else {
                break;
            };
            let splitter = ChannelSplitter {
                x,
                y,
                dir: Direction::East,
                input_priority: None,
                output_priority: Some("left".into()),
                filter: Some(filter.clone()),
            };
            let [unused, input] = splitter.input_pins();
            let [filtered, next] = splitter.output_pins();
            let exit = (filtered.0, exit_y);
            let Ok(stage) = scratch.place_belt_batch(|scratch| {
                emit_channel_splitters(scratch, spec, std::slice::from_ref(&splitter))?;
                scratch.place_pipe(unused.0, unused.1)?;
                let nets = [
                    ChannelNet {
                        start: remainder,
                        start_dir: remainder_dir,
                        end: input,
                        end_dir: Direction::East,
                    },
                    ChannelNet {
                        start: filtered,
                        start_dir: Direction::East,
                        end: exit,
                        end_dir: Direction::North,
                    },
                ];
                let mut stage = route_channel_nets(
                    scratch,
                    spec,
                    &nets,
                    &[],
                    remainder.0,
                    x + 1,
                    exit_y,
                    source.1,
                )
                .ok_or(LayoutError::FilterTreeRouting)?;
                stage.push(RoutedNet {
                    steps: vec![RouteStep::Surface {
                        x: next.0,
                        y: next.1,
                        dir: Direction::East,
                    }],
                });
                emit_routed_nets(scratch, spec, &stage)?;
                Ok(stage)
            }) else {
                break;
            };
            routed.extend(stage);
            splitters.push(splitter);
            exits.push(exit.0);
            (remainder, remainder_dir) = ((next.0 + 1, next.1), Direction::East);
            preferred_x = x + gap;
        }
        if exits.len() + 1 != filters.len() {
            continue;
        }
        let Some(tail) = (remainder.0..=x_max).find_map(|last_x| {
            let net = ChannelNet {
                start: remainder,
                start_dir: remainder_dir,
                end: (last_x, exit_y),
                end_dir: Direction::North,
            };
            route_channel_nets(
                &scratch,
                spec,
                &[net],
                &[],
                remainder.0,
                last_x,
                exit_y,
                source.1,
            )
            .map(|routes| (last_x, routes))
        }) else {
            continue;
        };
        exits.push(tail.0);
        routed.extend(tail.1);
        grid.place_belt_batch(|grid| {
            emit_channel_splitters(grid, spec, &splitters)?;
            emit_routed_nets(grid, spec, &routed)
        })?;
        return Ok(exits);
    }
    Err(LayoutError::FilterTreeRouting)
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
#[cfg(test)]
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
#[cfg(test)]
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn output_filter_graph_routes_around_a_blocked_splitter_site() {
        let spec = BeltSpec::from_tier(crate::BeltTier::Red);
        let mut grid = GridBuilder::new();
        for y in 2..=4 {
            grid.place_pipe(5, y).unwrap();
        }
        let outputs =
            ["iron-plate", "copper-plate", "steel-plate"].map(|name| crate::schema::SignalId {
                signal_type: Some("item".into()),
                name: name.into(),
                quality: None,
            });
        let exits = route_output_filters(&mut grid, &spec, &outputs, (1, 6), 5, 0).unwrap();
        assert_eq!(exits.len(), outputs.len());
        assert!(exits.windows(2).all(|pair| pair[0] < pair[1]));
        assert_eq!(
            grid.entities.iter().filter(|e| e.filter.is_some()).count(),
            outputs.len() - 1,
        );
        for exit in exits {
            assert_eq!(
                crate::topology::dir(grid.entity_at(exit, 0).unwrap()),
                Direction::North
            );
        }
    }

    #[test]
    fn tunnel_blocks_same_axis_opposing_mouth_but_crosses_perpendicular() {
        let spec = BeltSpec::from_tier(crate::BeltTier::Red);
        let net = ChannelNet {
            start: (0, 0),
            start_dir: Direction::East,
            end: (6, 0),
            end_dir: Direction::East,
        };
        for (facing, routable) in [
            (Direction::East, false),
            (Direction::West, false),
            (Direction::North, true),
            (Direction::South, true),
        ] {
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
