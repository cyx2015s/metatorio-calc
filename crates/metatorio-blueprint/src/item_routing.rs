//! Connect branch terminals to the belt lanes carrying their signed bus transfer.
use super::{BeltSpec, BusFabric, BusTrack, Direction, GridBuilder, LayoutError};
use std::collections::{BTreeMap, BTreeSet, HashMap};

pub(super) const FIRST_JOG_ROW: i32 = 5;
pub(super) const JOG_ROW_PITCH: i32 = 3;

pub(super) struct ItemPort<'a> {
    pub item: &'a str,
    pub rate: f64,
    pub x: i32,
}

pub(super) struct ItemRouter<'a> {
    all_tracks: &'a [BusTrack],
    tracks: BTreeMap<&'a str, Vec<&'a BusTrack>>,
    flow: BTreeMap<String, f64>,
    external_items: BTreeSet<String>,
    east_export_items: BTreeSet<String>,
    track_has_flow: BTreeMap<usize, bool>,
    num_branches: usize,
    #[allow(dead_code)]
    keep_bus_straight: bool,
    isolate_taps: bool,
    prev_part_right: i32,
    capacity: f64,
    /// Symmetry/template cache for PathFinder channel solutions keyed by relative net geometry.
    pf_cache: HashMap<PfCacheKey, Vec<crate::pathfinder::RoutedNet>>,
    /// Symmetry cache for `solve_free_partition` keyed by relative partition geometry & track flags.
    free_part_cache: HashMap<FreePartCacheKey, (i32, crate::pathfinder::PartitionBusSolution)>,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct FreePartCacheKey {
    y_bot: i32,
    rel_src_x: i32,
    rel_singles: Vec<(i32, u8, bool, bool, i32, bool, bool)>,
    rel_duals: Vec<(i32, i32, Vec<(i32, u8, bool, bool, bool)>)>,
    rel_filters: Vec<(String, Vec<(i32, u8, bool, bool, bool)>)>,
    fluid_rows: Vec<i32>,
    pass_rows: Vec<i32>,
    rel_fluid_cols: Vec<i32>,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct PfCacheKey {
    w: i32,
    h: i32,
    nets: Vec<(i32, i32, u8, i32, i32, u8)>,
    fluid_cols: Vec<i32>,
    blocked: Vec<(i32, i32)>,
}

impl<'a> ItemRouter<'a> {
    pub(super) fn new(
        tracks: &'a [BusTrack],
        external: &[(String, f64)],
        east_export: &BTreeSet<String>,
        num_branches: usize,
        keep_bus_straight: bool,
        capacity: f64,
    ) -> Self {
        let mut by_item = BTreeMap::<_, Vec<_>>::new();
        for track in tracks {
            by_item
                .entry(track.resource.as_str())
                .or_default()
                .push(track);
        }
        Self {
            all_tracks: tracks,
            tracks: by_item,
            external_items: external.iter().filter(|(_, r)| *r > 1e-6).map(|(k, _)| k.clone()).collect(),
            east_export_items: east_export.clone(),
            track_has_flow: tracks.iter().map(|t| (t.track_id, t.start_cut == 0)).collect(),
            num_branches,
            keep_bus_straight,
            isolate_taps: false,
            prev_part_right: 0,
            flow: external.iter().cloned().collect(),
            capacity,
            pf_cache: HashMap::new(),
            free_part_cache: HashMap::new(),
        }
    }

    pub(super) fn isolate_taps(&mut self) {
        self.isolate_taps = true;
    }

    pub(super) fn has_multiple_tracks(&self, item: &str) -> bool {
        self.tracks.get(item).is_some_and(|t| t.len() > 1)
    }

    // Each lane carries one belt-width band of the signed cut flow. A single
    // terminal fits on a belt, so its change can intersect at most two bands.
    fn transfer(&mut self, port: &ItemPort) -> Result<Vec<&'a BusTrack>, LayoutError> {
        let missing = || LayoutError::ItemTrackCapacity(port.item.to_owned());
        let tracks = self.tracks.get(port.item).ok_or_else(missing)?;
        let net = self.flow.entry(port.item.to_owned()).or_default();
        let before = *net;
        *net += port.rate;
        let (lo, hi) = (before.min(*net), before.max(*net));
        let mut chosen = Vec::new();
        let mut covered = 0.0;
        let cap = if self.external_items.contains(port.item) {
            self.capacity
        } else {
            self.capacity * 0.5
        };
        for (dir, start, end) in [(Direction::West, -hi, -lo), (Direction::East, lo, hi)] {
            for (i, &track) in tracks.iter().filter(|t| t.dir() == dir).enumerate() {
                let low = i as f64 * cap;
                let overlap = end.min(low + cap) - start.max(low);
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
            return Ok(vec![tracks[0]]);
        }
        if chosen.is_empty() || chosen.len() > 2 || (covered - port.rate.abs()).abs() > 1e-6 {
            return Err(missing());
        }
        Ok(chosen)
    }


    fn tap_or_direct(
        &mut self,
        bus: &mut BusFabric,
        grid: &mut GridBuilder,
        track: &BusTrack,
        x: i32,
        is_last_consumer: bool,
    ) -> Result<(), LayoutError> {
        if is_last_consumer
            && track.dir() == Direction::East
            && !track.is_overflow
            && !self.east_export_items.contains(&track.resource)
        {
            bus.tap_item_direct(grid, track, x)
        } else {
            bus.tap_item(grid, track, x, false)
        }
    }

    fn feed_or_direct(
        &mut self,
        bus: &mut BusFabric,
        grid: &mut GridBuilder,
        track: &BusTrack,
        x: i32,
    ) -> Result<(), LayoutError> {
        let already_has_flow = self.track_has_flow.get(&track.track_id).copied().unwrap_or(true);
        self.track_has_flow.insert(track.track_id, true);
        if !already_has_flow && track.dir() == Direction::East && track.start_cut > 0 {
            bus.feed_item_direct(grid, track, x)
        } else {
            bus.feed_item(grid, track, x)
        }
    }

    /// Try routing the entire branch, committing track transfers only on success.
    pub(super) fn try_connect_branch_free(
        &mut self,
        grid: &mut GridBuilder,
        bus: &mut BusFabric,
        spec: &BeltSpec,
        ports: &[ItemPort],
        mixed: Option<(i32, &[(String, f64)])>,
        fluid_columns: &[i32],
        local_top: i32,
        min_right_end: i32,
        branch_idx: usize,
    ) -> Result<Option<i32>, LayoutError> {
        if self.isolate_taps || local_top < 2 || (ports.is_empty() && mixed.is_none()) {
            return Ok(None);
        }
        // A catalyst must take its input before returning any product to the same track.
        if ports.iter().filter(|p| p.rate < 0.0).any(|p| {
            ports.iter().any(|q| q.rate > 0.0 && p.item == q.item)
                || mixed.is_some_and(|(_, outputs)| outputs.iter().any(|(item, _)| item == p.item))
        }) {
            return Ok(None);
        }

        // Snapshot flow state so we can roll back cleanly if `solve_free_partition` returns `None`.
        let saved_flow = self.flow.clone();

        // Group double-row paired same-item inputs (e.g. West & East `scrap` ports) into ONE combined
        // transfer so they share a single 1-to-2 or 2-to-2 free balancer splitter!
        let mut paired_map: BTreeMap<&str, Vec<&ItemPort>> = BTreeMap::new();
        for p in ports {
            paired_map.entry(p.item).or_default().push(p);
        }
        let mut resolved_inputs: Vec<(&ItemPort, Vec<&BusTrack>)> = Vec::new();
        let mut resolved_duals: Vec<(i32, i32, Vec<&BusTrack>)> = Vec::new();
        for (item, ps) in paired_map {
            if ps.len() == 2 && ps[0].rate < 0.0 && ps[1].rate < 0.0 {
                let comb = ItemPort { item, rate: ps[0].rate + ps[1].rate, x: ps[0].x };
                match self.transfer(&comb) {
                    Ok(ts) if !ts.is_empty() && ts.len() <= 2 => {
                        let (wx, ex) = if ps[0].x <= ps[1].x { (ps[0].x, ps[1].x) } else { (ps[1].x, ps[0].x) };
                        resolved_duals.push((wx, ex, ts));
                    }
                    _ => {
                        self.flow = saved_flow;
                        return Ok(None);
                    }
                }
            } else {
                for p in ps {
                    match self.transfer(p) {
                        Ok(ts) => resolved_inputs.push((p, ts)),
                        Err(_) => {
                            self.flow = saved_flow;
                            return Ok(None);
                        }
                    }
                }
            }
        }
        let mut resolved_mixed = Vec::new();
        let mixed_src_x = mixed.map(|(x, _)| x);
        for (mixed_src_x, (name, rate)) in mixed
            .into_iter()
            .flat_map(|(x, outputs)| outputs.iter().map(move |output| (x, output)))
        {
            let p = ItemPort {
                item: name.as_str(),
                rate: *rate,
                x: mixed_src_x,
            };
            match self.transfer(&p) {
                Ok(ts) if !ts.is_empty() && ts.len() <= 2 => resolved_mixed.push((name.clone(), ts)),
                _ => {
                    self.flow = saved_flow;
                    return Ok(None);
                }
            }
        }

        // Verify all active rows are distinct so each row has a clean boundary anchor pair.
        let mut active_rows = BTreeSet::new();
        let mut all_active_tracks: Vec<(&BusTrack, bool, bool, bool)> = Vec::new();
        let make_anchor_flags = |track: &BusTrack| -> (bool, bool) {
            if track.dir() == Direction::East {
                let w = self.track_has_flow.get(&track.track_id).copied().unwrap_or(true);
                let e = track.is_overflow
                    || (track.end_cut > branch_idx + 1)
                    || (track.end_cut >= self.num_branches && self.east_export_items.contains(&track.resource));
                (w, e)
            } else {
                let w = track.start_cut < branch_idx || track.start_cut == 0;
                let e = track.end_cut > branch_idx + 1;
                (w, e)
            }
        };

        let mut single_specs = Vec::new();
        let mut two_specs = Vec::new();
        let mut dual_specs = Vec::new();
        for (wx, ex, tracks) in &resolved_duals {
            let mut t_specs = Vec::with_capacity(tracks.len());
            for &t in tracks {
                if !active_rows.insert(t.physical_row) {
                    self.flow = saved_flow;
                    return Ok(None);
                }
                let (w, e) = make_anchor_flags(t);
                all_active_tracks.push((t, w, e, false));
                t_specs.push(crate::pathfinder::PartitionBusTrackSpec {
                    y_row: bus.item_row_y(t.physical_row),
                    dir: t.dir(),
                    has_west_anchor: w,
                    has_east_anchor: e,
                    branch_x: *wx,
                    is_branch_input: true,
                    is_overflow: t.is_overflow,
                });
            }
            dual_specs.push(crate::pathfinder::FreeDualInputSpec {
                west_x: *wx,
                east_x: *ex,
                tracks: t_specs,
            });
        }
        for (port, tracks) in &resolved_inputs {
            if tracks.len() == 1 {
                let t = tracks[0];
                if !active_rows.insert(t.physical_row) {
                    self.flow = saved_flow;
                    return Ok(None);
                }
                let (w, e) = make_anchor_flags(t);
                all_active_tracks.push((t, w, e, port.rate > 0.0));
                single_specs.push(crate::pathfinder::PartitionBusTrackSpec {
                    y_row: bus.item_row_y(t.physical_row),
                    dir: t.dir(),
                    has_west_anchor: w,
                    has_east_anchor: e,
                    branch_x: port.x,
                    is_branch_input: port.rate < 0.0,
                    is_overflow: t.is_overflow,
                });
            } else if tracks.len() == 2 {
                let (t0, t1) = (tracks[0], tracks[1]);
                if !active_rows.insert(t0.physical_row) || !active_rows.insert(t1.physical_row) {
                    self.flow = saved_flow;
                    return Ok(None);
                }
                let (w0, e0) = make_anchor_flags(t0);
                let (w1, e1) = make_anchor_flags(t1);
                all_active_tracks.push((t0, w0, e0, port.rate > 0.0));
                all_active_tracks.push((t1, w1, e1, port.rate > 0.0));
                two_specs.push(crate::pathfinder::FreeTwoTrackPortSpec {
                    branch_x: port.x,
                    is_branch_input: port.rate < 0.0,
                    tracks: [
                        crate::pathfinder::PartitionBusTrackSpec {
                            y_row: bus.item_row_y(t0.physical_row),
                            dir: t0.dir(),
                            has_west_anchor: w0,
                            has_east_anchor: e0,
                            branch_x: port.x,
                            is_branch_input: port.rate < 0.0,
                            is_overflow: t0.is_overflow,
                        },
                        crate::pathfinder::PartitionBusTrackSpec {
                            y_row: bus.item_row_y(t1.physical_row),
                            dir: t1.dir(),
                            has_west_anchor: w1,
                            has_east_anchor: e1,
                            branch_x: port.x,
                            is_branch_input: port.rate < 0.0,
                            is_overflow: t1.is_overflow,
                        },
                    ],
                });
            } else {
                self.flow = saved_flow;
                return Ok(None);
            }
        }

        let mut filter_specs = Vec::with_capacity(resolved_mixed.len());
        for (name, ts) in &resolved_mixed {
            let mut t_specs = Vec::with_capacity(ts.len());
            for &t in ts {
                if !active_rows.insert(t.physical_row) {
                    self.flow = saved_flow;
                    return Ok(None);
                }
                let (w, e) = make_anchor_flags(t);
                all_active_tracks.push((t, w, e, true));
                t_specs.push(crate::pathfinder::PartitionBusTrackSpec {
                    y_row: bus.item_row_y(t.physical_row),
                    dir: t.dir(),
                    has_west_anchor: w,
                    has_east_anchor: e,
                    branch_x: mixed_src_x.expect("mixed output has a source"),
                    is_branch_input: false,
                    is_overflow: t.is_overflow,
                });
            }
            filter_specs.push(crate::pathfinder::FreeFilterItemSpec {
                item_name: name.clone(),
                tracks: t_specs,
            });
        }

        let fluid_rows: Vec<i32> = bus.fluid_row_ys().to_vec();
        let mut pass_through_rows: Vec<i32> = Vec::new();
        for t in self.all_tracks {
            if !active_rows.contains(&t.physical_row) {
                let crosses = t.start_cut <= branch_idx
                    && (t.end_cut > branch_idx
                        || t.is_overflow
                        || (t.end_cut >= self.num_branches && self.east_export_items.contains(&t.resource)));
                if crosses {
                    pass_through_rows.push(bus.item_row_y(t.physical_row));
                }
            }
        }

        let terminal_xs = || ports.iter().map(|p| p.x).chain(mixed_src_x);
        let min_px = terminal_xs().min().unwrap();
        let max_px = terminal_xs().max().unwrap();
        let x_left = (min_px - 1).max(self.prev_part_right + 1).max(2);
        let y_bot = local_top - 1;
        if min_px <= x_left || !terminal_xs().all(|x| grid.belt_tile_is_free(x, y_bot)) {
            self.flow = saved_flow;
            return Ok(None);
        }

        let base_right = if mixed.is_some() {
            min_right_end.max(max_px + 2).max(x_left + 8)
        } else {
            (max_px + 2).max(x_left + 5)
        };
        let cache_key = if two_specs.is_empty()
            && let Some(mixed_src_x) = mixed_src_x
        {
            let mut rf_cols: Vec<i32> = fluid_columns
                .iter()
                .copied()
                .filter(|&fx| fx >= x_left && fx <= base_right + 48)
                .map(|fx| fx - x_left)
                .collect();
            rf_cols.sort_unstable();
            Some(FreePartCacheKey {
                y_bot,
                rel_src_x: mixed_src_x - x_left,
                rel_singles: single_specs
                    .iter()
                    .map(|t| (t.y_row, t.dir.as_u8(), t.has_west_anchor, t.has_east_anchor, t.branch_x - x_left, t.is_branch_input, t.is_overflow))
                    .collect(),
                rel_duals: dual_specs
                    .iter()
                    .map(|d| (d.west_x - x_left, d.east_x - x_left, d.tracks.iter().map(|t| (t.y_row, t.dir.as_u8(), t.has_west_anchor, t.has_east_anchor, t.is_overflow)).collect()))
                    .collect(),
                rel_filters: filter_specs
                    .iter()
                    .map(|f| (f.item_name.clone(), f.tracks.iter().map(|t| (t.y_row, t.dir.as_u8(), t.has_west_anchor, t.has_east_anchor, t.is_overflow)).collect()))
                    .collect(),
                fluid_rows: fluid_rows.clone(),
                pass_rows: pass_through_rows.clone(),
                rel_fluid_cols: rf_cols,
            })
        } else {
            None
        };

        let cached_sol = cache_key.as_ref().and_then(|k| self.free_part_cache.get(k)).and_then(|(span_w, rel_sol)| {
            let x_right = x_left + *span_w;
            let sp_ok = rel_sol.splitters.iter().all(|sp| {
                let mut shifted = sp.clone();
                shifted.x += x_left;
                shifted.occupied_tiles().iter().all(|&(tx, ty)| grid.belt_tile_is_free(tx, ty))
            });
            let nets_ok = sp_ok && rel_sol.nets.iter().all(|n| {
                n.steps.iter().all(|st| match *st {
                    crate::pathfinder::RouteStep::Surface { x, y, .. } => grid.belt_tile_is_free(x + x_left, y),
                    crate::pathfinder::RouteStep::Underground { x0, y0, x1, y1, .. } => grid.belt_tile_is_free(x0 + x_left, y0) && grid.belt_tile_is_free(x1 + x_left, y1),
                })
            });
            if nets_ok {
                let splitters = rel_sol.splitters.iter().map(|sp| { let mut c = sp.clone(); c.x += x_left; c }).collect();
                let nets = rel_sol.nets.iter().map(|n| crate::pathfinder::RoutedNet {
                    steps: n.steps.iter().map(|st| match *st {
                        crate::pathfinder::RouteStep::Surface { x, y, dir } => crate::pathfinder::RouteStep::Surface { x: x + x_left, y, dir },
                        crate::pathfinder::RouteStep::Underground { x0, y0, x1, y1, dir } => crate::pathfinder::RouteStep::Underground { x0: x0 + x_left, y0, x1: x1 + x_left, y1, dir },
                    }).collect(),
                }).collect();
                Some((x_right, crate::pathfinder::PartitionBusSolution { best_y_bottom: rel_sol.best_y_bottom, splitters, nets }))
            } else {
                None
            }
        });

        let solved = if let Some(hit) = cached_sol {
            Some(hit)
        } else {
            let mut found = None;
            let widths: &[i32] = if mixed.is_some() {
                &[0, 8, 16, 26, 36, 46]
            } else {
                &[0, 4, 8, 16]
            };
            for &extra_w in widths {
                let x_right = base_right + extra_w;
                let anchors_ok = all_active_tracks.iter().all(|&(t, w, e, _)| {
                    let yr = bus.item_row_y(t.physical_row);
                    (!w || grid.belt_tile_is_free(x_left, yr)) && (!e || grid.belt_tile_is_free(x_right, yr))
                });
                if !anchors_ok {
                    continue;
                }
                if let Some(sol) = crate::pathfinder::solve_free_partition(
                    grid,
                    spec,
                    &single_specs,
                    &two_specs,
                    &dual_specs,
                    mixed_src_x.map(|x| (x, filter_specs.as_slice())),
                    &fluid_rows,
                    &pass_through_rows,
                    fluid_columns,
                    x_left,
                    x_right,
                    0,
                    y_bot,
                    y_bot,
                    super::parse_item_signal,
                ) {
                    if let Some(k) = cache_key {
                        let rel_splitters = sol.splitters.iter().map(|sp| { let mut c = sp.clone(); c.x -= x_left; c }).collect();
                        let rel_nets = sol.nets.iter().map(|n| crate::pathfinder::RoutedNet {
                            steps: n.steps.iter().map(|st| match *st {
                                crate::pathfinder::RouteStep::Surface { x, y, dir } => crate::pathfinder::RouteStep::Surface { x: x - x_left, y, dir },
                                crate::pathfinder::RouteStep::Underground { x0, y0, x1, y1, dir } => crate::pathfinder::RouteStep::Underground { x0: x0 - x_left, y0, x1: x1 - x_left, y1, dir },
                            }).collect(),
                        }).collect();
                        self.free_part_cache.insert(k, (x_right - x_left, crate::pathfinder::PartitionBusSolution { best_y_bottom: sol.best_y_bottom, splitters: rel_splitters, nets: rel_nets }));
                    }
                    found = Some((x_right, sol));
                    break;
                }
            }
            found
        };

        if let Some((x_right, sol)) = solved {
            {
                crate::pathfinder::emit_channel_splitters(grid, spec, &sol.splitters)?;
                crate::pathfinder::emit_routed_nets(grid, spec, &sol.nets)?;
                // Register any tile placed on a pass-through item row so `BusFabric::finalize`
                // automatically jumps horizontally underneath it!
                for sp in &sol.splitters {
                    for &(sx, sy) in &sp.occupied_tiles() {
                        bus.mark_foreign_if_item_row(sy, sx);
                    }
                }
                for net in &sol.nets {
                    for step in &net.steps {
                        match *step {
                            crate::pathfinder::RouteStep::Surface { x, y, .. } => {
                                bus.mark_foreign_if_item_row(y, x);
                            }
                            crate::pathfinder::RouteStep::Underground { x0, y0, x1, y1, .. } => {
                                bus.mark_foreign_if_item_row(y0, x0);
                                bus.mark_foreign_if_item_row(y1, x1);
                            }
                        }
                    }
                }
                for &(t, w, e, is_out) in &all_active_tracks {
                    bus.mark_partition_routed(t, x_left, x_right, w, e);
                    if is_out {
                        self.track_has_flow.insert(t.track_id, true);
                    }
                }
                self.prev_part_right = x_right;
                return Ok(Some(min_right_end.max(x_right + 1)));
            }
        }

        self.flow = saved_flow;
        Ok(None)
    }

    pub(super) fn connect_branch(
        &mut self,
        grid: &mut GridBuilder,
        bus: &mut BusFabric,
        spec: &BeltSpec,
        ports: &[ItemPort],
        fluid_columns: &[i32],
        local_top: i32,
        right_end: i32,
        branch_idx: usize,
    ) -> Result<i32, LayoutError> {
        if let Some(end) = self.try_connect_branch_free(
            grid,
            bus,
            spec,
            ports,
            None,
            fluid_columns,
            local_top,
            right_end,
            branch_idx,
        )? {
            return Ok(end);
        }

        let bus_top = bus.y_bus_end();
        let adapter = local_top != bus_top;
        let mut end = right_end;

        // Resolve all port track assignments up front so single-track ports can go straight
        // up/down at `port.x` (zero bends, zero staircase width!) instead of detouring right.
        let mut resolved = Vec::with_capacity(ports.len());
        for port in ports {
            resolved.push((port, self.transfer(port)?));
        }

        let mut direct_ports: Vec<(&ItemPort, &BusTrack)> = Vec::new();
        let mut jogged_ports: Vec<(&ItemPort, Vec<&BusTrack>, i32, i32)> = Vec::new();
        let mut used_direct_x: BTreeSet<i32> = BTreeSet::new();
        let mut used_row_xs: BTreeMap<usize, Vec<i32>> = BTreeMap::new();

        // Items that are both consumed and produced by this same branch (catalyst self-loops
        // like Kovarex or Pentapod Egg) stay in the ordered adapter so feed stays East of tap.
        let mut self_loop_items: BTreeSet<&str> = BTreeSet::new();
        for p_in in ports.iter().filter(|p| p.rate < 0.0) {
            if ports.iter().any(|p_out| p_out.rate > 0.0 && p_out.item == p_in.item) {
                self_loop_items.insert(p_in.item);
            }
        }
        for (port, tracks) in resolved {
            let can_go_direct = !self.isolate_taps
                && tracks.len() == 1
                && !self_loop_items.contains(port.item)
                && !used_direct_x.contains(&port.x)
                && used_row_xs
                    .get(&tracks[0].physical_row)
                    .is_none_or(|xs| xs.iter().all(|&x| (x - port.x).abs() >= 3));
            if can_go_direct {
                used_direct_x.insert(port.x);
                used_row_xs
                    .entry(tracks[0].physical_row)
                    .or_default()
                    .push(port.x);
                direct_ports.push((port, tracks[0]));
            } else {
                let slot = jogged_ports.len() as i32;
                let x = right_end + 5 + 8 * slot;
                let row = bus_top + FIRST_JOG_ROW + JOG_ROW_PITCH * slot;
                jogged_ports.push((port, tracks, x, row));
            }
        }

        if !adapter && !jogged_ports.is_empty() {
            return Err(LayoutError::RoutingChannel {
                branch: branch_idx,
                height: 6,
            });
        }

        let mut last_input_x = BTreeMap::<usize, i32>::new();
        for &(port, track) in &direct_ports {
            if port.rate < 0.0 {
                last_input_x
                    .entry(track.track_id)
                    .and_modify(|x| *x = (*x).max(port.x))
                    .or_insert(port.x);
            }
        }
        for (port, tracks, x, _) in &jogged_ports {
            if port.rate < 0.0 {
                for (lane, track) in tracks.iter().enumerate() {
                    last_input_x.insert(track.track_id, x + lane as i32 * 4);
                }
            }
        }
        let is_last_input = |track: &BusTrack, x| {
            track.end_cut == branch_idx + 1 && last_input_x.get(&track.track_id) == Some(&x)
        };
        for &(port, track) in &direct_ports {
            if port.rate < 0.0 {
                self.tap_or_direct(bus, grid, track, port.x, is_last_input(track, port.x))?;
            } else {
                self.feed_or_direct(bus, grid, track, port.x)?;
            }
        }

        // 2. Tap/feed & place 2-track splitter headers for jogged ports.
        for (port, tracks, a, _row) in &jogged_ports {
            let input = port.rate < 0.0;
            for (j, track) in tracks.iter().enumerate() {
                let x = *a + j as i32 * 4;
                if input {
                    if self_loop_items.contains(port.item) {
                        bus.tap_item(grid, track, x, true)?;
                    } else {
                        self.tap_or_direct(bus, grid, track, x, is_last_input(track, x))?;
                    }
                } else {
                    self.feed_or_direct(bus, grid, track, x)?;
                }
            }
            let dir = if input { Direction::South } else { Direction::North };
            grid.place_belt_spec(spec, *a, bus_top, dir)?;
            grid.place_belt_spec(spec, *a, bus_top + 1, dir)?;
            if tracks.len() == 2 {
                grid.place_belt_spec(spec, *a + 4, bus_top, dir)?;
                for x in (*a + 1)..=(*a + 4) {
                    let facing = match (input, x - *a) {
                        (true, 1) => Direction::South,
                        (true, _) => Direction::West,
                        (false, 4) => Direction::North,
                        (false, _) => Direction::East,
                    };
                    grid.place_belt_spec(spec, x, bus_top + 1, facing)?;
                }
                let priority = if input { "right" } else { "left" };
                grid.place_rect(&spec.splitter_name, *a, bus_top + 2, 2, 1, Some(dir), |e| {
                    e.output_priority = Some(priority.into());
                    e.input_priority = Some(priority.into());
                })?;
                if input {
                    grid.reserve_unused_outlet(*a + 1, bus_top + 3);
                }
            } else {
                grid.place_belt_spec(spec, *a, bus_top + 2, dir)?;
            }
            end = end.max(*a + 5);
        }

        // 3. Route the adapter channel (`bus_top..local_top`) via PathFinder (A* + Negotiated
        //    Congestion), with seamless deterministic fallback if the channel is overly constrained.
        if adapter {
            let mut pf_nets = Vec::with_capacity(direct_ports.len() + jogged_ports.len());
            let mut x_min = i32::MAX;
            let mut x_max = i32::MIN;
            for &(port, _) in &direct_ports {
                x_min = x_min.min(port.x);
                x_max = x_max.max(port.x);
                if port.rate < 0.0 {
                    pf_nets.push(crate::pathfinder::ChannelNet {
                        start: (port.x, bus_top),
                        start_dir: Direction::South,
                        end: (port.x, local_top - 1),
                        end_dir: Direction::South,
                    });
                } else {
                    pf_nets.push(crate::pathfinder::ChannelNet {
                        start: (port.x, local_top - 1),
                        start_dir: Direction::North,
                        end: (port.x, bus_top),
                        end_dir: Direction::North,
                    });
                }
            }
            for (port, _, a, _) in &jogged_ports {
                x_min = x_min.min(port.x).min(*a);
                x_max = x_max.max(port.x).max(*a);
                if port.rate < 0.0 {
                    pf_nets.push(crate::pathfinder::ChannelNet {
                        start: (*a, bus_top + 3),
                        start_dir: Direction::South,
                        end: (port.x, local_top - 1),
                        end_dir: Direction::South,
                    });
                } else {
                    pf_nets.push(crate::pathfinder::ChannelNet {
                        start: (port.x, local_top - 1),
                        start_dir: Direction::North,
                        end: (*a, bus_top + 3),
                        end_dir: Direction::North,
                    });
                }
            }

            let pf_routed = if !self.isolate_taps && !pf_nets.is_empty() && local_top > bus_top + 3 {
                let bx0 = x_min - 1;
                let bx1 = x_max + 1;
                let by0 = bus_top;
                let by1 = local_top - 1;
                let mut rel_blocked = Vec::new();
                for y in by0..=by1 {
                    for x in bx0..=bx1 {
                        if !grid.belt_tile_is_free(x, y) {
                            rel_blocked.push((x - bx0, y - by0));
                        }
                    }
                }
                let mut rel_fluids: Vec<i32> = fluid_columns
                    .iter()
                    .copied()
                    .filter(|&fx| fx >= bx0 && fx <= bx1)
                    .map(|fx| fx - bx0)
                    .collect();
                rel_fluids.sort_unstable();
                let cache_key = PfCacheKey {
                    w: bx1 - bx0 + 1,
                    h: by1 - by0 + 1,
                    nets: pf_nets
                        .iter()
                        .map(|n| {
                            (
                                n.start.0 - bx0,
                                n.start.1 - by0,
                                n.start_dir.as_u8(),
                                n.end.0 - bx0,
                                n.end.1 - by0,
                                n.end_dir.as_u8(),
                            )
                        })
                        .collect(),
                    fluid_cols: rel_fluids,
                    blocked: rel_blocked,
                };
                if let Some(cached_rel) = self.pf_cache.get(&cache_key) {
                    Some(
                        cached_rel
                            .iter()
                            .map(|rn| crate::pathfinder::RoutedNet {
                                steps: rn
                                    .steps
                                    .iter()
                                    .map(|st| match *st {
                                        crate::pathfinder::RouteStep::Surface { x, y, dir } => {
                                            crate::pathfinder::RouteStep::Surface {
                                                x: x + bx0,
                                                y: y + by0,
                                                dir,
                                            }
                                        }
                                        crate::pathfinder::RouteStep::Underground { x0, y0, x1, y1, dir } => {
                                            crate::pathfinder::RouteStep::Underground {
                                                x0: x0 + bx0,
                                                y0: y0 + by0,
                                                x1: x1 + bx0,
                                                y1: y1 + by0,
                                                dir,
                                            }
                                        }
                                    })
                                    .collect(),
                            })
                            .collect(),
                    )
                } else {
                    let solved = crate::pathfinder::route_channel_nets(
                        grid,
                        spec,
                        &pf_nets,
                        fluid_columns,
                        bx0,
                        bx1,
                        by0,
                        by1,
                    );
                    if let Some(ref sol) = solved {
                        let rel_sol: Vec<crate::pathfinder::RoutedNet> = sol
                            .iter()
                            .map(|rn| crate::pathfinder::RoutedNet {
                                steps: rn
                                    .steps
                                    .iter()
                                    .map(|st| match *st {
                                        crate::pathfinder::RouteStep::Surface { x, y, dir } => {
                                            crate::pathfinder::RouteStep::Surface {
                                                x: x - bx0,
                                                y: y - by0,
                                                dir,
                                            }
                                        }
                                        crate::pathfinder::RouteStep::Underground { x0, y0, x1, y1, dir } => {
                                            crate::pathfinder::RouteStep::Underground {
                                                x0: x0 - bx0,
                                                y0: y0 - by0,
                                                x1: x1 - bx0,
                                                y1: y1 - by0,
                                                dir,
                                            }
                                        }
                                    })
                                    .collect(),
                            })
                            .collect();
                        self.pf_cache.insert(cache_key, rel_sol);
                    }
                    solved
                }
            } else {
                None
            };

            if let Some(routed) = pf_routed {
                crate::pathfinder::emit_routed_nets(grid, spec, &routed)?;
            } else {
                if let Some((_, _, _, last_row)) = jogged_ports.last()
                    && *last_row + 1 >= local_top
                {
                    return Err(LayoutError::RoutingChannel {
                        branch: branch_idx,
                        height: *last_row - bus_top + 2,
                    });
                }
                // Fall back to fixed jog rows, with vertical belts crossing underneath.
                for (port, _, a, row) in &jogged_ports {
                    let input = port.rate < 0.0;
                    let dir = if input {
                        Direction::South
                    } else {
                        Direction::North
                    };
                    let horizontal = if input {
                        Direction::West
                    } else {
                        Direction::East
                    };
                    let (start, end, corner) = if input {
                        (port.x + 1, *a + 1, port.x)
                    } else {
                        (port.x, *a, *a)
                    };
                    let entry = if input { end - 1 } else { start };
                    place_straight_belts(grid, spec, |x| (x, *row), start..end, horizontal, Some(entry))?;
                    grid.place_belt_spec(spec, corner, *row, dir)?;
                }
                for &(port, _) in &direct_ports {
                    let dir = if port.rate < 0.0 {
                        Direction::South
                    } else {
                        Direction::North
                    };
                    place_straight_belts(grid, spec, |y| (port.x, y), bus_top..local_top, dir, None)?;
                }
                for (port, _, a, row) in &jogged_ports {
                    let dir = if port.rate < 0.0 {
                        Direction::South
                    } else {
                        Direction::North
                    };
                    place_straight_belts(grid, spec, |y| (*a, y), bus_top + 3..*row, dir, None)?;
                    place_straight_belts(grid, spec, |y| (port.x, y), *row + 1..local_top, dir, None)?;
                }
            }
        }
        self.prev_part_right = self.prev_part_right.max(end);
        Ok(end)
    }
}

fn place_straight_belts(
    grid: &mut GridBuilder,
    spec: &BeltSpec,
    tile: impl Fn(i32) -> (i32, i32),
    span: std::ops::Range<i32>,
    dir: Direction,
    surface_entry: Option<i32>,
) -> Result<(), LayoutError> {
    let len = span.len();
    if len == 0 {
        return Ok(());
    }
    let tile_at = |offset: usize| tile(span.start + offset as i32);
    let is_free = |offset| {
        let (x, y) = tile_at(offset);
        grid.belt_tile_is_free(x, y)
    };
    let entry = surface_entry.map(|pos| (pos - span.start) as usize);
    let max_span = spec.max_underground_span().max(0) as usize;
    // A landing is viable only if the rest of the route is viable. In particular,
    // a single free tile between obstacles cannot serve as two underground mouths.
    let mut next = vec![None; len + 1];
    next[len] = Some(len);
    for i in (0..len).rev() {
        if !is_free(i) {
            continue;
        }
        if next[i + 1].is_some() {
            next[i] = Some(i + 1);
        } else {
            for landing in i + 1..=i.saturating_add(max_span).min(len - 1) {
                if entry.is_some_and(|entry| (i..=landing).contains(&entry)) {
                    break;
                }
                let (x, y) = tile_at(landing);
                if grid.entity_at(x, y).is_some_and(|e| {
                    e.name == spec.underground_name && crate::topology::dir(e) == dir
                }) {
                    break;
                }
                if landing >= i + 2 && is_free(landing) && next[landing + 1].is_some() {
                    next[i] = Some(landing + 1);
                    break;
                }
            }
        }
    }
    if next[0].is_none() {
        return Err(LayoutError::BlockedBeltRoute {
            start: tile_at(0),
            end: tile_at(len - 1),
        });
    }

    let (first, second) = if matches!(dir, Direction::East | Direction::South) {
        ("input", "output")
    } else {
        ("output", "input")
    };
    let mut pos = 0;
    while pos < len {
        let (x, y) = tile_at(pos);
        let following = next[pos].expect("route planned before placement");
        if following == pos + 1 {
            grid.place_belt_spec(spec, x, y, dir)?;
        } else {
            let (lx, ly) = tile_at(following - 1);
            grid.place_underground_spec(spec, x, y, dir, first)?;
            grid.place_underground_spec(spec, lx, ly, dir, second)?;
        }
        pos = following;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fixed_jog_keeps_its_entry_corner_and_jumps_past_a_short_landing() {
        let mut grid = GridBuilder::new();
        let spec = BeltSpec::from_tier(super::super::BeltTier::Yellow);
        for x in [2, 4] {
            grid.place_pipe(x, 0).unwrap();
        }
        place_straight_belts(&mut grid, &spec, |x| (x, 0), 0..7, Direction::East, Some(0)).unwrap();
        assert!(grid.entity_at(0, 0).unwrap().io_type.is_none());
        assert_eq!(grid.entity_at(1, 0).unwrap().io_type.as_deref(), Some("input"));
        assert!(grid.is_free(3, 0));
        assert_eq!(grid.entity_at(5, 0).unwrap().io_type.as_deref(), Some("output"));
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
        let mut router = ItemRouter::new(&tracks, &[("ore".into(), 45.0)], &BTreeSet::new(), 4, false, 30.0);
        let mut transfer = |rate| {
            router
                .transfer(&ItemPort {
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
    }
}
