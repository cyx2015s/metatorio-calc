//! Decoupled Main Bus Fabric (`BusFabric`) with custom belt speed / underground span (`BeltSpec`)
//! and compact multi-lane bundle packing.
//!
//! Boundary contract with branch layouts (`layout.rs`):
//! - `BusFabric` owns all physical bus row Y-coordinates, bundle grouping, inter-bundle gaps,
//!   horizontal underground-belt bypasses around splitters, and vertical multi-bundle hops.
//! - Branch layouts only interact at `y_bus_end()` via `tap_item`, `feed_item`, `tap_fluid`,
//!   and `finalize`.

use std::collections::BTreeMap;
#[cfg(test)]
use std::collections::BTreeSet;

use serde::{Deserialize, Serialize};

use crate::belt_routing::{LineTile, line_tile, route_line};
use crate::bus_opt::BusTrack;
#[cfg(test)]
use crate::pathfinder::RoutedNet;
use crate::pathfinder::emit_routed_nets;
use crate::layout::{BeltTier, BusLaneSummary, FluidLaneSummary, GridBuilder, LayoutError};
use crate::schema::Direction;

/// Fully customizable belt specification (supports vanilla 2.1 tiers, belt stacking,
/// and arbitrary modded belt speeds / underground spans).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BeltSpec {
    pub belt_name: String,
    pub underground_name: String,
    pub splitter_name: String,
    /// Effective throughput in items/sec (already accounts for belt stacking if desired).
    pub items_per_sec: f64,
    /// Maximum empty tile gap between underground input and output (Yellow=4, Red=6, Blue=8, Turbo=10).
    pub max_underground_gap: i32,
    /// Optional override for lanes per bus bundle (defaults to `max_underground_gap.clamp(2, 8)`).
    pub max_bundle_lanes: Option<i32>,
}

impl BeltSpec {
    pub fn from_tier(tier: BeltTier) -> Self {
        let max_gap = tier.max_underground_span() - 1;
        Self {
            belt_name: tier.belt_name().to_string(),
            underground_name: tier.underground_name().to_string(),
            splitter_name: tier.splitter_name().to_string(),
            items_per_sec: tier.items_per_sec(),
            max_underground_gap: max_gap,
            max_bundle_lanes: None,
        }
    }

    /// Multiply throughput by Factorio 2.0/2.1 belt stack size (1..=4).
    pub fn with_stack_size(mut self, stack_size: u32) -> Self {
        self.items_per_sec *= stack_size.max(1) as f64;
        self
    }

    /// Customize maximum underground tile gap (e.g. modded long undergrounds).
    pub fn with_max_underground_gap(mut self, gap: i32) -> Self {
        self.max_underground_gap = gap.max(2);
        self
    }

    /// Maximum tile delta `|pos_out - pos_in|` between paired underground belts (`gap + 1`).
    pub fn max_underground_span(&self) -> i32 {
        self.max_underground_gap + 1
    }

    /// Number of adjacent belt lanes packed into each dense bundle.
    pub fn bundle_size(&self) -> i32 {
        let cap = self.max_bundle_lanes.unwrap_or(6).max(2);
        self.max_underground_gap.clamp(2, cap)
    }
}

