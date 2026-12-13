//! Arbitrary-order branch sequencing, per-segment transfer demand analysis,
//! bidirectional (Eastbound + Westbound) bus lane allocation, and interval-packing
//! track sharing for coupled/cyclic production graphs.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::extract::BranchSpec;
use crate::fluid_ports::FluidPortRegistry;
use crate::schema::Direction;

/// Net directional transfer demand of a single item across every segment cut `0..=N`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SegmentFlowSummary {
    pub resource: String,
    pub is_fluid: bool,
    /// Per-cut signed net flow (`+` = West->East Eastbound, `-` = East->West Westbound).
    pub cut_net_flows: Vec<f64>,
    pub peak_east_rate: f64,
    pub peak_west_rate: f64,
    /// Uniform or maximum rate per parallel band (items per second).
    #[serde(default)]
    pub band_capacity: f64,
    /// Explicit interior boundaries of unequal eastbound tracks. When
    /// absent, the nominal capacity sets every interior boundary.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub east_boundaries: Vec<f64>,
    pub east_lanes: usize,
    pub west_lanes: usize,
    /// First and last branch index (inclusive) that touches this resource (or `0` / `N` for external/target).
    pub active_cut_range: (usize, usize),
}

/// A single directed physical track allocated on the Main Bus (may share a physical row
/// with another track whose active branch-cut interval is disjoint!).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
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

