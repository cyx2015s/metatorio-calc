//! Connect branch terminals to the belt lanes carrying their signed bus transfer.
use super::{BeltSpec, BusFabric, BusTrack, Direction, GridBuilder, LayoutError};
use std::collections::{BTreeMap, BTreeSet, HashMap};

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
    keep_bus_straight: bool,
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
            prev_part_right: 0,
            flow: external.iter().cloned().collect(),
            capacity,
            pf_cache: HashMap::new(),
            free_part_cache: HashMap::new(),
        }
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
            bus.tap_item(grid, track, x)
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

    /// Unified Free-Evolution Partition Router for branches with a mixed multi-output belt
    /// (`mixed_outputs.len() >= 2`) and/or 2-track ports:
    /// Places ALL filter splitters (4 orientations x 2 filter sides, including bus-deferred
    /// placement directly inside open item-bus rows!), 2-track merge/split splitters, and bus
    /// T-splitters freely via `solve_free_partition`, trying progressively wider partition windows
    /// `[x_left..=x_right]` until PathFinder converges with 0 conflicts!
    /// Returns `Ok(Some(new_right_end))` on convergence, or `Ok(None)` to fall back cleanly.
    pub(super) fn try_connect_branch_free_mixed(
        &mut self,
        grid: &mut GridBuilder,
        bus: &mut BusFabric,
        spec: &BeltSpec,
        input_ports: &[ItemPort],
        mixed_src_x: i32,
        mixed_outputs: &[(String, f64)],
        fluid_columns: &[i32],
        local_top: i32,
        min_right_end: i32,
        branch_idx: usize,
        parse_sig: impl Fn(&str) -> crate::schema::SignalId,
    ) -> Result<Option<i32>, LayoutError> {
        if self.keep_bus_straight || mixed_outputs.len() < 2 || local_top < 2 {
            return Ok(None);
        }
        // Skip catalyst self-loop branches (same item in both input and mixed_outputs).
        if input_ports.iter().any(|p| mixed_outputs.iter().any(|(o, _)| o == p.item)) {
            return Ok(None);
        }

        // Snapshot flow state so we can roll back cleanly if `solve_free_partition` returns `None`.
        let saved_flow = self.flow.clone();

        // Group double-row paired same-item inputs (e.g. West & East `scrap` ports) into ONE combined
        // transfer so they share a single 1-to-2 or 2-to-2 free balancer splitter!
        let mut paired_map: BTreeMap<&str, Vec<&ItemPort>> = BTreeMap::new();
        for p in input_ports {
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
        let mut resolved_mixed = Vec::with_capacity(mixed_outputs.len());
        for (name, rate) in mixed_outputs {
            let p = ItemPort { item: name.as_str(), rate: *rate, x: mixed_src_x };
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
                    branch_x: mixed_src_x,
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

        let min_px = input_ports.iter().map(|p| p.x).chain(std::iter::once(mixed_src_x)).min().unwrap();
        let max_px = input_ports.iter().map(|p| p.x).chain(std::iter::once(mixed_src_x)).max().unwrap();
        let x_left = (min_px - 1).max(self.prev_part_right + 2).max(2);
        let y_bot = local_top - 1;
        if min_px <= x_left || !grid.is_free(mixed_src_x, y_bot) {
            self.flow = saved_flow;
            return Ok(None);
        }

        // Check canonical relative-coordinate cache first (instant reuse for identical branches!).
        let base_right = min_right_end.max(max_px + 2).max(x_left + 8);
        let cache_key = if two_specs.is_empty() {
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
                shifted.occupied_tiles().iter().all(|&(tx, ty)| grid.is_free(tx, ty))
            });
            let nets_ok = sp_ok && rel_sol.nets.iter().all(|n| {
                n.steps.iter().all(|st| match *st {
                    crate::pathfinder::RouteStep::Surface { x, y, .. } => grid.is_free(x + x_left, y),
                    crate::pathfinder::RouteStep::Underground { x0, y0, x1, y1, .. } => grid.is_free(x0 + x_left, y0) && grid.is_free(x1 + x_left, y1),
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
            for extra_w in [0i32, 8, 16, 26, 36, 46] {
                let x_right = base_right + extra_w;
                let anchors_ok = all_active_tracks.iter().all(|&(t, w, e, _)| {
                    let yr = bus.item_row_y(t.physical_row);
                    (!w || grid.is_free(x_left, yr)) && (!e || grid.is_free(x_right, yr))
                }) && input_ports.iter().all(|p| grid.is_free(p.x, y_bot));
                if !anchors_ok {
                    continue;
                }
                if let Some(sol) = crate::pathfinder::solve_free_partition(
                    grid,
                    spec,
                    &single_specs,
                    &two_specs,
                    &dual_specs,
                    Some((mixed_src_x, &filter_specs)),
                    &fluid_rows,
                    &pass_through_rows,
                    fluid_columns,
                    x_left,
                    x_right,
                    0,
                    y_bot,
                    y_bot,
                    &parse_sig,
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
                return Ok(Some(x_right + 1));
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
        let mut jog_idx = 0i32;

        // Items that are both consumed and produced by this same branch (catalyst self-loops
        // like Kovarex or Pentapod Egg) stay in the ordered adapter so feed stays East of tap.
        let mut self_loop_items: BTreeSet<&str> = BTreeSet::new();
        for p_in in ports.iter().filter(|p| p.rate < 0.0) {
            if ports.iter().any(|p_out| p_out.rate > 0.0 && p_out.item == p_in.item) {
                self_loop_items.insert(p_in.item);
            }
        }
        // Also collect free-placed 2-track splitters positioned right above `port.x` (no right-side exile!)
        let mut free_splitters: Vec<(&ItemPort, Vec<&BusTrack>, i32, i32, crate::pathfinder::ChannelSplitter)> = Vec::new();
        let mut reserved_sp_tiles: std::collections::HashSet<(i32, i32)> = std::collections::HashSet::new();

        for (port, tracks) in resolved {
            let can_go_direct = tracks.len() == 1
                && !self_loop_items.contains(port.item)
                && !used_direct_x.contains(&port.x)
                && used_row_xs
                    .get(&tracks[0].physical_row)
                    .is_none_or(|xs| xs.iter().all(|&ox| (ox - port.x).abs() >= 3));
            if can_go_direct || !adapter {
                if tracks.len() == 1 {
                    used_direct_x.insert(port.x);
                    used_row_xs
                        .entry(tracks[0].physical_row)
                        .or_default()
                        .push(port.x);
                    direct_ports.push((port, tracks[0]));
                } else {
                    let a = right_end + 5 + 8 * jog_idx;
                    let row = bus_top + 5 + jog_idx * 3;
                    jog_idx += 1;
                    jogged_ports.push((port, tracks, a, row));
                }
            } else {
                // For a 2-track merge/split port, try placing a free `ChannelSplitter` right near
                // `port.x` inside the channel instead of exiling it to `right_end + 5 + 8 * k`!
                let mut placed_free = false;
                if tracks.len() == 2 && !self_loop_items.contains(port.item) && local_top >= bus_top + 5 {
                    let tap0 = port.x;
                    let t0_ok = !used_direct_x.contains(&tap0)
                        && used_row_xs
                            .get(&tracks[0].physical_row)
                            .is_none_or(|xs| xs.iter().all(|&ox| (ox - tap0).abs() >= 3));
                    let tap1_opt = if t0_ok {
                        [3, -3, 2, -2, 4, -4, 5, -5, 6, -6].into_iter().map(|d| port.x + d).find(|&cand| {
                            cand >= 2
                                && !used_direct_x.contains(&cand)
                                && !fluid_columns.contains(&cand)
                                && ports.iter().all(|op| op.x == port.x || (op.x - cand).abs() >= 2)
                                && used_row_xs
                                    .get(&tracks[1].physical_row)
                                    .is_none_or(|xs| xs.iter().all(|&ox| (ox - cand).abs() >= 3))
                                && (tracks[0].physical_row != tracks[1].physical_row || (cand - tap0).abs() >= 3)
                        })
                    } else {
                        None
                    };
                    if let Some(tap1) = tap1_opt {
                        let input = port.rate < 0.0;
                        let dir = if input { Direction::South } else { Direction::North };
                        let pref_y = bus_top + 1;
                        if let Some((sx, sy)) = crate::pathfinder::find_free_splitter_spot(
                            grid,
                            dir,
                            port.x,
                            pref_y,
                            (port.x - 3).max(2),
                            port.x + 3,
                            bus_top + 1,
                            (local_top - 2).max(bus_top + 1),
                            &reserved_sp_tiles,
                            fluid_columns,
                        ) {
                            let priority = if input { "right" } else { "left" };
                            let sp = crate::pathfinder::ChannelSplitter {
                                x: sx,
                                y: sy,
                                dir,
                                input_priority: Some(priority.into()),
                                output_priority: Some(priority.into()),
                                filter: None,
                            };
                            for &(tx, ty) in &sp.occupied_tiles() {
                                reserved_sp_tiles.insert((tx, ty));
                            }
                            for &(px, py) in sp.input_pins().iter().chain(sp.output_pins().iter()) {
                                reserved_sp_tiles.insert((px, py));
                            }
                            used_direct_x.insert(tap0);
                            used_direct_x.insert(tap1);
                            used_row_xs.entry(tracks[0].physical_row).or_default().push(tap0);
                            used_row_xs.entry(tracks[1].physical_row).or_default().push(tap1);
                            free_splitters.push((port, tracks.clone(), tap0, tap1, sp));
                            placed_free = true;
                        }
                    }
                }
                if !placed_free {
                    let a = right_end + 5 + 8 * jog_idx;
                    let row = bus_top + 5 + jog_idx * 3;
                    jog_idx += 1;
                    jogged_ports.push((port, tracks, a, row));
                }
            }
        }

        // 0. Unified Partition-Level Free-Deformation Bus Router (when `!keep_bus_straight`):
        //    Fixes ONLY the West/East partition boundary anchors and branch terminals; PathFinder
        //    freely deforms active bus segments and places T-splitters inside `[x_left..=x_right]`!
        if !self.keep_bus_straight
            && !direct_ports.is_empty()
            && free_splitters.is_empty()
            && jogged_ports.is_empty()
            && self_loop_items.is_empty()
        {
            let mut active_rows = BTreeSet::new();
            let mut rows_unique = true;
            for &(_, track) in &direct_ports {
                if !active_rows.insert(track.physical_row) {
                    rows_unique = false;
                    break;
                }
            }
            if rows_unique {
                let min_px = direct_ports.iter().map(|(p, _)| p.x).min().unwrap();
                let max_px = direct_ports.iter().map(|(p, _)| p.x).max().unwrap();
                let x_left = (min_px - 1).max(self.prev_part_right + 2).max(2);
                let x_right = (max_px + 1).max(x_left + 3);
                let y_bot = local_top - 1;
                if min_px > x_left && max_px < x_right && y_bot >= 1 {
                    let mut specs = Vec::with_capacity(direct_ports.len());
                    let mut anchors_free = true;
                    for &(port, track) in &direct_ports {
                        let y_row = bus.item_row_y(track.physical_row);
                        let dir = track.dir();
                        let is_in = port.rate < 0.0;
                        let (has_west, has_east) = if dir == Direction::East {
                            let w = self.track_has_flow.get(&track.track_id).copied().unwrap_or(true);
                            let e = track.is_overflow
                                || (track.end_cut > branch_idx + 1)
                                || (track.end_cut >= self.num_branches && self.east_export_items.contains(&track.resource));
                            (w, e)
                        } else {
                            let w = track.start_cut < branch_idx || track.start_cut == 0;
                            let e = track.end_cut > branch_idx + 1;
                            (w, e)
                        };
                        if (has_west && !grid.is_free(x_left, y_row))
                            || (has_east && !grid.is_free(x_right, y_row))
                            || !grid.is_free(port.x, y_bot)
                        {
                            anchors_free = false;
                            break;
                        }
                        specs.push(crate::pathfinder::PartitionBusTrackSpec {
                            y_row,
                            dir,
                            has_west_anchor: has_west,
                            has_east_anchor: has_east,
                            branch_x: port.x,
                            is_branch_input: is_in,
                            is_overflow: track.is_overflow,
                        });
                    }
                    if anchors_free {
                        let mut protected_rows: Vec<i32> = bus.fluid_row_ys().to_vec();
                        for t in self.all_tracks {
                            if !active_rows.contains(&t.physical_row) {
                                let crosses = t.start_cut <= branch_idx
                                    && (t.end_cut > branch_idx
                                        || t.is_overflow
                                        || (t.end_cut >= self.num_branches && self.east_export_items.contains(&t.resource)));
                                if crosses {
                                    protected_rows.push(bus.item_row_y(t.physical_row));
                                }
                            }
                        }
                        if let Some(sol) = crate::pathfinder::route_partition_bus_compact(
                            grid,
                            spec,
                            &specs,
                            &protected_rows,
                            fluid_columns,
                            x_left,
                            x_right,
                            0,
                            y_bot,
                            y_bot,
                        ) {
                            crate::pathfinder::emit_channel_splitters(grid, spec, &sol.splitters)?;
                            crate::pathfinder::emit_routed_nets(grid, spec, &sol.nets)?;
                            for ((port, track), sp) in direct_ports.iter().zip(specs.iter()) {
                                bus.mark_partition_routed(track, x_left, x_right, sp.has_west_anchor, sp.has_east_anchor);
                                if port.rate > 0.0 {
                                    self.track_has_flow.insert(track.track_id, true);
                                }
                            }
                            self.prev_part_right = x_right;
                            return Ok(end.max(x_right + 1));
                        }
                    }
                }
            }
        }

        // 1. Tap/feed all direct single-track ports right at `port.x`, plus free-placed 2-track splitters!
        for &(port, track) in &direct_ports {
            if port.rate < 0.0 {
                let is_last = track.end_cut == branch_idx + 1;
                self.tap_or_direct(bus, grid, track, port.x, is_last)?;
            } else {
                self.feed_or_direct(bus, grid, track, port.x)?;
            }
        }
        for (port, tracks, tap0, tap1, sp) in &free_splitters {
            if port.rate < 0.0 {
                self.tap_or_direct(bus, grid, tracks[0], *tap0, tracks[0].end_cut == branch_idx + 1)?;
                self.tap_or_direct(bus, grid, tracks[1], *tap1, tracks[1].end_cut == branch_idx + 1)?;
            } else {
                self.feed_or_direct(bus, grid, tracks[0], *tap0)?;
                self.feed_or_direct(bus, grid, tracks[1], *tap1)?;
            }
            crate::pathfinder::emit_channel_splitters(grid, spec, std::slice::from_ref(sp))?;
            end = end.max(*tap1 + 2).max(sp.x + 2);
        }

        // 2. Tap/feed & place 2-track splitter headers for jogged ports.
        for (port, tracks, a, _row) in &jogged_ports {
            let input = port.rate < 0.0;
            for (j, track) in tracks.iter().enumerate() {
                let x = *a + j as i32 * 4;
                if input {
                    self.tap_or_direct(bus, grid, track, x, track.end_cut == branch_idx + 1)?;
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
            for (port, _, tap0, tap1, sp) in &free_splitters {
                let in_pins = sp.input_pins();
                let out_pins = sp.output_pins();
                x_min = x_min.min(port.x).min(*tap0).min(*tap1).min(sp.x);
                x_max = x_max.max(port.x).max(*tap0).max(*tap1).max(sp.x + 1);
                if port.rate < 0.0 {
                    // South-facing merge splitter: bus taps (tap0, tap1) -> splitter inputs (right=priority, left=secondary),
                    // splitter right (priority) output -> branch port!
                    pf_nets.push(crate::pathfinder::ChannelNet {
                        start: (*tap0, bus_top),
                        start_dir: Direction::South,
                        end: in_pins[1], // right input (x = sp.x)
                        end_dir: Direction::South,
                    });
                    pf_nets.push(crate::pathfinder::ChannelNet {
                        start: (*tap1, bus_top),
                        start_dir: Direction::South,
                        end: in_pins[0], // left input (x = sp.x + 1)
                        end_dir: Direction::South,
                    });
                    pf_nets.push(crate::pathfinder::ChannelNet {
                        start: out_pins[1], // right output (x = sp.x)
                        start_dir: Direction::South,
                        end: (port.x, local_top - 1),
                        end_dir: Direction::South,
                    });
                } else {
                    // North-facing split splitter: branch port -> splitter left (priority) input,
                    // splitter outputs (left=priority -> tap0, right=overflow -> tap1)!
                    pf_nets.push(crate::pathfinder::ChannelNet {
                        start: (port.x, local_top - 1),
                        start_dir: Direction::North,
                        end: in_pins[0], // left input (x = sp.x)
                        end_dir: Direction::North,
                    });
                    pf_nets.push(crate::pathfinder::ChannelNet {
                        start: out_pins[0], // left output (x = sp.x)
                        start_dir: Direction::North,
                        end: (*tap0, bus_top),
                        end_dir: Direction::North,
                    });
                    pf_nets.push(crate::pathfinder::ChannelNet {
                        start: out_pins[1], // right output (x = sp.x + 1)
                        start_dir: Direction::North,
                        end: (*tap1, bus_top),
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

            let pf_routed = if !pf_nets.is_empty() && local_top > bus_top + 3 {
                let bx0 = x_min - 1;
                let bx1 = x_max + 1;
                let by0 = bus_top;
                let by1 = local_top - 1;
                let mut rel_blocked = Vec::new();
                for y in by0..=by1 {
                    for x in bx0..=bx1 {
                        if !grid.is_free(x, y) {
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
                // Deterministic fallback: lay horizontal jog rows + vertical underground risers.
                for (port, _, a, row) in &jogged_ports {
                    let input = port.rate < 0.0;
                    let dir = if input { Direction::South } else { Direction::North };
                    let horizontal = if input { Direction::West } else { Direction::East };
                    for x in port.x..=*a {
                        let turns = if input { x == port.x } else { x == *a };
                        grid.place_belt_spec(spec, x, *row, if turns { dir } else { horizontal })?;
                    }
                }
                for &(port, _) in &direct_ports {
                    let dir = if port.rate < 0.0 { Direction::South } else { Direction::North };
                    vertical_belts(grid, spec, port.x, bus_top, local_top, dir)?;
                }
                for (port, _, a, row) in &jogged_ports {
                    let dir = if port.rate < 0.0 { Direction::South } else { Direction::North };
                    vertical_belts(grid, spec, *a, bus_top + 3, *row, dir)?;
                    vertical_belts(grid, spec, port.x, *row + 1, local_top, dir)?;
                }
            }
            for &x in fluid_columns {
                let mut y = bus_top + 1;
                while y <= local_top {
                    if !grid.is_free(x, y + 1) && y < local_top {
                        grid.place_pipe_to_ground(x, y, Direction::North)?;
                        grid.place_pipe_to_ground(x, y + 2, Direction::South)?;
                        y += 3;
                    } else {
                        grid.place_pipe(x, y)?;
                        y += 1;
                    }
                }
            }
        }
        self.prev_part_right = self.prev_part_right.max(end);
        Ok(end)
    }
}

fn vertical_belts(
    grid: &mut GridBuilder,
    spec: &BeltSpec,
    x: i32,
    mut y: i32,
    end: i32,
    dir: Direction,
) -> Result<(), LayoutError> {
    let (top, bottom) = if dir == Direction::South {
        ("input", "output")
    } else {
        ("output", "input")
    };
    while y < end {
        if y + 1 < end && !grid.is_free(x, y + 1) {
            grid.place_underground_spec(spec, x, y, dir, top)?;
            grid.place_underground_spec(spec, x, y + 2, dir, bottom)?;
            y += 3;
        } else {
            grid.place_belt_spec(spec, x, y, dir)?;
            y += 1;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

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
