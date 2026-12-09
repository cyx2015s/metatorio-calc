//! Arbitrary-order branch sequencing, per-segment transfer demand analysis,
//! bidirectional (Eastbound + Westbound) bus lane allocation, and interval-packing
//! track sharing for coupled/cyclic production graphs.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::extract::BranchSpec;
use crate::fluid_ports::FluidPortRegistry;
use crate::schema::Direction;

/// Net directional transfer demand of a single item across every segment cut `0..=N`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SegmentFlowSummary {
    pub resource: String,
    pub is_fluid: bool,
    /// Per-cut signed net flow (`+` = West->East Eastbound, `-` = East->West Westbound).
    pub cut_net_flows: Vec<f64>,
    pub peak_east_rate: f64,
    pub peak_west_rate: f64,
    pub east_lanes: usize,
    pub west_lanes: usize,
    /// First and last branch index (inclusive) that touches this resource (or `0` / `N` for external/target).
    pub active_cut_range: (usize, usize),
}

/// A single directed physical track allocated on the Main Bus (may share a physical row
/// with another track whose active branch-cut interval is disjoint!).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BusTrack {
    pub track_id: usize,
    pub resource: String,
    pub is_fluid: bool,
    pub direction: u8, // 4 = East, 12 = West
    pub rate_per_sec: f64,
    /// Physical bus row index assigned by interval coloring.
    pub physical_row: usize,
    /// Active cut range `[start_cut, end_cut]` (in branch index coordinates `0..=N`).
    pub start_cut: usize,
    pub end_cut: usize,
    #[serde(default)]
    pub is_overflow: bool,
}