/// A physically independent bus within a composed layout. Branch and
/// cut indices in the enclosing report use the global branch sequence.
/// Each local material balance starts and ends at this line's own ports.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ProductionLine {
    pub branches: std::ops::Range<usize>,
    pub targets: Vec<(String, f64)>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub terrain_demand_items: Vec<(String, f64)>,
    pub external_items: Vec<(String, f64)>,
    pub external_fluids: Vec<(String, f64)>,
    #[serde(default)]
    pub allocation: Allocation,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct BusOptimizationReport {
    /// Empty for an ordinary single bus.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub lines: Vec<ProductionLine>,
    #[serde(default)]
    pub allocation: Allocation,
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

impl BusOptimizationReport {
    pub(crate) fn ends_at_exit(&self, t: &BusTrack, count: usize) -> bool {
        t.is_overflow
            || t.end_cut == count
            || self.lines.iter().any(|l| l.branches.end == t.end_cut)
    }

    /// Keep each line's physical rows and active cuts disjoint. The
    /// first/last net flows extend over the other lines' cuts as constants,
    /// so only real branch deltas contribute to the congestion metric.
    pub(crate) fn append(&mut self, source: Self, line: ProductionLine, count: usize) {
        let start = line.branches.start;
        self.initial_cost += source.initial_cost;
        self.optimized_cost += source.optimized_cost;
        self.westbound_item_tracks += source.westbound_item_tracks;
        for (tracks, incoming, row_offset) in [
            (
                &mut self.item_tracks,
                source.item_tracks,
                self.packed_item_rows,
            ),
            (
                &mut self.fluid_tracks,
                source.fluid_tracks,
                self.packed_fluid_rows,
            ),
        ] {
            for mut t in incoming {
                t.track_id = tracks.len();
                t.physical_row += row_offset;
                t.start_cut += start;
                t.end_cut += start;
                tracks.push(t);
            }
        }
        self.total_item_tracks = self.item_tracks.len();
        self.total_fluid_tracks = self.fluid_tracks.len();
        self.packed_item_rows += source.packed_item_rows;
        self.packed_fluid_rows += source.packed_fluid_rows;
        for mut f in source.segment_flows {
            f.active_cut_range.0 += start;
            f.active_cut_range.1 += start;
            let entry = f.cut_net_flows.first().copied().unwrap_or_default();
            let exit = f.cut_net_flows.last().copied().unwrap_or_default();
            let mut cuts = Vec::with_capacity(count + 1);
            cuts.resize(start, entry);
            cuts.append(&mut f.cut_net_flows);
            cuts.resize(count + 1, exit);
            f.cut_net_flows = cuts;
            self.segment_flows.push(f);
        }
        self.lines.push(line);
    }
}

mod bands;
pub use bands::Allocation;
mod order;

/// Exact directional cut width, including perishable transport spans.
pub fn evaluate_order_cost(
    branches: &[BranchSpec],
    order: &[usize],
    external_items: &BTreeMap<String, f64>,
    target_items: &BTreeMap<String, f64>,
    proto_meta: &FluidPortRegistry,
    belt_speed: f64,
) -> f64 {
    order::Objective::new(
        branches,
        external_items,
        target_items,
        proto_meta,
        belt_speed,
    )
    .cost(order)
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
    let mut objective = order::Objective::new(
        branches,
        external_items,
        target_items,
        proto_meta,
        belt_speed,
    );
    let initial_cost = objective.cost(&order);
    let mut best_cost = initial_cost;
    let m = branches.len();
    // Identical move order and acceptance threshold, without rebuilding
    // string-keyed maps or allocating a candidate vector for each move.
    for _pass in 0..12 {
        let mut improved = false;
        for i in 0..m {
            for j in 0..m {
                if i == j || objective.identical(order[i], order[j]) && i.abs_diff(j) == 1 {
                    continue;
                }
                let moved = order.remove(i);
                order.insert(j, moved);
                let c = objective.cost(&order);
                if c + 1e-9 < best_cost {
                    best_cost = c;
                    improved = true;
                } else {
                    order.remove(j);
                    order.insert(i, moved);
                }
            }
        }
        for i in 0..m {
            for j in i + 1..m {
                if objective.identical(order[i], order[j]) {continue;}
                order.swap(i, j);
                let c = objective.cost(&order);
                if c + 1e-9 < best_cost {
                    best_cost = c;
                    improved = true;
                } else {
                    order.swap(i, j);
                }
            }
        }
        if !improved {break;}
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
    build_tracks(
        branches,
        external_items,
        target_items,
        overflow_items,
        external_fluids,
        target_fluids,
        overflow_fluids,
        belt_speed,
        initial_cost,
        optimized_cost,
        Allocation::Standard,
    )
}

/// Distribute slack over parallel tracks. A port must fit in one band so
/// that it can intersect at most two adjacent bands, including at zero.
fn band_width(physical: f64, gross: f64, max_port: f64) -> f64 {
    let n = (gross / physical - 1e-9).ceil();
    if n > 1.0 {
        (gross / n).max(max_port).min(physical)
    } else {
        physical
    }
}

/// Keep identical consumers on whole supply belts. Splitting a single
/// input between two external tracks can stall a paired feed even when
/// the sum of the nominal rates fits. Width is in LP units, so the
/// total supply shown on the port labels remains unchanged.
fn matched_input_band(
    branches: &[BranchSpec],
    key: &str,
    external: f64,
    physical: f64,
) -> Option<f64> {
    if external <= 1e-6 {
        return None;
    }
    let mut port = None::<f64>;
    let (mut peak, mut n) = (0.0_f64, 0usize);
    let mut recovery = true;
    let mut paired = true;
    let mut repeated = external > physical + 1e-7;
    let mut process = None;
    for b in branches {
        if b.item_outputs.iter().any(|(k, _)| k == key) {
            return None;
        }
        let Some((_, rate)) = b.item_inputs.iter().find(|(k, _)| k == key) else {
            continue;
        };
        recovery &= b.is_direct_drop && b.item_outputs.len() >= 2;
        paired &= b.item_inputs.len() > 4 && !b.is_direct_drop;
        // A bank of identical simple columns can draw an entire raw
        // belt. An equal split by rate would often bisect a tap, leaving
        // one port backed up while the other starves the final columns.
        let recipe = process.get_or_insert(b.recipe.as_str());
        repeated &= *recipe == b.recipe
            && b.item_inputs.len() <= 2
            && !b.is_direct_drop
            && !b.is_spoil_buffer
            && b.catalyst_items.is_empty()
            && b.beacon.is_none();
        if !(paired || recovery || repeated)
            || b.exact_machines <= 0.
            || *rate <= 1e-6
            || port.is_some_and(|r| (r - rate).abs() > 1e-8)
        {
            return None;
        }
        port = Some(*rate);
        peak = peak.max(*rate * b.machine_count as f64 / b.exact_machines);
        n += 1;
    }
    let rate = port?;
    if n < 2 || (external - rate * n as f64).abs() > 1e-7 {
        return None;
    }
    // Direct drops can all run at the rate of their spare recyclers.
    // On paired feeds the belt and the two pickup arms limit each row.
    let required = if recovery { peak } else { rate };
    if required > physical + 1e-7 {
        return None;
    }
    let group = (((physical + 1e-8) / required).floor() as usize).max(1);
    // One item every few seconds can take many minutes to fill a
    // section of belt. At that cadence a chain of 1:1 splitters is
    // unfair until the first rows back up. Feed at most one equal
    // pair from a port. Avoid proliferating ports on very large jobs.
    let group = if paired && rate < 0.5 && n <= 16 {
        group.min(2)
    } else {
        group
    };
    if group >= n {
        return None;
    }
    // Keep long full belts together. When the tail would be less
    // than half as large as a full group, spread it over the ports.
    // Paired feeds always need the more even allocation.
    let group = if paired || repeated && n % group < group.div_ceil(2) {
        n.div_ceil(n.div_ceil(group))
    } else {
        group
    };
    Some(group as f64 * rate)
}

pub(crate) fn build_tracks(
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
    allocation: Allocation,
) -> BusOptimizationReport {
    let belt_speed = match allocation {
        Allocation::Reserve(factor) => belt_speed / factor.max(1.),
        _ => belt_speed,
    };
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
        let mut net = ext;
        let mut cuts = Vec::with_capacity(m + 1);
        let mut first_touch: Option<usize> = if ext > 1e-6 { Some(0) } else { None };
        let mut last_touch: Option<usize> = first_touch;

        let mut peak_feedback = 0.0_f64;
        let mut gross = ext;
        let mut max_port = 0.0f64;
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
            gross += sum_out;
            max_port = max_port.max(sum_in).max(sum_out);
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
        if tgt > 1e-6 || overflow_items.contains_key(item) {
            first_touch.get_or_insert(m);
            last_touch = Some(m);
        }

        let peak_east = cuts.iter().copied().fold(0.0f64, |acc, v| acc.max(v));
        let peak_west = cuts.iter().copied().fold(peak_feedback, |acc, v| acc.max(-v));
        // Externally fed items use both lanes (full belt_speed); internally produced items
        // unload from branch inserters onto a single belt lane (0.5 * belt_speed effective cap).
        let eff_belt_cap = crate::belt_lanes::bus_band_capacity(belt_speed, ext > 1e-6);
        let matched=matched_input_band(branches,item,ext,eff_belt_cap);
        let east_boundaries=if peak_west<=1e-8 && tgt<=1e-8 && matched.is_none() && !overflow_items.contains_key(item) {
            allocation.edges(&cuts,peak_east,eff_belt_cap,ext)
        }else{vec![]};
        let eff_belt_cap = if let Some(width)=matched {
            width
        } else if allocation.balanced() && east_boundaries.is_empty() {
            band_width(eff_belt_cap, gross, max_port)
        } else {
            eff_belt_cap
        };
        let east_lanes = if !east_boundaries.is_empty() {
            east_boundaries.len()+1
        }else if peak_east > 1e-6 {
            (peak_east / eff_belt_cap-1e-9).ceil().max(1.0) as usize
        } else {
            0
        };
        let west_lanes = if peak_west > 1e-6 {
            (peak_west / eff_belt_cap-1e-9).ceil().max(1.0) as usize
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
        let local=if matches!(allocation,Allocation::Local|Allocation::Dedicated) && east_lanes==1 && west_lanes==0 &&
            ext<=1e-8 && tgt<=1e-8 && !overflow_items.contains_key(item) && cuts[m].abs()<=1e-8 {
            bands::local_runs(&cuts)
        }else{vec![]};
        for lane in 0..eff_east {
            if local.len()>1 {
                for &(start_cut,end_cut,rate_per_sec) in &local{
                    item_tracks.push(BusTrack {
                        track_id:item_tracks.len(),resource:item.clone(),is_fluid:false,
                        direction:Direction::East.as_u8(),rate_per_sec,physical_row:0,
                        start_cut,end_cut,is_overflow:false,
                    });
                }
                continue;
            }
            let (low,high)=if east_boundaries.is_empty(){
                let low=lane as f64*eff_belt_cap;
                (low,low+eff_belt_cap)
            }else{
                let low=if lane==0{0.}else{east_boundaries[lane-1]};
                (low,east_boundaries.get(lane).copied().unwrap_or(peak_east))
            };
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
            let lane_ovf = overflow_items.contains_key(item);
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
                rate_per_sec: (peak_east - low).clamp(0.0, high-low),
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
            band_capacity: eff_belt_cap,
            east_boundaries,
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
            band_capacity: 0.0,
            east_boundaries:vec![],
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
        lines:Vec::new(),
        allocation,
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