/// Physical Y layout of a bundled bus:
/// - Item rows are grouped into dense bundles of `bundle_size` adjacent rows separated by
///   2-tile inter-bundle gaps (`G0`, `G1`), so vertical underground belts cross an entire
///   bundle in ONE single hop!
/// - Fluid rows sit below the item bus at pitch 3 (so pipes never cross-connect).
pub struct BusFabric {
    pub spec: BeltSpec,
    #[cfg(test)]
    pipe_span: i32,
    bundle_size: i32,
    #[cfg(test)]
    packed_fluid_rows: usize,
    item_row_y: Vec<i32>,
    fluid_row_y: Vec<i32>,
    /// Reserve manifold space by peak flow. Taps change the actual number of
    /// active pumps required at each booster station along a shared row.
    booster_heights: Vec<i32>,
    pump_capacity: f64,
    /// Inter-bundle gap pairs `(gap_top_y, gap_bot_y)` below each item bundle.
    item_bundle_gaps: Vec<(i32, i32)>,
    y_bus_end: i32,
    /// Per item row: X tiles occupied by splitters or vertical taps/feedbacks that horizontal
    /// bus belts must bypass via `underground-belt` pairs.
    row_blocked_x: Vec<BTreeMap<i32, BlockKind>>,
    #[cfg(test)]
    horizontal_pins: BTreeSet<(i32, i32)>,
    fluid_row_junctions: Vec<BTreeMap<i32, ()>>,
    item_track_x_bounds: Vec<(i32, i32)>,
    fluid_track_x_bounds: Vec<(i32, i32)>,
    fluid_transfers: Vec<BTreeMap<i32, f64>>,
    pipeline_extent: i32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum BlockKind {
    /// Splitter on this row's own bus lane (bus connects directly into splitter, no bypass needed).
    OwnSplitter,
    /// Reserved for a free route, whose interior may leave the horizontal bus row.
    FreePartition,
    /// Foreign entity (adjacent lane's splitter south half / turn belt / vertical underground)
    /// that this row's horizontal bus belt must jump underneath!
    ForeignObstacle,
}

// Meet the signed flow through a cut. A bank of pumps shares manifolds
// on both sides. Leave a gap for power after every six pump rows, with
// medium poles above and below the bank covering the other three tiles.
fn pump_count(net: f64, capacity: f64) -> i32 {
    ((net.abs() - 1e-6) / capacity).ceil().max(1.) as i32
}

fn bank_height(n: i32) -> i32 {
    n.saturating_add((n - 1) / 6)
}

impl BusFabric {
    pub fn new(
        spec: BeltSpec,
        item_tracks: &[BusTrack],
        fluid_tracks: &[BusTrack],
        packed_item_rows: usize,
        packed_fluid_rows: usize,
    ) -> Self {
        Self::with_fluid_prototypes(
            spec,
            item_tracks,
            fluid_tracks,
            packed_item_rows,
            packed_fluid_rows,
            &crate::FluidPortRegistry::default(),
        )
    }

    pub(crate) fn with_fluid_prototypes(
        spec: BeltSpec,
        item_tracks: &[BusTrack],
        fluid_tracks: &[BusTrack],
        packed_item_rows: usize,
        packed_fluid_rows: usize,
        ports: &crate::FluidPortRegistry,
    ) -> Self {
        let pump_capacity = ports.pump_capacity();
        let pipeline_extent = ports.pipeline_extent();
        // Cap bundle size at 6 so the 1-tile inter-bundle gap pitch is <= 7 tiles,
        // guaranteeing medium-electric-pole (9.0 wire reach) vertical bridges always connect!
        let bundle_size = spec.max_underground_gap.clamp(2, 6);
        let mut item_row_y = Vec::with_capacity(packed_item_rows);
        let mut item_bundle_gaps = Vec::new();

        let mut cur_y = 0i32;
        for r in 0..packed_item_rows {
            item_row_y.push(cur_y);
            cur_y += 1;
            let is_last = r + 1 == packed_item_rows;
            if !is_last && ((r as i32 + 1) % bundle_size == 0) {
                // Only insert a 1-tile landing row between full-span bundles; 0 wasted trailing rows!
                item_bundle_gaps.push((cur_y, cur_y));
                cur_y += 1;
            }
        }

        let mut booster_heights = vec![1; packed_fluid_rows];
        for ft in fluid_tracks {
            let height = &mut booster_heights[ft.physical_row];
            // The manifold itself must fit a single pipe segment. A short
            // pipe may carry an arbitrary flow without any pumps. Report
            // the actual required bank size only when a station is needed.
            let required = bank_height(pump_count(ft.rate_per_sec, pump_capacity));
            if required <= pipeline_extent {
                *height = (*height).max(required);
            }
        }
        let mut fluid_row_y = Vec::with_capacity(packed_fluid_rows);
        for (f, &height) in booster_heights.iter().enumerate() {
            fluid_row_y.push(cur_y);
            cur_y += height + i32::from(f + 1 < packed_fluid_rows);
        }

        let y_bus_end = cur_y;
        let item_track_x_bounds = item_tracks
            .iter()
            .map(|t| (if t.start_cut == 0 { 0 } else { i32::MAX }, i32::MIN))
            .collect();
        let fluid_track_x_bounds = fluid_tracks
            .iter()
            .map(|t| (if t.start_cut == 0 { 0 } else { i32::MAX }, i32::MIN))
            .collect();
        let fluid_transfers = vec![BTreeMap::new(); fluid_tracks.len()];

        Self {
            spec,
            #[cfg(test)]
            pipe_span: 10,
            bundle_size,
            #[cfg(test)]
            packed_fluid_rows,
            item_row_y,
            fluid_row_y,
            booster_heights,
            pump_capacity,
            item_bundle_gaps,
            y_bus_end,
            row_blocked_x: vec![BTreeMap::new(); packed_item_rows],
            #[cfg(test)]
            horizontal_pins: BTreeSet::new(),
            fluid_row_junctions: vec![BTreeMap::new(); packed_fluid_rows],
            item_track_x_bounds,
            fluid_track_x_bounds,
            fluid_transfers,
            pipeline_extent,
        }
    }