impl BusTrack {
    pub fn dir(&self) -> Direction {
        Direction::from_u8(self.direction).unwrap_or(Direction::East)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BusOptimizationReport {
    pub initial_cost: f64,
    pub optimized_cost: f64,
    pub total_item_tracks: usize,
    pub packed_item_rows: usize,
    pub westbound_item_tracks: usize,
    pub total_fluid_tracks: usize,
    pub packed_fluid_rows: usize,
    pub segment_flows: Vec<SegmentFlowSummary>,
    pub item_tracks: Vec<BusTrack>,
    pub fluid_tracks: Vec<BusTrack>,
}

/// Evaluate the exact directional cut-width objective for a branch ordering `order`.
/// Lower is better: minimizes total bus lanes crossing all cuts, with a mild penalty on
/// Westbound feedback lanes (`1.5x`) and active span length (`0.05x`).
pub fn evaluate_order_cost(
    branches: &[BranchSpec],
    order: &[usize],
    external_items: &BTreeMap<String, f64>,
    target_items: &BTreeMap<String, f64>,
    proto_meta: &FluidPortRegistry,
    belt_speed: f64,
) -> f64 {
    let m = order.len();
    // Collect all items involved.
    let mut items: Vec<&str> = Vec::new();
    for k in external_items.keys() {
        items.push(k.as_str());
    }
    for &bi in order {
        for (k, _) in &branches[bi].item_inputs {
            items.push(k.as_str());
        }
        for (k, _) in &branches[bi].item_outputs {
            items.push(k.as_str());
        }
    }
    items.sort_unstable();
    items.dedup();

    let mut total_cost = 0.0;
    for item in items {
        let mut net = external_items.get(item).copied().unwrap_or(0.0);
        let mut first_active: Option<usize> = if net > 1e-6 { Some(0) } else { None };
        let mut last_active: Option<usize> = first_active;

        for (pos, &bi) in order.iter().enumerate() {
            let cut = pos;
            if net.abs() > 1e-6 {
                let lanes = (net.abs() / belt_speed).ceil();
                total_cost += if net > 0.0 { lanes } else { lanes * 1.5 };
                first_active.get_or_insert(cut);
                last_active = Some(cut);
            }
            let b = &branches[bi];
            for (k, r) in &b.item_outputs {
                if k == item {
                    net += *r;
                    first_active.get_or_insert(pos);
                    last_active = Some(pos + 1);
                }
            }
            for (k, r) in &b.item_inputs {
                if k == item {
                    net -= *r;
                    first_active.get_or_insert(pos);
                    last_active = Some(pos + 1);
                }
            }
        }
        // Final cut `m` (target export).
        let out_dem = target_items.get(item).copied().unwrap_or(0.0);
        if net.abs() > 1e-6 || out_dem > 1e-6 {
            let lanes = (net.abs().max(out_dem) / belt_speed).ceil();
            total_cost += lanes;
            first_active.get_or_insert(m);
            last_active = Some(m);
        }
        if let (Some(a), Some(b)) = (first_active, last_active) {
            let span = b.saturating_sub(a) as f64;
            let base_item = item.split('@').next().unwrap_or(item);
            let spoil_weight = proto_meta
                .spoil_ticks(base_item)
                .map(|ticks| (36_000.0 / ticks.max(600) as f64).clamp(0.25, 6.0))
                .unwrap_or(0.05);
            total_cost += spoil_weight * span;
        }
    }
    total_cost
}

/// Optimize branch ordering using local search (re-insertion + pairwise swaps) to minimize
/// total inter-segment cut width and backward feedback lanes — works on ANY graph including cycles!
pub fn optimize_branch_order(
    branches: &[BranchSpec],
    external_items: &BTreeMap<String, f64>,
    target_items: &BTreeMap<String, f64>,
    proto_meta: &FluidPortRegistry,
    belt_speed: f64,
) -> (Vec<usize>, f64, f64) {
    improve_branch_order(
        branches, external_items, target_items, proto_meta, belt_speed,
        (0..branches.len()).collect(),
    )
}

pub(crate) fn improve_branch_order(
    branches: &[BranchSpec],
    external_items: &BTreeMap<String, f64>,
    target_items: &BTreeMap<String, f64>,
    proto_meta: &FluidPortRegistry,
    belt_speed: f64,
    mut order: Vec<usize>,
) -> (Vec<usize>, f64, f64) {
    let m = branches.len();
    if m <= 1 {
        let c = evaluate_order_cost(branches, &order, external_items, target_items, proto_meta, belt_speed);
        return (order, c, c);
    }

    let initial_cost =
        evaluate_order_cost(branches, &order, external_items, target_items, proto_meta, belt_speed);
    let mut best_cost = initial_cost;

    // Iterative hill climbing: try all single-element re-insertions and pairwise swaps.
    for _pass in 0..12 {
        let mut improved = false;

        // 1. Re-insertion moves (move element at `i` to position `j`).
        for i in 0..m {
            for j in 0..m {
                if i == j {
                    continue;
                }
                let mut cand = order.clone();
                let elem = cand.remove(i);
                cand.insert(j, elem);
                let c = evaluate_order_cost(branches, &cand, external_items, target_items, proto_meta, belt_speed);
                if c + 1e-9 < best_cost {
                    best_cost = c;
                    order = cand;
                    improved = true;
                }
            }
        }

        // 2. Pairwise swaps.
        for i in 0..m {
            for j in (i + 1)..m {
                order.swap(i, j);
                let c = evaluate_order_cost(branches, &order, external_items, target_items, proto_meta, belt_speed);
                if c + 1e-9 < best_cost {
                    best_cost = c;
                    improved = true;
                } else {
                    order.swap(i, j);
                }
            }
        }

        if !improved {
            break;
        }
    }

    (order, initial_cost, best_cost)
}

/// Compute exact per-segment directional flows and allocate interval-packed bus tracks
/// (sharing physical bus rows whenever two tracks have strictly disjoint active intervals!).
pub fn build_optimized_bus_tracks(
    branches: &[BranchSpec],
    external_items: &BTreeMap<String, f64>,
    target_items: &BTreeMap<String, f64>,
    overflow_items: &BTreeMap<String, f64>,
    external_fluids: &BTreeMap<String, f64>,
    target_fluids: &BTreeMap<String, f64>,
    overflow_fluids: &BTreeMap<String, f64>,
    belt_speed: f64,
    initial_cost: f64,
    optimized_cost: f64,
) -> BusOptimizationReport {
    let m = branches.len();
    let mut all_items: Vec<String> = external_items
        .keys()
        .chain(target_items.keys())
        .cloned()
        .collect();
    let mut all_fluids: Vec<String> = external_fluids
        .keys()
        .chain(target_fluids.keys())
        .cloned()
        .collect();
    for b in branches {
        for (k, _) in b.item_inputs.iter().chain(b.item_outputs.iter()) {
            all_items.push(k.clone());
        }
        for (k, _) in b.fluid_inputs.iter().chain(b.fluid_outputs.iter()) {
            all_fluids.push(k.clone());
        }
    }
    all_items.sort();
    all_items.dedup();
    all_fluids.sort();
    all_fluids.dedup();

    let mut segment_flows = Vec::new();
    let mut item_tracks = Vec::new();
    let mut fluid_tracks = Vec::new();

    // Compute exact per-cut signed flow for each item.
    for item in &all_items {
        let ext = external_items.get(item).copied().unwrap_or(0.0);
        let tgt = target_items.get(item).copied().unwrap_or(0.0);
        let ovf = overflow_items.get(item).copied().unwrap_or(0.0);
        let mut net = ext;
        let mut cuts = Vec::with_capacity(m + 1);
        let mut first_touch: Option<usize> = if ext > 1e-6 { Some(0) } else { None };
        let mut last_touch: Option<usize> = first_touch;

        let mut peak_feedback = 0.0_f64;
        let mut branch_envelopes: Vec<(bool, f64, f64)> = Vec::with_capacity(m);
        for (pos, b) in branches.iter().enumerate() {
            cuts.push(net);
            let before = net;
            let mut sum_in = 0.0;
            let mut sum_out = 0.0;
            let mut touched = false;
            for (k, r) in &b.item_inputs {
                if k == item {
                    sum_in += *r;
                    touched = true;
                }
            }
            for (k, r) in &b.item_outputs {
                if k == item {
                    sum_out += *r;
                    touched = true;
                }
            }
            let after_in = before - sum_in;
            peak_feedback = peak_feedback.max(-after_in);
            let after = after_in + sum_out;
            net = after;
            let env_lo = before.min(after_in).min(after);
            let env_hi = before.max(before + sum_out).max(after);
            branch_envelopes.push((touched, env_lo, env_hi));
            if touched {
                first_touch.get_or_insert(pos);
                last_touch = Some(pos + 1);
            }
        }
        cuts.push(net);
        if tgt > 1e-6 || ovf > 1e-6 {
            first_touch.get_or_insert(m);
            last_touch = Some(m);
        }

        let peak_east = cuts.iter().copied().fold(0.0f64, |acc, v| acc.max(v));
        let peak_west = cuts.iter().copied().fold(peak_feedback, |acc, v| acc.max(-v));
        // Externally fed items use both lanes (full belt_speed); internally produced items
        // unload from branch inserters onto a single belt lane (0.5 * belt_speed effective cap).
        let eff_belt_cap = crate::belt_lanes::bus_band_capacity(belt_speed, ext > 1e-6);
        let east_lanes = if peak_east > 1e-6 {
            (peak_east / eff_belt_cap).ceil().max(1.0) as usize
        } else {
            0
        };
        let west_lanes = if peak_west > 1e-6 {
            (peak_west / eff_belt_cap).ceil().max(1.0) as usize
        } else {
            0
        };
        let range = (first_touch.unwrap_or(0), last_touch.unwrap_or(m));

        // Allocate Eastbound tracks with exact per-lane `[start_cut, end_cut]` intervals so
        // upper lanes never generate dead-end belts or spurious T-splitters outside their
        // active flow band (and can share physical rows via interval coloring!).
        let eff_east = if east_lanes == 0 && west_lanes == 0 {
            1
        } else {
            east_lanes
        };
        for lane in 0..eff_east {
            let low = lane as f64 * eff_belt_cap;
            let high = low + eff_belt_cap;
            let mut l_start: Option<usize> = if ext > low + 1e-6 { Some(0) } else { None };
            let mut l_end: Option<usize> = l_start;
            for (pos, &(touched, env_lo, env_hi)) in branch_envelopes.iter().enumerate() {
                let overlap = env_hi.min(high) - env_lo.max(low);
                if (touched && overlap > 1e-9) || cuts[pos] > low + 1e-6 {
                    l_start.get_or_insert(pos);
                    if touched && overlap > 1e-9 {
                        l_end = Some(pos + 1);
                    }
                }
            }
            let lane_ovf = ovf > 1e-6;
            if cuts[m] > low + 1e-6 || lane_ovf {
                l_start.get_or_insert(m);
                l_end = Some(m);
            }
            let s_cut = l_start.unwrap_or(range.0);
            let e_cut = l_end.unwrap_or(range.1).max(s_cut);
            let id = item_tracks.len();
            item_tracks.push(BusTrack {
                track_id: id,
                resource: item.clone(),
                is_fluid: false,
                direction: Direction::East.as_u8(),
                rate_per_sec: (peak_east - low).clamp(0.0, eff_belt_cap),
                physical_row: 0,
                start_cut: s_cut,
                end_cut: e_cut,
                is_overflow: lane_ovf,
            });
        }
        for lane in 0..west_lanes {
            let low = lane as f64 * eff_belt_cap;
            let high = low + eff_belt_cap;
            let mut l_start: Option<usize> = None;
            let mut l_end: Option<usize> = None;
            for (pos, &(touched, env_lo, env_hi)) in branch_envelopes.iter().enumerate() {
                let w_lo = -env_hi;
                let w_hi = -env_lo;
                let overlap = w_hi.min(high) - w_lo.max(low);
                if (touched && overlap > 1e-9) || (-cuts[pos]) > low + 1e-6 {
                    l_start.get_or_insert(pos);
                    if touched && overlap > 1e-9 {
                        l_end = Some(pos + 1);
                    }
                }
            }
            let s_cut = l_start.unwrap_or(range.0);
            let e_cut = l_end.unwrap_or(range.1).max(s_cut);
            let id = item_tracks.len();
            item_tracks.push(BusTrack {
                track_id: id,
                resource: item.clone(),
                is_fluid: false,
                direction: Direction::West.as_u8(),
                rate_per_sec: (peak_west - low).clamp(0.0, eff_belt_cap),
                physical_row: 0,
                start_cut: s_cut,
                end_cut: e_cut,
                is_overflow: false,
            });
        }

        segment_flows.push(SegmentFlowSummary {
            resource: item.clone(),
            is_fluid: false,
            cut_net_flows: cuts,
            peak_east_rate: peak_east,
            peak_west_rate: peak_west,
            east_lanes: eff_east,
            west_lanes,
            active_cut_range: range,
        });
    }

    // Compute exact per-cut signed flow for each fluid (pipes are naturally bidirectional!).
    for fluid in &all_fluids {
        let ext = external_fluids.get(fluid).copied().unwrap_or(0.0);
        let tgt = target_fluids.get(fluid).copied().unwrap_or(0.0);
        let ovf = overflow_fluids.get(fluid).copied().unwrap_or(0.0);
        let mut net = ext;
        let mut cuts = Vec::with_capacity(m + 1);
        let mut first_touch: Option<usize> = if ext > 1e-6 { Some(0) } else { None };
        let mut last_touch: Option<usize> = first_touch;

        for (pos, b) in branches.iter().enumerate() {
            cuts.push(net);
            let mut touched = false;
            for (k, r) in &b.fluid_outputs {
                if k == fluid {
                    net += *r;
                    touched = true;
                }
            }
            for (k, r) in &b.fluid_inputs {
                if k == fluid {
                    net -= *r;
                    touched = true;
                }
            }
            if touched {
                first_touch.get_or_insert(pos);
                last_touch = Some(pos + 1);
            }
        }
        cuts.push(net);
        if tgt > 1e-6 || ovf > 1e-6 {
            first_touch.get_or_insert(m);
            last_touch = Some(m);
        }

        let peak_east = cuts.iter().copied().fold(0.0f64, |acc, v| acc.max(v));
        let peak_west = cuts.iter().copied().fold(0.0f64, |acc, v| acc.max(-v));
        let range = (first_touch.unwrap_or(0), last_touch.unwrap_or(m));
        let id = fluid_tracks.len();
        fluid_tracks.push(BusTrack {
            track_id: id,
            resource: fluid.clone(),
            is_fluid: true,
            direction: Direction::East.as_u8(),
            rate_per_sec: peak_east.max(peak_west),
            physical_row: 0,
            start_cut: range.0,
            end_cut: range.1,
            is_overflow: ovf > 1e-6,
        });

        segment_flows.push(SegmentFlowSummary {
            resource: fluid.clone(),
            is_fluid: true,
            cut_net_flows: cuts,
            peak_east_rate: peak_east,
            peak_west_rate: peak_west,
            east_lanes: 1,
            west_lanes: 0,
            active_cut_range: range,
        });
    }

    // Greedy interval coloring to pack non-overlapping tracks onto shared physical rows!
    let packed_item_rows = pack_tracks_interval_coloring(&mut item_tracks);
    let packed_fluid_rows = pack_tracks_interval_coloring(&mut fluid_tracks);
    let westbound_item_tracks = item_tracks
        .iter()
        .filter(|t| t.direction == Direction::West.as_u8())
        .count();

    BusOptimizationReport {
        initial_cost,
        optimized_cost,
        total_item_tracks: item_tracks.len(),
        packed_item_rows,
        westbound_item_tracks,
        total_fluid_tracks: fluid_tracks.len(),
        packed_fluid_rows,
        segment_flows,
        item_tracks,
        fluid_tracks,
    }
}

/// Pack tracks onto minimum physical bus rows using greedy interval coloring
/// (requiring a 1-branch separation gap so adjacent intervals never merge belts/pipes!).
fn pack_tracks_interval_coloring(tracks: &mut [BusTrack]) -> usize {
    let mut indices: Vec<usize> = (0..tracks.len()).collect();
    indices.sort_by_key(|&i| (tracks[i].start_cut, tracks[i].end_cut, tracks[i].track_id));

    // Each row stores the last occupied `end_cut`.
    let mut row_ends: Vec<usize> = Vec::new();
    for idx in indices {
        let s = tracks[idx].start_cut;
        let e = tracks[idx].end_cut;
        // Can reuse a row if `row_end < s` (strictly disjoint with >= 1 empty branch gap,
        // ensuring zero belt/pipe touch!).
        if let Some((row_idx, _)) = row_ends.iter().enumerate().find(|&(_, &end)| end < s) {
            tracks[idx].physical_row = row_idx;
            row_ends[row_idx] = e;
        } else {
            let row_idx = row_ends.len();
            tracks[idx].physical_row = row_idx;
            row_ends.push(e);
        }
    }
    row_ends.len()
}
