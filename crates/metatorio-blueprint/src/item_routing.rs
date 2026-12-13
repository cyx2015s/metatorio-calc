//! Unified Bus-Segment & Branch-Entry Free Router Driver.
//!
//! Translates each branch's item ports, lane-shared pairs, dual-row inputs, catalyst self-loops,
//! mixed outputs, fluid manifold pins, and crossing pass-through bus tracks into a single
//! `UnifiedSegmentRequest`, runs joint `(width, y_bot)` compression + LNS + parallel multi-strategy
//! search via `segment_router::solve_unified_segment`, and commits all belts, splitters, and pipes
//! with ZERO rigid staircase fallback.

use crate::belt_lanes::{BeltLanes, LaneFlow};
use super::{BeltSpec, BusFabric, BusTrack, Direction, GridBuilder, LayoutError};
use crate::pathfinder::{
    FreeDualInputSpec, FreeTwoTrackPortSpec, PartitionBusTrackSpec,
};
use crate::segment_router::{
    FreeCatalystLoopSpec, FreeLaneShareSpec, PassThroughBeltSpec, SegmentFilterItemSpec,
    SegmentFluidNetSpec, UnifiedSegmentRequest, UnifiedSegmentSolution, emit_unified_solution,
    solve_unified_segment,
};
use std::collections::{BTreeMap, BTreeSet, HashMap};

// The cuts are stored in increasing x order even when the belt travels
// west. A right-to-left consumer sees the RIGHT cut as its incoming flow.
fn band_flows(dir: Direction, left: f64, right: f64, low: f64, capacity: f64) -> (f64, f64) {
    let band = |net: f64| (net - low).clamp(0., capacity);
    match dir {
        Direction::East => (band(left), band(right)),
        Direction::West => (band(-right), band(-left)),
        _ => unreachable!("bus tracks are horizontal before folding"),
    }
}

fn prioritize_tap(dir: Direction, (incoming, outgoing): (f64, f64), single_track: bool) -> bool {
    if outgoing <= 1e-6 {
        return true;
    }
    // A priority splitter is all-or-nothing until the branch backs up.
    // Reverse feeds often send a slow intermediate past a large local
    // buffer to an upstream producer. Starving it can stall both recipes.
    if dir == Direction::West {
        return false;
    }
    // Empirical warm-up bias for a single forward feed. On parallel
    // belts keep an even split unless the tap needs more than half.
    let threshold = if single_track { 0.38 } else { 0.5001 };
    incoming > 1e-6 && incoming - outgoing > threshold * incoming
}

pub(super) struct ItemPort<'a> {
    pub item: &'a str,
    pub rate: f64,
    pub x: i32,
}

pub(super) struct LaneSharePort<'a> {
    pub shared_x: i32,
    /// Southbound branch stem: east feed enters its left lane.
    pub lanes: BeltLanes<LaneFlow<'a>>,
}

impl<'a> LaneSharePort<'a> {
    pub fn southbound(shared_x: i32, west: &'a (String, f64), east: &'a (String, f64)) -> Self {
        Self {
            shared_x,
            lanes: BeltLanes {
                left: LaneFlow {
                    item: &east.0,
                    rate: east.1,
                },
                right: LaneFlow {
                    item: &west.0,
                    rate: west.1,
                },
            },
        }
    }

    pub fn record(
        &self,
        y: i32,
        grid: &GridBuilder,
        belt_rate: f64,
        inputs: &mut BTreeMap<u32, BeltLanes<String>>,
    ) -> Result<u32, LayoutError> {
        if !self.lanes.fits(belt_rate) {
            return Err(LayoutError::ItemTrackCapacity(format!(
                "{} / {} at ({}, {y})",
                self.lanes.left.item, self.lanes.right.item, self.shared_x
            )));
        }
        let belt = grid.entity_at(self.shared_x, y).ok_or_else(|| {
            LayoutError::ItemTrackCapacity(format!(
                "missing shared input belt at ({}, {y})",
                self.shared_x
            ))
        })?;
        inputs.insert(
            belt.entity_number,
            BeltLanes {
                left: self.lanes.left.item.to_owned(),
                right: self.lanes.right.item.to_owned(),
            },
        );
        Ok(belt.entity_number)
    }
}

pub(super) struct FluidPin {
    pub track_id: usize,
    pub x: i32,
    pub signed_rate: f64,
}

pub(super) struct UnifiedBranchResult {
    pub feedback: Vec<(String, Option<super::freshness::ReturnBelt>)>,
    pub x_left: i32,
    pub x_right: i32,
    pub y_bot: i32,
}

/// Only one build owns this cache. Key by the actual box dimensions,
/// not its estimated area: changing the machine pitch changes that
/// estimate, but leaves most routing problems identical.
#[derive(Default)]
pub(crate) struct RouteCache {
    shapes: HashMap<UnifiedCacheKey, HashMap<(i32, i32, bool), Option<UnifiedSegmentSolution>>>,
    pub(crate) solved: usize,
    pub(crate) reused: usize,
}

/// Interval of the signed cut flow assigned to one physical track.
/// A partial band may occur anywhere, not just at the end of the bus.
struct Band<'a> {
    track: &'a BusTrack,
    low: f64,
}