    pub fn with_pipeline_extent(mut self, extent: i32) -> Self {
        if extent > 0 {
            self.pipeline_extent = extent;
        }
        self
    }

    #[allow(unused_mut)]
    pub fn with_pipe_span(mut self, span: i32) -> Self {
        #[cfg(test)]
        {
            self.pipe_span = span.max(2);
        }
        #[cfg(not(test))]
        let _ = span;
        self
    }

    pub fn y_bus_end(&self) -> i32 {
        self.y_bus_end
    }

    pub fn is_bus_belt_or_pipe_row(&self, y: i32) -> bool {
        self.item_row_y.contains(&y)
            || self
                .fluid_row_y
                .iter()
                .zip(&self.booster_heights)
                .any(|(&fy, &height)| (fy..fy + height).contains(&y))
    }

    pub(crate) fn item_row_y(&self, row: usize) -> i32 {
        self.item_row_y[row]
    }

    pub(crate) fn fluid_row_y(&self, row: usize) -> i32 {
        self.fluid_row_y[row]
    }

    /// Mark `[x_left..=x_right]` on `track.physical_row` as fully routed by the unified
    /// segment pipe router so `finalize()` only lays straight inter-segment connectors & pumps.
    pub(crate) fn mark_fluid_partition_routed(
        &mut self,
        track: &BusTrack,
        x_left: i32,
        x_right: i32,
        has_west: bool,
        has_east: bool,
        signed_transfers: &[(i32, f64)],
    ) {
        let f_row = track.physical_row;
        for x in x_left..=x_right {
            self.fluid_row_junctions[f_row].insert(x, ());
        }
        let tid = track.track_id;
        if has_west {
            self.fluid_track_x_bounds[tid].0 = self.fluid_track_x_bounds[tid].0.min(x_left);
            self.fluid_track_x_bounds[tid].1 = self.fluid_track_x_bounds[tid].1.max(x_left);
        }
        if has_east {
            self.fluid_track_x_bounds[tid].0 = self.fluid_track_x_bounds[tid].0.min(x_right);
            self.fluid_track_x_bounds[tid].1 = self.fluid_track_x_bounds[tid].1.max(x_right);
        }
        for &(tx, rate) in signed_transfers {
            *self.fluid_transfers[tid].entry(tx).or_default() += rate;
        }
    }