pub(super) struct ItemRouter<'a> {
    pub(super) intakes: super::intakes::Intakes,
    pub(super) feeds: super::freshness::FeedPolicy<'a>,
    all_tracks: &'a [BusTrack],
    tracks: BTreeMap<&'a str, Vec<Band<'a>>>,
    flow: BTreeMap<String, f64>,
    east_export_items: BTreeSet<String>,
    track_has_flow: BTreeMap<usize, bool>,
    num_branches: usize,
    prev_part_right: i32,
    cache: &'a mut RouteCache,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct UnifiedCacheKey {
    y_bot_min: i32,
    y_bot_max: i32,
    min_span_w: i32,
    rel_src_x: Option<i32>,
    rel_singles: Vec<(i32, u8, bool, bool, i32, bool, bool)>,
    rel_twos: Vec<(i32, bool, [(i32, u8, bool, bool, bool); 2])>,
    rel_duals: Vec<(i32, i32, Vec<(i32, u8, bool, bool, bool)>)>,
    rel_shares: Vec<(
        i32,
        Vec<(i32, u8, bool, bool, bool)>,
        Vec<(i32, u8, bool, bool, bool)>,
    )>,
    rel_catalysts: Vec<(Vec<i32>, i32, Vec<(i32, u8, bool, bool, bool)>, bool, bool)>,
    rel_filters: Vec<(String, Vec<(i32, u8, bool, bool, bool)>, Vec<i32>, bool, bool)>,
    pass_belts: Vec<(i32, u8)>,
    rel_fluids: Vec<(usize, usize, i32, bool, bool, Vec<i32>)>,
}

impl<'a> ItemRouter<'a> {
    pub(super) fn new(
        cache: &'a mut RouteCache,
        tracks: &'a [BusTrack],
        external: &[(String, f64)],
        east_export: &BTreeSet<String>,
        num_branches: usize,
    ) -> Self {
        let mut by_item = BTreeMap::<_, Vec<_>>::new();
        let mut track_has_flow = BTreeMap::new();
        let mut offsets = BTreeMap::new();
        let flow: BTreeMap<_, _> = external.iter().cloned().collect();
        for track in tracks {
            let key = track.resource.as_str();
            let low = offsets.entry((key, track.direction)).or_insert(0.);
            by_item
                .entry(key)
                .or_default()
                .push(Band { track, low: *low });
            let supplied =
                track.dir() == Direction::East && flow.get(key).is_some_and(|r| *r > *low + 1e-6);
            track_has_flow.insert(track.track_id, supplied);
            *low += track.rate_per_sec;
        }
        // A repeated run can use the full lane again after its last
        // pickup. These intervals are in chronological order and touch
        // only at cuts. Simultaneous bands, in contrast, overlap.
        for bands in by_item.values_mut() {
            if bands.len() > 1
                && bands.iter().all(|b| b.track.dir() == Direction::East)
                && bands
                    .windows(2)
                    .all(|w| w[0].track.end_cut <= w[1].track.start_cut)
            {
                for band in bands {
                    band.low = 0.;
                }
            }
        }
        Self {
            intakes: Default::default(),
            feeds: Default::default(),
            all_tracks: tracks,
            tracks: by_item,
            east_export_items: east_export.clone(),
            track_has_flow,
            num_branches,
            prev_part_right: 0,
            flow,
            cache,
        }
    }

    pub(super) fn prev_right(&self) -> i32 {
        self.prev_part_right
    }

    // Transfer and splitter priority must use exactly the same interval.
    // The segment router accepts at most two tracks at a terminal.
    fn transfer(
        &mut self,
        branch: usize,
        port: &ItemPort,
    ) -> Result<Vec<&'a BusTrack>, LayoutError> {
        let missing = || LayoutError::ItemTrackCapacity(port.item.to_owned());
        let tracks = self.tracks.get(port.item).ok_or_else(missing)?;
        let net = self.flow.entry(port.item.to_owned()).or_default();
        let before = *net;
        *net += port.rate;
        let (lo, hi) = (before.min(*net), before.max(*net));
        let mut chosen = Vec::new();
        let mut covered = 0.0;
        for (dir, start, end) in [(Direction::West, -hi, -lo), (Direction::East, lo, hi)] {
            for &Band { track, low } in tracks.iter().filter(|b| b.track.dir()==dir){
                if !(track.start_cut..track.end_cut).contains(&branch){continue;}
                let overlap = end.min(low + track.rate_per_sec) - start.max(low);
                if overlap > 1e-9 {
                    chosen.push(track);
                    covered += overlap;
                }
            }
        }
        if chosen.len() == 2 && chosen[0].dir() == chosen[1].dir() && port.rate < 0.0 {
            chosen.reverse();
        }
        if chosen.is_empty() && port.rate.abs() < 1e-6 {
            return Ok(vec![tracks[0].track]);
        }
        if chosen.is_empty() || chosen.len() > 2 || (covered - port.rate.abs()).abs() > 1e-6 {
            return Err(missing());
        }
        Ok(chosen)
    }

    /// Unified segment router for BOTH items AND fluids (with zero legacy rigid fallback!).
    /// Searches the tightest feasible `(x_right, y_bot)` inside `y_bot_min..=y_bot_max` and
    /// commits splitters, belts, and pipes atomically into `grid` and `bus`.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn connect_branch_unified(
        &mut self,
        grid: &mut GridBuilder,
        bus: &mut BusFabric,
        spec: &BeltSpec,
        ports: &[ItemPort],
        lane_shares: &[LaneSharePort],
        mixed: Option<(i32, &[(String, f64)])>,
        fluid_pins: &[FluidPin],
        all_fluid_tracks: &[BusTrack],
        pipe_span: i32,
        y_bot_min: i32,
        y_bot_max: i32,
        branch_body_height: i32,
        min_x_left: i32,
        min_right_end: i32,
        branch_idx: usize,
    ) -> Result<UnifiedBranchResult, LayoutError> {
        let saved_flow = self.flow.clone();

        // 1. Identify catalyst self-loop items (present as BOTH input and output in this branch).
        let mut input_by_item: BTreeMap<&str, Vec<&ItemPort>> = BTreeMap::new();
        let mut output_by_item: BTreeMap<&str, Vec<&ItemPort>> = BTreeMap::new();
        for p in ports {
            if p.rate < 0.0 {
                input_by_item.entry(p.item).or_default().push(p);
            } else {
                output_by_item.entry(p.item).or_default().push(p);
            }
        }
        let mixed_items: BTreeMap<&str, f64> = mixed
            .into_iter()
            .flat_map(|(_, outs)| outs.iter().map(|(k, r)| (k.as_str(), *r)))
            .collect();

        let mut catalyst_in_mixed: BTreeSet<&str> = BTreeSet::new();
        let mut catalyst_in_ports: BTreeSet<&str> = BTreeSet::new();
        for &item in input_by_item.keys() {
            if mixed_items.contains_key(item) {
                catalyst_in_mixed.insert(item);
            } else if output_by_item.contains_key(item) {
                catalyst_in_ports.insert(item);
            }
        }

        // 2. Resolve bus tracks for all item terminals.
        let mut resolved_singles: Vec<(&ItemPort, Vec<&BusTrack>)> = Vec::new();
        let mut resolved_duals: Vec<(i32, i32, Vec<&BusTrack>)> = Vec::new();
        let mut resolved_catalysts: Vec<(Vec<i32>, i32, Vec<&BusTrack>, bool, bool)> = Vec::new();

        // 2a. Non-mixed catalyst self-loops (net flow transfer on bus!).
        for &item in &catalyst_in_ports {
            let ins = &input_by_item[item];
            let outs = &output_by_item[item];
            let in_rate: f64 = ins.iter().map(|p| p.rate).sum();
            let out_rate: f64 = outs.iter().map(|p| p.rate).sum();
            let net_rate = out_rate + in_rate;
            let net_port = ItemPort {
                item,
                rate: net_rate,
                x: outs[0].x,
            };
            let ts = self.transfer(branch_idx,&net_port).inspect_err(|_| {
                self.flow = saved_flow.clone();
            })?;
            let mut in_xs: Vec<i32> = ins.iter().map(|p| p.x).collect();
            in_xs.sort_unstable();
            resolved_catalysts.push((in_xs, outs[0].x, ts, net_rate >= -1e-6, out_rate >= -2.0 * in_rate));
        }

        // 2b. Regular inputs (grouping double-row paired same-item inputs into 1-to-2 / 2-to-2 balancer).
        for (item, ps) in &input_by_item {
            if catalyst_in_ports.contains(item) || catalyst_in_mixed.contains(item) {
                continue;
            }
            if ps.len() == 2 {
                let comb = ItemPort {
                    item,
                    rate: ps[0].rate + ps[1].rate,
                    x: ps[0].x,
                };
                match self.transfer(branch_idx,&comb) {
                    Ok(ts) if !ts.is_empty() && ts.len() <= 2 => {
                        let (wx, ex) = if ps[0].x <= ps[1].x {
                            (ps[0].x, ps[1].x)
                        } else {
                            (ps[1].x, ps[0].x)
                        };
                        resolved_duals.push((wx, ex, ts));
                        continue;
                    }
                    _ => {
                        self.flow = saved_flow.clone();
                        return Err(LayoutError::ItemTrackCapacity((*item).to_owned()));
                    }
                }
            }
            for &p in ps {
                let ts = self.transfer(branch_idx,p).inspect_err(|_| {
                    self.flow = saved_flow.clone();
                })?;
                resolved_singles.push((p, ts));
            }
        }

        // 2c. Regular outputs.
        for (item, ps) in &output_by_item {
            if catalyst_in_ports.contains(item) {
                continue;
            }
            for &p in ps {
                let ts = self.transfer(branch_idx,p).inspect_err(|_| {
                    self.flow = saved_flow.clone();
                })?;
                resolved_singles.push((p, ts));
            }
        }

        // 2d. Lane-share opposing T-merge inputs (consumption -> negative rate!).
        let mut resolved_shares: Vec<(i32, Vec<&BusTrack>, Vec<&BusTrack>)> = Vec::new();
        for ls in lane_shares {
            let pw = ItemPort {
                item: ls.lanes.right.item,
                rate: -ls.lanes.right.rate,
                x: ls.shared_x - 1,
            };
            let pe = ItemPort {
                item: ls.lanes.left.item,
                rate: -ls.lanes.left.rate,
                x: ls.shared_x + 1,
            };
            let tw = self.transfer(branch_idx,&pw).inspect_err(|_| {
                self.flow = saved_flow.clone();
            })?;
            let te = self.transfer(branch_idx,&pe).inspect_err(|_| {
                self.flow = saved_flow.clone();
            })?;
            resolved_shares.push((ls.shared_x, tw, te));
        }

        // 2e. Mixed outputs (including Kovarex-style mixed catalyst self-loops!).
        let mut resolved_mixed: Vec<(String, Vec<&BusTrack>, Vec<i32>, bool, bool)> = Vec::new();
        let mixed_src_x = mixed.map(|(x, _)| x);
        if let Some((src_x, outputs)) = mixed {
            for (name, out_rate) in outputs {
                if catalyst_in_mixed.contains(name.as_str()) {
                    let ins = &input_by_item[name.as_str()];
                    let in_rate: f64 = ins.iter().map(|p| p.rate).sum();
                    let net_rate = *out_rate + in_rate;
                    let p = ItemPort {
                        item: name.as_str(),
                        rate: net_rate,
                        x: src_x,
                    };
                    let ts = self.transfer(branch_idx,&p).inspect_err(|_| {
                        self.flow = saved_flow.clone();
                    })?;
                    let mut in_xs: Vec<i32> = ins.iter().map(|p| p.x).collect();
                    in_xs.sort_unstable();
                    resolved_mixed.push((name.clone(), ts, in_xs, net_rate >= -1e-6, *out_rate >= -2.0 * in_rate));
                } else {
                    let p = ItemPort {
                        item: name.as_str(),
                        rate: *out_rate,
                        x: src_x,
                    };
                    let ts = self.transfer(branch_idx,&p).inspect_err(|_| {
                        self.flow = saved_flow.clone();
                    })?;
                    resolved_mixed.push((name.clone(), ts, Vec::new(), true, false));
                }
            }
        }

        // 3. Build anchor flags for every active item track.
        // Track West/East boundary ownership separately so two disjoint tracks sharing the
        // same packed physical row (one ending here, one starting here) BOTH route cleanly!
        let mut active_track_ids = BTreeSet::new();
        let mut claimed_west_rows = BTreeSet::new();
        let mut claimed_east_rows = BTreeSet::new();
        let mut all_active_tracks: Vec<(&BusTrack, bool, bool, bool)> = Vec::new();

        let make_anchor_flags = |track: &BusTrack| -> (bool, bool) {
            if track.dir() == Direction::East {
                let w = self.track_has_flow.get(&track.track_id).copied().unwrap_or(true);
                let e = track.is_overflow
                    || (track.end_cut > branch_idx + 1)
                    || (track.end_cut >= self.num_branches
                        && self.east_export_items.contains(&track.resource));
                (w, e)
            } else {
                let w = track.start_cut < branch_idx || track.start_cut == 0;
                let e = track.end_cut > branch_idx + 1;
                (w, e)
            }
        };

        let mut register_track = |t: &'a BusTrack, is_out: bool| -> (bool, bool) {
            let (w, e) = make_anchor_flags(t);
            active_track_ids.insert(t.track_id);
            if w {
                claimed_west_rows.insert(t.physical_row);
            }
            if e {
                claimed_east_rows.insert(t.physical_row);
            }
            all_active_tracks.push((t, w, e, is_out));
            (w, e)
        };

        let tap_priority = |track: &BusTrack| -> bool {
            if track.is_overflow {
                return true;
            }
            let bands = &self.tracks[track.resource.as_str()];
            let low = bands
                .iter()
                .find(|b| b.track.track_id == track.track_id)
                .expect("tap belongs to a registered band")
                .low;
            let left = saved_flow.get(&track.resource).copied().unwrap_or(0.);
            let right = self.flow.get(&track.resource).copied().unwrap_or(0.);
            // A batch may occupy several stacks. On a pair of equal
            // taps priority would fill the entire first column before
            // the other sees its first ingredient.
            let single = input_by_item.len() <= 4
                && (bands.len() == 1
                    || bands
                        .iter()
                        .all(|b| b.track.dir() == Direction::East && b.low == 0.));
            let flow = band_flows(track.dir(), left, right, low, track.rate_per_sec);
            if flow.1 > 1e-6
                && self
                    .feeds
                    .share
                    .get(&branch_idx)
                    .is_some_and(|inputs| inputs.contains(track.resource.as_str()))
            {
                return false;
            }
            prioritize_tap(track.dir(), flow, single)
        };

        let mut single_specs = Vec::new();
        let mut two_specs = Vec::new();
        let mut dual_specs = Vec::new();
        let mut share_specs = Vec::new();
        let mut catalyst_specs = Vec::new();
        let mut filter_specs = Vec::new();

        for (wx, ex, tracks) in &resolved_duals {
            let mut t_specs = Vec::with_capacity(tracks.len());
            for &t in tracks {
                let (w, e) = register_track(t, false);
                t_specs.push(PartitionBusTrackSpec {
                    y_row: bus.item_row_y(t.physical_row),
                    dir: t.dir(),
                    has_west_anchor: w,
                    has_east_anchor: e,
                    branch_x: *wx,
                    is_branch_input: true,
                    is_overflow: tap_priority(t),
                });
            }
            dual_specs.push(FreeDualInputSpec {
                west_x: *wx,
                east_x: *ex,
                tracks: t_specs,
            });
        }

        for (port, tracks) in &resolved_singles {
            if tracks.len() == 1 {
                let t = tracks[0];
                let (w, e) = register_track(t, port.rate > 0.0);
                single_specs.push(PartitionBusTrackSpec {
                    y_row: bus.item_row_y(t.physical_row),
                    dir: t.dir(),
                    has_west_anchor: w,
                    has_east_anchor: e,
                    branch_x: port.x,
                    is_branch_input: port.rate < 0.0,
                    is_overflow: port.rate < 0.0 && tap_priority(t),
                });
            } else if tracks.len() == 2 {
                let (t0, t1) = (tracks[0], tracks[1]);
                let (w0, e0) = register_track(t0, port.rate > 0.0);
                let (w1, e1) = register_track(t1, port.rate > 0.0);
                two_specs.push(FreeTwoTrackPortSpec {
                    branch_x: port.x,
                    is_branch_input: port.rate < 0.0,
                    tracks: [
                        PartitionBusTrackSpec {
                            y_row: bus.item_row_y(t0.physical_row),
                            dir: t0.dir(),
                            has_west_anchor: w0,
                            has_east_anchor: e0,
                            branch_x: port.x,
                            is_branch_input: port.rate < 0.0,
                            is_overflow: if port.rate < 0.0 { tap_priority(t0) } else { t0.is_overflow },
                        },
                        PartitionBusTrackSpec {
                            y_row: bus.item_row_y(t1.physical_row),
                            dir: t1.dir(),
                            has_west_anchor: w1,
                            has_east_anchor: e1,
                            branch_x: port.x,
                            is_branch_input: port.rate < 0.0,
                            is_overflow: if port.rate < 0.0 { tap_priority(t1) } else { t1.is_overflow },
                        },
                    ],
                });
            }
        }

        for (shared_x, tws, tes) in &resolved_shares {
            let mut west_tracks = Vec::with_capacity(tws.len());
            for &tw in tws {
                let (ww, we) = register_track(tw, false);
                west_tracks.push(PartitionBusTrackSpec {
                    y_row: bus.item_row_y(tw.physical_row),
                    dir: tw.dir(),
                    has_west_anchor: ww,
                    has_east_anchor: we,
                    branch_x: *shared_x - 1,
                    is_branch_input: true,
                    is_overflow: tap_priority(tw),
                });
            }
            let mut east_tracks = Vec::with_capacity(tes.len());
            for &te in tes {
                let (ew, ee) = register_track(te, false);
                east_tracks.push(PartitionBusTrackSpec {
                    y_row: bus.item_row_y(te.physical_row),
                    dir: te.dir(),
                    has_west_anchor: ew,
                    has_east_anchor: ee,
                    branch_x: *shared_x + 1,
                    is_branch_input: true,
                    is_overflow: tap_priority(te),
                });
            }
            share_specs.push(FreeLaneShareSpec {
                shared_x: *shared_x,
                west_tracks,
                east_tracks,
            });
        }

        for (in_xs, out_x, tracks, net_prod, share) in &resolved_catalysts {
            let tracks = tracks
                .iter()
                .map(|&t| {
                    let (w, e) = register_track(t, *net_prod);
                    PartitionBusTrackSpec {
                    y_row: bus.item_row_y(t.physical_row),
                    dir: t.dir(),
                    has_west_anchor: w,
                    has_east_anchor: e,
                    branch_x: *out_x,
                    is_branch_input: !*net_prod,
                    is_overflow: if *net_prod { t.is_overflow } else { tap_priority(t) },
                }
                })
                .collect();
            catalyst_specs.push(FreeCatalystLoopSpec {
                in_xs: in_xs.clone(),
                out_x: *out_x,
                tracks,
                net_producer: *net_prod,
                share_feedback: *share,
            });
        }

        for (name, ts, cat_in_xs, net_prod, share) in &resolved_mixed {
            let mut t_specs = Vec::with_capacity(ts.len());
            for &t in ts {
                let (w, e) = register_track(t, *net_prod);
                t_specs.push(PartitionBusTrackSpec {
                    y_row: bus.item_row_y(t.physical_row),
                    dir: t.dir(),
                    has_west_anchor: w,
                    has_east_anchor: e,
                    branch_x: mixed_src_x.expect("mixed output has a source"),
                    is_branch_input: !*net_prod,
                    is_overflow: if *net_prod { t.is_overflow } else { tap_priority(t) },
                });
            }
            filter_specs.push(SegmentFilterItemSpec {
                item_name: name.clone(),
                tracks: t_specs,
                catalyst_in_xs: cat_in_xs.clone(),
                net_producer: *net_prod,
                share_feedback: *share,
            });
        }

        // 4. Collect pass-through item tracks (free to route inside `[x_left..=x_right]`!).
        let mut pass_through_tracks: Vec<&BusTrack> = Vec::new();
        let mut pass_through_belts: Vec<PassThroughBeltSpec> = Vec::new();
        for t in self.all_tracks {
            if active_track_ids.contains(&t.track_id) {
                continue;
            }
            let crosses = t.start_cut <= branch_idx
                && (t.end_cut > branch_idx
                    || t.is_overflow
                    || (t.end_cut >= self.num_branches
                        && self.east_export_items.contains(&t.resource)));
            if crosses
                && !claimed_west_rows.contains(&t.physical_row)
                && !claimed_east_rows.contains(&t.physical_row)
            {
                claimed_west_rows.insert(t.physical_row);
                claimed_east_rows.insert(t.physical_row);
                pass_through_tracks.push(t);
                pass_through_belts.push(PassThroughBeltSpec {
                    y_row: bus.item_row_y(t.physical_row),
                    dir: t.dir(),
                });
            }
        }

        // 5. Collect ALL active + pass-through fluid nets for this segment!
        let mut pins_by_ftid: BTreeMap<usize, Vec<(i32, f64)>> = BTreeMap::new();
        for fp in fluid_pins {
            pins_by_ftid
                .entry(fp.track_id)
                .or_default()
                .push((fp.x, fp.signed_rate));
        }
        let mut fluid_entries: Vec<(&BusTrack, bool, bool, Vec<(i32, f64)>)> = Vec::new();
        for ft in all_fluid_tracks {
            let pins = pins_by_ftid.remove(&ft.track_id).unwrap_or_default();
            let has_w = ft.start_cut < branch_idx || ft.start_cut == 0;
            let has_e = ft.end_cut > branch_idx + 1
                || ft.is_overflow
                || ft.end_cut >= self.num_branches;
            if !pins.is_empty() {
                fluid_entries.push((ft, has_w, has_e, pins));
            } else {
                let crosses = ft.start_cut <= branch_idx
                    && (ft.end_cut > branch_idx
                        || ft.is_overflow
                        || ft.end_cut >= self.num_branches);
                if crosses {
                    fluid_entries.push((ft, true, true, Vec::new()));
                }
            }
        }

        // 6. Compute tightest segment X bounds `[x_left ..= base_right]`.
        let mut all_xs: Vec<i32> = Vec::new();
        all_xs.extend(ports.iter().map(|p| p.x));
        for ls in lane_shares {
            all_xs.push(ls.shared_x - 1);
            all_xs.push(ls.shared_x + 1);
        }
        if let Some(sx) = mixed_src_x {
            all_xs.push(sx);
        }
        all_xs.extend(fluid_pins.iter().map(|fp| fp.x));

        let min_px = all_xs.iter().copied().min().unwrap_or(min_x_left + 1);
        let max_px = all_xs.iter().copied().max().unwrap_or(min_right_end - 1);
        let x_left = (min_px - 1).min(min_x_left).max(self.prev_part_right + 1).max(2);
        let base_right = min_right_end.max(max_px + 2).max(x_left + 4);

        // 7. Check relative-geometry cache (only when no pre-existing static obstacles overlap interior).
        let clear_end = (x_left..=base_right + 56)
            .find(|&x| (0..=y_bot_max).any(|y| !grid.belt_tile_is_free(x, y)))
            .map_or(base_right + 56, |x| x - 1);
        let cache_key = (clear_end >= base_right).then(|| UnifiedCacheKey {
            y_bot_min,
            y_bot_max,
            min_span_w: base_right - x_left,
            rel_src_x: mixed_src_x.map(|x| x - x_left),
            rel_singles: single_specs
                .iter()
                .map(|t| (t.y_row, t.dir.as_u8(), t.has_west_anchor, t.has_east_anchor, t.branch_x - x_left, t.is_branch_input, t.is_overflow))
                .collect(),
            rel_twos: two_specs
                .iter()
                .map(|tp| (
                    tp.branch_x - x_left,
                    tp.is_branch_input,
                    [
                        (tp.tracks[0].y_row, tp.tracks[0].dir.as_u8(), tp.tracks[0].has_west_anchor, tp.tracks[0].has_east_anchor, tp.tracks[0].is_overflow),
                        (tp.tracks[1].y_row, tp.tracks[1].dir.as_u8(), tp.tracks[1].has_west_anchor, tp.tracks[1].has_east_anchor, tp.tracks[1].is_overflow),
                    ],
                ))
                .collect(),
            rel_duals: dual_specs
                .iter()
                .map(|d| (d.west_x - x_left, d.east_x - x_left, d.tracks.iter().map(|t| (t.y_row, t.dir.as_u8(), t.has_west_anchor, t.has_east_anchor, t.is_overflow)).collect()))
                .collect(),
            rel_shares: share_specs
                .iter()
                .map(|s| (
                    s.shared_x - x_left,
                    s.west_tracks.iter().map(|t| (t.y_row, t.dir.as_u8(), t.has_west_anchor, t.has_east_anchor, t.is_overflow)).collect(),
                    s.east_tracks.iter().map(|t| (t.y_row, t.dir.as_u8(), t.has_west_anchor, t.has_east_anchor, t.is_overflow)).collect(),
                ))
                .collect(),
            rel_catalysts: catalyst_specs
                .iter()
                .map(|c| (
                    c.in_xs.iter().map(|&x| x - x_left).collect(),
                    c.out_x - x_left,
                    c.tracks.iter().map(|t| (t.y_row, t.dir.as_u8(), t.has_west_anchor, t.has_east_anchor, t.is_overflow)).collect(),
                    c.net_producer, c.share_feedback,
                ))
                .collect(),
            rel_filters: filter_specs
                .iter()
                .map(|f| (
                    f.item_name.clone(),
                    f.tracks.iter().map(|t| (t.y_row, t.dir.as_u8(), t.has_west_anchor, t.has_east_anchor, t.is_overflow)).collect(),
                    f.catalyst_in_xs.iter().map(|&x| x - x_left).collect(),
                    f.net_producer, f.share_feedback,
                ))
                .collect(),
            pass_belts: pass_through_belts.iter().map(|p| (p.y_row, p.dir.as_u8())).collect(),
            rel_fluids: fluid_entries
                .iter()
                .map(|(ft, w, e, pins)| (
                    ft.track_id, ft.physical_row,
                    bus.fluid_row_y(ft.physical_row),
                    *w,
                    *e,
                    pins.iter().map(|(x, _)| x - x_left).collect(),
                ))
                .collect(),
        });

        let memo = cache_key.map(|k| self.cache.shapes.entry(k).or_default());
        let solved = {
            let solve_box =
                |y_bot: i32, x_right: i32, fast_probe: bool| -> Option<UnifiedSegmentSolution> {
                // Verify all boundary anchors are free in `grid`.
                for &(t, w, e, _) in &all_active_tracks {
                    let yr = bus.item_row_y(t.physical_row);
                    if (w && !grid.belt_tile_is_free(x_left, yr))
                        || (e && !grid.belt_tile_is_free(x_right, yr))
                    {
                        return None;
                    }
                }
                for pt in &pass_through_belts {
                    if !grid.belt_tile_is_free(x_left, pt.y_row)
                        || !grid.belt_tile_is_free(x_right, pt.y_row)
                    {
                        return None;
                    }
                }
                let fluid_nets: Vec<SegmentFluidNetSpec> = fluid_entries
                    .iter()
                    .map(|(ft, has_w, has_e, pins)| SegmentFluidNetSpec {
                        fluid_id: ft.track_id,
                        y_row: bus.fluid_row_y(ft.physical_row),
                        has_west_anchor: *has_w,
                        has_east_anchor: *has_e,
                        branch_pins: pins.iter().map(|&(px, _)| (px, y_bot)).collect(),
                    })
                    .collect();
                for fn_spec in &fluid_nets {
                    if (fn_spec.has_west_anchor && !grid.belt_tile_is_free(x_left, fn_spec.y_row))
                        || (fn_spec.has_east_anchor
                            && !grid.belt_tile_is_free(x_right, fn_spec.y_row))
                    {
                        return None;
                    }
                }
                let req = UnifiedSegmentRequest {
                    x_left,
                    x_right,
                    y_bot,
                    pipe_span,
                    single_tracks: &single_specs,
                    two_track_ports: &two_specs,
                    dual_inputs: &dual_specs,
                    lane_shares: &share_specs,
                    catalyst_loops: &catalyst_specs,
                    mixed_output: mixed_src_x.map(|x| (x, filter_specs.as_slice())),
                    pass_through_belts: &pass_through_belts,
                    fluid_nets: &fluid_nets,
                };
                solve_unified_segment(grid, spec, &req, fast_probe, &super::parse_item_signal)
            };

            let mut memo = memo;
            let mut try_box = |yb: i32, xr: i32, fast: bool| {
                if xr <= clear_end
                    && let Some(table) = memo.as_deref_mut()
                {
                    let key = (yb, xr - x_left, fast);
                    if let Some(hit) = table.get(&key) {
                        // Only reuse successes when the placement does not
                        // accidentally pair with a neighbouring tunnel.
                        let shifted = hit.as_ref().map(|s| s.shifted_x(x_left));
                        if shifted.as_ref().is_none_or(|s| {
                            s.belt_nets
                                .iter()
                                .all(|n| n.clears_existing_tunnels(grid, spec))
                                && s.pipe_nets
                                    .iter()
                                    .flat_map(|n| &n.steps)
                                    .flat_map(|t| t.placed_tiles())
                                    .all(|(x, y)| grid.is_free(x, y))
                        }) {
                            self.cache.reused += 1;
                            return shifted;
                        }
                    }
                    self.cache.solved += 1;
                    let result = solve_box(yb, xr, fast);
                    table.insert(key, result.as_ref().map(|s| s.shifted_x(-x_left)));
                    result
                } else {
                    self.cache.solved += 1;
                    solve_box(yb, xr, fast)
                }
            };

            // Build candidate heights from `y_bot_min..=y_bot_max` (starting as tight as possible!).
            let mut y_candidates: Vec<i32> = Vec::new();
            for step in [0, 1, 2, 4, 7, 11, 16, 22] {
                let y = (y_bot_min + step).min(y_bot_max);
                if y_candidates.last() != Some(&y) {
                    y_candidates.push(y);
                }
                if y >= y_bot_max {
                    break;
                }
            }

            let is_mixed = mixed.is_some();
            let width_steps: &[i32] = if is_mixed {
                &[0, 6, 14, 24, 38, 56]
            } else {
                &[0, 2, 6, 12, 22]
            };

            let width = base_right - x_left + 1;
            super::boxes::search(
                width,
                branch_body_height,
                &y_candidates,
                width_steps,
                |y, w| try_box(y, x_left + w - 1, true),
            )
            .map(|(w, route)| (x_left + w - 1, route))
            .or_else(|| {
                // A hard segment can still use the extended solver.
                [16, 32, 56].into_iter().find_map(|extra| {
                    let xr = base_right + extra;
                    try_box(y_bot_max, xr, false).map(|route| (xr, route))
                })
            })
        };

        let Some((x_right, sol)) = solved else {
            self.flow = saved_flow;
            return Err(LayoutError::RoutingChannel {
                branch: branch_idx,
                height: (y_bot_max - y_bot_min + 6).max(8),
            });
        };

        // 9. Commit splitters, belts, and pipes atomically into `grid` and register with `bus`!
        self.intakes.place(grid, branch_idx, fluid_pins, &sol)?;
        emit_unified_solution(grid, spec, &sol)?;

        for &(t, w, e, is_out) in &all_active_tracks {
            bus.mark_partition_routed(t, x_left, x_right, w, e);
            if is_out {
                self.track_has_flow.insert(t.track_id, true);
            }
        }
        for &pt in &pass_through_tracks {
            bus.mark_partition_routed(pt, x_left, x_right, true, true);
        }
        for (ft, has_w, has_e, pins) in &fluid_entries {
            bus.mark_fluid_partition_routed(ft, x_left, x_right, *has_w, *has_e, pins);
        }

        self.prev_part_right = x_right;
        let feedback = sol
            .feedback_pairs
            .iter()
            .filter_map(|&(index, first, fork)| {
                let item = &resolved_catalysts[index].2.first()?.resource;
                let stem = sol.splitters[first].output_pins()[0];
                let legs = fork.map(|i| sol.splitters[i].output_pins());
                let (_, _, _, producing, share) = &resolved_catalysts[index];
                let outlet = (*producing && *share).then(|| sol.splitters[first].output_pins()[1]);
                let belt = super::freshness::return_belt(grid, spec, &sol, stem, legs, outlet);
                Some((item.to_owned(), belt))
            })
            .collect();
        Ok(UnifiedBranchResult {
            feedback,
            x_left,
            x_right: min_right_end.max(x_right + 1),
            y_bot: sol.best_y_bot,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cut_sign_and_band_index_do_not_depend_on_tap_priority() {
        use Direction::{East, West};
        let east = band_flows(East, 25., 18., 15., 15.);
        let west = band_flows(West, -18., -25., 15., 15.);
        assert_eq!(east, (10., 3.));
        assert_eq!(west, east);
        assert_eq!(band_flows(West, -12., -25., 0., 15.), (15., 12.));
        assert_eq!(band_flows(West, 5., -3., 0., 15.), (3., 0.));
        assert!(prioritize_tap(East, east, false));
        assert!(!prioritize_tap(West, west, false));
        assert!(prioritize_tap(West, (3., 0.), false));
        assert!(!prioritize_tap(East, (10., 5.), false));
        assert!(prioritize_tap(East, (10., 6.), true));
    }

    #[test]
    fn a_transfer_uses_each_parallel_or_opposing_track_it_crosses() {
        let tracks = [Direction::East, Direction::East, Direction::West]
            .into_iter()
            .enumerate()
            .map(|(track_id, dir)| BusTrack {
                track_id,
                resource: "ore".into(),
                is_fluid: false,
                direction: dir.as_u8(),
                rate_per_sec: 30.0,
                physical_row: track_id,
                start_cut: 0,
                end_cut: 1,
                is_overflow: false,
            })
            .collect::<Vec<_>>();
        let mut cache = RouteCache::default();
        let mut router = ItemRouter::new(
            &mut cache,
            &tracks,
            &[("ore".into(), 45.0)],
            &BTreeSet::new(),
            4,
        );
        let mut transfer = |rate| {
            router
                .transfer(0,&ItemPort {
                    item: "ore",
                    x: 0,
                    rate,
                })
                .unwrap()
                .iter()
                .map(|t| t.track_id)
                .collect::<Vec<_>>()
        };
        // 45 -> 25 crosses the seam between two eastbound belts.
        assert_eq!(transfer(-20.0), [1, 0]);
        assert_eq!(transfer(20.0), [0, 1]);
        assert_eq!(transfer(-30.0), [1, 0]);
        // 15 -> -5 consumes eastbound supply and westbound feedback.
        assert_eq!(transfer(-20.0), [2, 0]);
        assert_eq!(transfer(20.0), [2, 0]);

        let mut uneven = tracks.clone();
        uneven[0].rate_per_sec = 10.;
        uneven[1].rate_per_sec = 25.;
        let mut router = ItemRouter::new(
            &mut cache,
            &uneven,
            &[("ore".into(), 18.)],
            &BTreeSet::new(),
            4,
        );
        assert!(router.track_has_flow[&1]);
        let mut take = |rate| {
            router
                .transfer(
                    0,
                    &ItemPort {
                        item: "ore",
                        x: 0,
                        rate,
                    },
                )
                .unwrap()
                .iter()
                .map(|t| t.track_id)
                .collect::<Vec<_>>()
        };
        assert_eq!(take(-8.), [1]);
        assert_eq!(take(-9.), [0]);
        assert_eq!(take(18.), [0, 1]);
        assert_eq!(take(-10.), [1, 0]);

        // Same resource, two independent pairs of producer + user.
        uneven.truncate(2);
        uneven[0].end_cut = 2;
        uneven[1].start_cut = 2;
        uneven[1].end_cut = 4;
        let mut local = ItemRouter::new(&mut cache, &uneven, &[], &BTreeSet::new(), 4);
        for (branch, rate) in [10., -10., 25., -25.].into_iter().enumerate() {
            let active = local
                .transfer(
                    branch,
                    &ItemPort {
                        item: "ore",
                        x: 0,
                        rate,
                    },
                )
                .unwrap();
            assert_eq!(active.len(), 1);
            assert_eq!(active[0].track_id, branch / 2);
        }
    }
}