    /// Mark `[x_left..=x_right]` on `track.physical_row` as fully routed by the partition-level
    /// PathFinder so `finalize()` only draws the straight inter-partition connectors outside it.
    pub(crate) fn mark_partition_routed(
        &mut self,
        track: &BusTrack,
        x_left: i32,
        x_right: i32,
        has_west: bool,
        has_east: bool,
    ) {
        let row = track.physical_row;
        for x in x_left..=x_right {
            let kind = if (x == x_left && has_west) || (x == x_right && has_east) {
                BlockKind::OwnSplitter
            } else {
                BlockKind::FreePartition
            };
            self.row_blocked_x[row].insert(x, kind);
        }
        let tid = track.track_id;
        if has_west {
            self.item_track_x_bounds[tid].0 = self.item_track_x_bounds[tid].0.min(x_left);
            self.item_track_x_bounds[tid].1 = self.item_track_x_bounds[tid].1.max(x_left);
        }
        if has_east {
            self.item_track_x_bounds[tid].0 = self.item_track_x_bounds[tid].0.min(x_right);
            self.item_track_x_bounds[tid].1 = self.item_track_x_bounds[tid].1.max(x_right);
        }
    }

    #[cfg(test)]
    fn is_item_row(&self, y: i32) -> bool {
        self.item_row_y.binary_search(&y).is_ok()
    }

    pub fn is_fluid_row(&self, y: i32) -> bool {
        self.fluid_row_y.contains(&y)
    }

    #[cfg(test)]
    pub(crate) fn mark_foreign_if_item_row(&mut self, y: i32, x: i32) {
        if let Ok(r) = self.item_row_y.binary_search(&y) {
            self.row_blocked_x[r]
                .entry(x)
                .or_insert(BlockKind::ForeignObstacle);
        }
    }

    /// Tap an Eastbound or Westbound item track so a Southbound belt exits at `(exit_col, y_bus_end)`.
    #[cfg(test)]
    pub(crate) fn tap_item(
        &mut self,
        grid: &mut GridBuilder,
        track: &BusTrack,
        exit_col: i32,
        return_to_same_branch: bool,
    ) -> Result<(), LayoutError> {
        let row = track.physical_row;
        let y0 = self.item_row_y[row];
        let dir = track.dir();
        let splitter_x = match dir {
            Direction::West => exit_col + 1,
            _ => exit_col - 1,
        };

        // Place splitter at `(splitter_x, y0)` occupying `y0` and `y0 + 1`.
        // Reserve priority for recycling loops and consumption before overflow.
        let tap_prio = (track.is_overflow || return_to_same_branch).then_some(if dir == Direction::West {
            "left"
        } else {
            "right"
        });
        grid.place_horiz_splitter_spec(&self.spec, splitter_x, y0, dir, tap_prio, None)?;
        self.row_blocked_x[row].insert(splitter_x, BlockKind::OwnSplitter);
        self.mark_foreign_if_item_row(y0 + 1, splitter_x);

        // South-facing turn belt at `(exit_col, y0 + 1)`.
        grid.place_belt_spec(&self.spec, exit_col, y0 + 1, Direction::South)?;
        self.mark_foreign_if_item_row(y0 + 1, exit_col);

        // Route South from `y0 + 2` down to `y_bus_end` using multi-bundle underground hops!
        self.route_vertical_south(grid, exit_col, y0 + 2)?;

        let tid = track.track_id;
        self.item_track_x_bounds[tid].0 = self.item_track_x_bounds[tid].0.min(splitter_x - 2);
        self.item_track_x_bounds[tid].1 = self.item_track_x_bounds[tid].1.max(splitter_x + 2);
        Ok(())
    }

    /// Feed a Northbound belt entering at `(fb_col, y_bus_end)` up into an Eastbound or Westbound track.
    #[cfg(test)]
    pub(crate) fn feed_item(
        &mut self,
        grid: &mut GridBuilder,
        track: &BusTrack,
        fb_col: i32,
    ) -> Result<(), LayoutError> {
        let row = track.physical_row;
        let y0 = self.item_row_y[row];
        let dir = track.dir();

        // Climb North from `y_bus_end - 1` up to `y0 + 2`!
        self.route_vertical_north(grid, fb_col, y0 + 2)?;

        let (turn_dir, splitter_x, prio) = match dir {
            Direction::West => (Direction::West, fb_col - 1, "right"),
            _ => (Direction::East, fb_col + 1, "left"),
        };
        grid.place_belt_spec(&self.spec, fb_col, y0 + 1, turn_dir)?;
        self.mark_foreign_if_item_row(y0 + 1, fb_col);
        self.mark_foreign_if_item_row(y0 + 1, fb_col);

        grid.place_horiz_splitter_spec(&self.spec, splitter_x, y0, dir, Some(prio), Some(prio))?;
        self.row_blocked_x[row].insert(splitter_x, BlockKind::OwnSplitter);
        self.mark_foreign_if_item_row(y0 + 1, splitter_x);
        // Keep the spill outlet off adjacent bus tracks, even when its tile is empty.
        let unused_x = splitter_x + dir.delta().0;
        self.mark_foreign_if_item_row(y0 + 1, unused_x);
        grid.reserve_unused_outlet(unused_x, y0 + 1);

        let tid = track.track_id;
        self.item_track_x_bounds[tid].0 = self.item_track_x_bounds[tid].0.min(splitter_x - 2);
        self.item_track_x_bounds[tid].1 = self.item_track_x_bounds[tid].1.max(splitter_x + 2);
        Ok(())
    }

    #[cfg(test)]
    fn route_vertical_south(
        &mut self,
        grid: &mut GridBuilder,
        col: i32,
        start_y: i32,
    ) -> Result<(), LayoutError> {
        self.route_vertical(grid, col, start_y..self.y_bus_end, Direction::South)
    }

    #[cfg(test)]
    fn route_vertical_north(
        &mut self,
        grid: &mut GridBuilder,
        col: i32,
        target_y: i32,
    ) -> Result<(), LayoutError> {
        self.route_vertical(grid, col, target_y..self.y_bus_end, Direction::North)
    }

    #[cfg(test)]
    fn route_vertical(
        &mut self,
        grid: &mut GridBuilder,
        col: i32,
        rows: std::ops::Range<i32>,
        dir: Direction,
    ) -> Result<(), LayoutError> {
        let route = self.plan_vertical(grid, col, rows, dir)?;
        emit_routed_nets(grid, &self.spec, std::slice::from_ref(&route))?;
        for (x, y) in route.steps.into_iter().flat_map(|step| step.placed_tiles()) {
            self.mark_foreign_if_item_row(y, x);
        }
        Ok(())
    }

    #[cfg(test)]
    fn plan_vertical(
        &self,
        grid: &GridBuilder,
        col: i32,
        rows: std::ops::Range<i32>,
        dir: Direction,
    ) -> Result<RoutedNet, LayoutError> {
        let start = if dir == Direction::North { rows.end - 1 } else { rows.start };
        route_line(
            (col, start),
            rows.len(),
            dir,
            self.spec.max_underground_span(),
            None,
            |(_, y)| match line_tile(grid, &self.spec, (col, y), dir) {
                LineTile::Free if self.is_fluid_row(y) || self.horizontal_pins.contains(&(col, y)) => {
                    LineTile::Blocked
                }
                LineTile::Free if self.is_item_row(y) => LineTile::PreferUnderground,
                state => state,
            },
        )
    }

    /// Tap or feed a fluid bus row at `f_col`, dropping vertically via `pipe-to-ground` down to `y_bus_end`.
    #[cfg(test)]
    pub(crate) fn tap_fluid(
        &mut self,
        grid: &mut GridBuilder,
        f_track: &BusTrack,
        f_col: i32,
        signed_rate: f64,
    ) -> Result<(), LayoutError> {
        let f_row = f_track.physical_row;
        let fy = self.fluid_row_y[f_row];
        let f_tid = f_track.track_id;
        self.fluid_track_x_bounds[f_tid].0 = self.fluid_track_x_bounds[f_tid].0.min(f_col - 1);
        self.fluid_track_x_bounds[f_tid].1 = self.fluid_track_x_bounds[f_tid].1.max(f_col + 1);
        *self.fluid_transfers[f_tid].entry(f_col).or_default() += signed_rate;

        grid.place_pipe(f_col, fy)?;
        self.fluid_row_junctions[f_row].insert(f_col, ());

        let mut cur_y = fy + 1;
        if f_row + 1 < self.packed_fluid_rows {
            grid.place_pipe_to_ground(f_col, cur_y, Direction::North)?;
            let target_exit = self.y_bus_end;
            while target_exit - cur_y > self.pipe_span {
                let mut mid = cur_y + (self.pipe_span - 1).max(2);
                while mid > cur_y + 1 && self.is_bus_belt_or_pipe_row(mid) {
                    mid -= 1;
                }
                if self.is_bus_belt_or_pipe_row(mid + 1) && mid > cur_y + 2 {
                    mid -= 1;
                }
                grid.place_pipe_to_ground(f_col, mid, Direction::South)?;
                grid.place_pipe_to_ground(f_col, mid + 1, Direction::North)?;
                cur_y = mid + 1;
            }
            grid.place_pipe_to_ground(f_col, target_exit, Direction::South)?;
        } else {
            // Bottom-most fluid row: plain pipes down to `y_bus_end`!
            while cur_y <= self.y_bus_end {
                if grid.is_free(f_col, cur_y) {
                    grid.place_pipe(f_col, cur_y)?;
                }
                cur_y += 1;
            }
        }
        Ok(())
    }

    /// Lay all horizontal Main Bus belts (automatically inserting horizontal `underground-belt`
    /// bypasses around any `ForeignObstacle` inside dense bundles!) and Fluid Bus pipes.
    pub(crate) fn finalize(
        &self,
        grid: &mut GridBuilder,
        item_tracks: &[BusTrack],
        fluid_tracks: &[BusTrack],
        num_branches: usize,
        x_bus_end: i32,
        x_overflow_end: i32,
        east_export_items: &std::collections::BTreeSet<String>,
        external_fluids: &[(String, f64)],
        pole_name: &str,
    ) -> Result<(Vec<BusLaneSummary>, Vec<FluidLaneSummary>), LayoutError> {
        let mut bus_item_lanes = Vec::new();

        for track in item_tracks {
            let tid = track.track_id;
            let row = track.physical_row;
            let y = self.item_row_y[row];
            let x0 = if track.start_cut == 0 {
                0
            } else {
                self.item_track_x_bounds[tid].0.min(x_bus_end).max(0)
            };
            let x1 = if track.is_overflow {
                x_overflow_end
            } else if track.end_cut >= num_branches && east_export_items.contains(&track.resource) {
                x_bus_end
            } else {
                self.item_track_x_bounds[tid].1.max(x0)
            };
            if x0 > x1 {
                continue;
            }
            let dir = if track.is_overflow && track.dir() == Direction::West {
                Direction::East
            } else {
                track.dir()
            };

            let blocked = &self.row_blocked_x[row];
            let mut belt_checkpoints = Vec::new();
            let mut record = |grid: &GridBuilder, x| {
                if let Some(entity) = grid.entity_at(x, y) {
                    belt_checkpoints.push((
                        entity.entity_number,
                        crate::topology::split_half(entity, (x, y)),
                    ));
                }
            };
            // A splitter or a pre-routed partition already owns its tiles. Connect
            // the remaining intervals without borrowing adjacent branch lanes.
            let mut left = x0;
            while left <= x1 {
                match blocked.get(&left) {
                    Some(BlockKind::OwnSplitter) => {
                        record(grid, left);
                        left += 1;
                    }
                    Some(BlockKind::FreePartition) => left += 1,
                    _ => {
                        let right = blocked.range(left..=x1).find_map(|(&x, kind)| {
                            matches!(kind, BlockKind::OwnSplitter | BlockKind::FreePartition)
                                .then_some(x)
                        }).unwrap_or(x1 + 1) - 1;
                        let first = if dir == Direction::West { right } else { left };
                        let route = route_line(
                            (first, y),
                            (right - left + 1) as usize,
                            dir,
                            self.spec.max_underground_span(),
                            None,
                            |(x, y)| match line_tile(grid, &self.spec, (x, y), dir) {
                                LineTile::Free if blocked.get(&x) == Some(&BlockKind::ForeignObstacle) => LineTile::Blocked,
                                state => state,
                            },
                        )?;
                        emit_routed_nets(grid, &self.spec, std::slice::from_ref(&route))?;
                        for (x, _) in route.steps.into_iter().flat_map(|step| step.placed_tiles()) {
                            record(grid, x);
                        }
                        left = right + 1;
                    }
                }
            }

            bus_item_lanes.push(BusLaneSummary {
                path: vec![(x0, y), (x1, y)],
                item: track.resource.clone(),
                lane_index: tid,
                physical_row: row,
                belt_checkpoints,
                direction: dir.as_u8(),
                y,
                x_start: x0,
                x_end: x1,
                rate_per_sec: track.rate_per_sec,
                is_overflow: track.is_overflow,
            });
        }

        let mut bus_fluid_lanes = Vec::new();
        let mut stations = Vec::new();
        for f_track in fluid_tracks {
            let f_tid = f_track.track_id;
            let f_row = f_track.physical_row;
            let y = self.fluid_row_y[f_row];
            let x0 = if f_track.start_cut == 0 {
                0
            } else {
                self.fluid_track_x_bounds[f_tid].0.min(x_bus_end).max(0)
            };
            let x1 = if f_track.is_overflow {
                x_overflow_end
            } else if f_track.end_cut >= num_branches {
                x_bus_end
            } else {
                self.fluid_track_x_bounds[f_tid].1.max(x0)
            };
            if x0 > x1 {
                continue;
            }
            // Crossing a tap changes the signed transfer through the next pipe segment.
            let mut net = external_fluids.iter().find(|(name, _)| name == &f_track.resource)
                .map_or(0.0, |(_, rate)| *rate);
            // An internal track begins at the east boundary of its first
            // routed partition. Its taps are already west of x0, including
            // any consumers pulling fluid backwards across this segment.
            net += self.fluid_transfers[f_tid].range(..x0).map(|(_, v)| *v).sum::<f64>();
            let mut last_pump_x = x0;
            let mut x = x0;
            while x <= x1 {
                net += self.fluid_transfers[f_tid].get(&x).copied().unwrap_or_default();
                if self.fluid_row_junctions[f_row].contains_key(&x) || !grid.is_free(x, y) {
                    x += 1;
                    continue;
                }
                let pump_dir = if net < -1e-6 { Direction::West } else { Direction::East };
                let pump_interval = (self.pipeline_extent - 140).clamp(120, 220);
                // Only insert booster pumps when the fluid pipeline span approaches Factorio's pipeline extent!
                let needs_booster = (x1 - x0) >= (self.pipeline_extent - 50).max(240);
                if needs_booster
                    && (x - last_pump_x) >= pump_interval
                    && x + 2 <= x1
                    && !self.fluid_row_junctions[f_row].contains_key(&(x + 1))
                    && grid.is_free(x + 1, y)
                {
                    let count = pump_count(net, self.pump_capacity);
                    let height = bank_height(count);
                    if height > self.pipeline_extent {
                        return Err(LayoutError::PumpBankTooTall {
                            fluid: f_track.resource.clone(), required: height, limit: self.pipeline_extent,
                        });
                    }
                    // The ends of a routed partition often already contain ordinary
                    // pipes. They can serve as the first manifold tiles. An exposed
                    // underground endpoint cannot be tapped on its side.
                    if height > self.booster_heights[f_row]
                        || (count > 1 && (
                            !grid.entity_at(x - 1, y).is_some_and(|e| e.name == "pipe")
                            || !(grid.is_free(x + 2, y)
                                || grid.entity_at(x + 2, y).is_some_and(|e| e.name == "pipe"))
                            || !(1..height).all(|dy| (x - 1..=x + 2).all(|tx| grid.is_free(tx, y + dy)))
                        ))
                    {
                        // Wait for a clear slot. A single pump would silently cap
                        // the entire pipeline. The independent extent check rejects
                        // a pipeline if no suitable station can be placed in time.
                        grid.place_pipe(x, y)?;
                        x += 1;
                        continue;
                    }
                    grid.place_pump(x, y, pump_dir)?;
                    for dy in 1..height {
                        grid.place_pipe(x - 1, y + dy)?;
                        grid.place_pipe(x + 2, y + dy)?;
                        if dy % 7 != 6 {
                            grid.place_pump(x, y + dy, pump_dir)?;
                        }
                    }
                    stations.push((x, y, height));
                    last_pump_x = x;
                    x += 2;
                    continue;
                }
                grid.place_pipe(x, y)?;
                x += 1;
            }
            bus_fluid_lanes.push(FluidLaneSummary {
                inlet_side: None,
                path: vec![(x0, y), (x1, y)],
                fluid: f_track.resource.clone(),
                physical_row: f_row,
                y,
                x_start: x0,
                x_end: x1,
                rate_per_sec: f_track.rate_per_sec,
                is_overflow: f_track.is_overflow,
            });
        }

        // A two-tile substation in a one-tile gap can occupy the next
        // pipe row or the next pump in a bank. Finish *all* fluid paths
        // before testing the full footprints of the optional poles.
        for (x, y, height) in stations {
            self.power_station(grid, pole_name, x, y, height);
        }
        Ok((bus_item_lanes, bus_fluid_lanes))
    }

    fn power_station(&self, grid: &mut GridBuilder, pole_name: &str, x: i32, y: i32, height: i32) {
        for dy in (6..height).step_by(7) {
            let _ = grid.place_pole_if_free(pole_name, x, y + dy);
        }
        let _ = grid
            .place_pole_if_free(pole_name, x, y + height)
            .or_else(|| grid.place_pole_if_free(pole_name, x, y - 1))
            .or_else(|| grid.place_pole_if_free(pole_name, x + 1, y + height));
        if height > 3 {
            let _ = grid.place_pole_if_free(pole_name, x, y - 1);
        }
        // Bridge pump pole vertically through EVERY bundle gap & fluid gap up to `y = -1`
        // so every hop is <= 8 tiles (within medium-electric-pole 9-tile wire reach)!
        for &(gy, _) in &self.item_bundle_gaps {
            if !self.is_bus_belt_or_pipe_row(gy) {
                for &dx in &[0, 1, -1, 2, -2] {
                    if grid.place_pole_if_free(pole_name, x + dx, gy).is_some() {
                        break;
                    }
                }
            }
        }
        for (fi, &fy) in self.fluid_row_y.iter().enumerate() {
            let gap_y = fy + self.booster_heights[fi];
            if fy < y && !self.is_bus_belt_or_pipe_row(gap_y) {
                let _ = grid
                    .place_pole_if_free(pole_name, x, gap_y)
                    .or_else(|| grid.place_pole_if_free(pole_name, x + 1, gap_y));
            }
        }
        let _ = grid
            .place_pole_if_free(pole_name, x, -2)
            .or_else(|| grid.place_pole_if_free(pole_name, x, -1))
            .or_else(|| grid.place_pole_if_free(pole_name, x + 1, -1));
    }

    pub fn bundle_size(&self) -> i32 {
        self.bundle_size
    }

    pub fn item_bundle_gaps(&self) -> &[(i32, i32)] {
        &self.item_bundle_gaps
    }
}
