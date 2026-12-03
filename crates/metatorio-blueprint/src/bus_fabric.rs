//! Decoupled Main Bus Fabric (`BusFabric`) with custom belt speed / underground span (`BeltSpec`)
//! and compact multi-lane bundle packing.
//!
//! Boundary contract with branch layouts (`layout.rs`):
//! - `BusFabric` owns all physical bus row Y-coordinates, bundle grouping, inter-bundle gaps,
//!   horizontal underground-belt bypasses around splitters, and vertical multi-bundle hops.
//! - Branch layouts only interact at `y_bus_end()` via `tap_item`, `feed_item`, `tap_fluid`,
//!   and `finalize`.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::bus_opt::BusTrack;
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
    pipe_span: i32,
    bundle_size: i32,
    packed_fluid_rows: usize,
    item_row_y: Vec<i32>,
    fluid_row_y: Vec<i32>,
    /// Inter-bundle gap pairs `(gap_top_y, gap_bot_y)` below each item bundle.
    item_bundle_gaps: Vec<(i32, i32)>,
    y_bus_end: i32,
    /// Per item row: X tiles occupied by splitters or vertical taps/feedbacks that horizontal
    /// bus belts must bypass via `underground-belt` pairs.
    row_blocked_x: Vec<BTreeMap<i32, BlockKind>>,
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

impl BusFabric {
    pub fn new(
        spec: BeltSpec,
        item_tracks: &[BusTrack],
        fluid_tracks: &[BusTrack],
        packed_item_rows: usize,
        packed_fluid_rows: usize,
    ) -> Self {
        Self::with_separated_rows(spec, item_tracks, fluid_tracks, packed_item_rows, packed_fluid_rows, false)
    }

    pub(crate) fn with_separated_rows(
        spec: BeltSpec,
        item_tracks: &[BusTrack],
        fluid_tracks: &[BusTrack],
        packed_item_rows: usize,
        packed_fluid_rows: usize,
        separate_rows: bool,
    ) -> Self {
        let bundle_size = if separate_rows { 1 } else { spec.bundle_size() };
        let mut item_row_y = Vec::with_capacity(packed_item_rows);
        let mut item_bundle_gaps = Vec::new();

        let mut cur_y = 0i32;
        for r in 0..packed_item_rows {
            item_row_y.push(cur_y);
            cur_y += 1;
            let end_of_bundle = ((r as i32 + 1) % bundle_size == 0) || (r + 1 == packed_item_rows);
            if end_of_bundle {
                // 2-tile inter-bundle gap `(cur_y, cur_y + 1)`
                item_bundle_gaps.push((cur_y, cur_y + 1));
                cur_y += 2;
            }
        }

        let mut fluid_row_y = Vec::with_capacity(packed_fluid_rows);
        for _ in 0..packed_fluid_rows {
            fluid_row_y.push(cur_y);
            cur_y += 3; // 3-row pitch for fluid pipes so different fluids never touch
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
            pipe_span: 10,
            bundle_size,
            packed_fluid_rows,
            item_row_y,
            fluid_row_y,
            item_bundle_gaps,
            y_bus_end,
            row_blocked_x: vec![BTreeMap::new(); packed_item_rows],
            fluid_row_junctions: vec![BTreeMap::new(); packed_fluid_rows],
            item_track_x_bounds,
            fluid_track_x_bounds,
            fluid_transfers,
            pipeline_extent: 320,
        }
    }

    pub fn with_pipeline_extent(mut self, extent: i32) -> Self {
        if extent > 0 {
            self.pipeline_extent = extent;
        }
        self
    }

    pub fn with_pipe_span(mut self, span: i32) -> Self {
        self.pipe_span = span.max(2);
        self
    }

    pub fn y_bus_end(&self) -> i32 {
        self.y_bus_end
    }

    pub fn is_bus_belt_or_pipe_row(&self, y: i32) -> bool {
        self.item_row_y.contains(&y) || self.fluid_row_y.contains(&y)
    }

    pub(crate) fn item_row_y(&self, row: usize) -> i32 {
        self.item_row_y[row]
    }

    pub(crate) fn fluid_row_ys(&self) -> &[i32] {
        &self.fluid_row_y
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

    pub fn is_fluid_row(&self, y: i32) -> bool {
        self.fluid_row_y.contains(&y)
    }

    pub(crate) fn mark_foreign_if_item_row(&mut self, y: i32, x: i32) {
        if let Ok(r) = self.item_row_y.binary_search(&y) {
            self.row_blocked_x[r]
                .entry(x)
                .or_insert(BlockKind::ForeignObstacle);
        }
    }

    /// Tap an Eastbound or Westbound item track so a Southbound belt exits at `(exit_col, y_bus_end)`.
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


    /// Zero-splitter direct 90-degree elbow termination for the FINAL consumer of an Eastbound track:
    /// turns South directly at `(exit_col, y0)` without occupying `y0 + 1` or forcing adjacent bus rows underground!
    pub(crate) fn tap_item_direct(
        &mut self,
        grid: &mut GridBuilder,
        track: &BusTrack,
        exit_col: i32,
    ) -> Result<(), LayoutError> {
        let row = track.physical_row;
        let y0 = self.item_row_y[row];
        if !grid.is_free(exit_col, y0) {
            return self.tap_item(grid, track, exit_col, false);
        }
        grid.place_belt_spec(&self.spec, exit_col, y0, Direction::South)?;
        self.row_blocked_x[row].insert(exit_col, BlockKind::OwnSplitter);
        self.route_vertical_south(grid, exit_col, y0 + 1)?;
        let tid = track.track_id;
        self.item_track_x_bounds[tid].0 = self.item_track_x_bounds[tid].0.min(exit_col);
        self.item_track_x_bounds[tid].1 = self.item_track_x_bounds[tid].1.max(exit_col);
        Ok(())
    }

    /// Zero-splitter direct 90-degree elbow launch for the FIRST producer of an Eastbound track:
    /// climbs straight into `(fb_col, y0)` and turns East without occupying `y0 + 1` or needing a 2x1 splitter!
    pub(crate) fn feed_item_direct(
        &mut self,
        grid: &mut GridBuilder,
        track: &BusTrack,
        fb_col: i32,
    ) -> Result<(), LayoutError> {
        let row = track.physical_row;
        let y0 = self.item_row_y[row];
        if !grid.is_free(fb_col, y0) {
            return self.feed_item(grid, track, fb_col);
        }
        self.route_vertical_north(grid, fb_col, y0 + 1)?;
        grid.place_belt_spec(&self.spec, fb_col, y0, track.dir())?;
        self.row_blocked_x[row].insert(fb_col, BlockKind::OwnSplitter);
        let tid = track.track_id;
        self.item_track_x_bounds[tid].0 = self.item_track_x_bounds[tid].0.min(fb_col);
        self.item_track_x_bounds[tid].1 = self.item_track_x_bounds[tid].1.max(fb_col);
        Ok(())
    }

    /// Route a Southbound vertical belt from `start_y` to `y_bus_end`, hopping cleanly over
    /// all lower item bundles and fluid rows in minimum hops allowed by `max_underground_gap`!
    fn route_vertical_south(
        &mut self,
        grid: &mut GridBuilder,
        col: i32,
        start_y: i32,
    ) -> Result<(), LayoutError> {
        let mut y = start_y;
        let max_span = self.spec.max_underground_span();
        while y < self.y_bus_end {
            // Find the next obstacle row >= y (either an item row or a fluid row)
            // Note: `start_y` itself might be an item row `y0 + 2`; if so, we place an underground input
            // at `y` (marking it foreign on that row) and jump to the first free gap row below!
            let next_obs = (y..self.y_bus_end).find(|&ry| {
                self.is_bus_belt_or_pipe_row(ry) || !grid.belt_tile_is_free(col, ry)
            });
            let Some(obs_y) = next_obs else {
                // No more bus rows below: plain South belts to `y_bus_end`!
                while y < self.y_bus_end {
                    grid.place_belt_spec(&self.spec, col, y, Direction::South)?;
                    y += 1;
                }
                break;
            };
            // Plain South belts until 1 tile before `obs_y` (or at `obs_y` if `y == obs_y`).
            while y + 1 < obs_y {
                grid.place_belt_spec(&self.spec, col, y, Direction::South)?;
                y += 1;
            }
            // Dive underground at `y` (marking foreign if `y` is on an item row).
            grid.place_underground_spec(&self.spec, col, y, Direction::South, "input")?;
            self.mark_foreign_if_item_row(y, col);
            // Pick the farthest free non-bus landing row `land_y` in `(obs_y+1..=min(y + max_span, y_bus_end - 1))`
            // whose `land_y + 1` is NOT a fluid row (otherwise the next iteration would dive directly onto the fluid row!).
            let max_land = (y + max_span).min(self.y_bus_end - 1);
            let land_y = ((obs_y + 1)..=max_land)
                .rev()
                .find(|&ry| {
                    !self.is_bus_belt_or_pipe_row(ry) && grid.belt_tile_is_free(col, ry)
                        && (ry + 1 >= self.y_bus_end || !self.is_fluid_row(ry + 1) && grid.belt_tile_is_free(col, ry + 1))
                })
                .or_else(|| {
                    ((obs_y + 1)..=max_land)
                        .rev()
                        .find(|&ry| grid.belt_tile_is_free(col, ry) && (ry + 1 == self.y_bus_end || grid.belt_tile_is_free(col, ry + 1)))
                })
                .unwrap_or(max_land);
            grid.place_underground_spec(&self.spec, col, land_y, Direction::South, "output")?;
            self.mark_foreign_if_item_row(land_y, col);
            y = land_y + 1;
        }
        Ok(())
    }

    /// Route a Northbound vertical belt from `y_bus_end - 1` up to `target_y`, hopping cleanly
    /// over all fluid rows and lower item bundles using `max_underground_gap`!
    fn route_vertical_north(
        &mut self,
        grid: &mut GridBuilder,
        col: i32,
        target_y: i32,
    ) -> Result<(), LayoutError> {
        let mut y = self.y_bus_end - 1;
        let max_span = self.spec.max_underground_span();
        while y >= target_y {
            let next_obs = (target_y..=y)
                .rev()
                .find(|&ry| self.is_bus_belt_or_pipe_row(ry) || !grid.belt_tile_is_free(col, ry));
            let Some(obs_y) = next_obs else {
                while y >= target_y {
                    grid.place_belt_spec(&self.spec, col, y, Direction::North)?;
                    y -= 1;
                }
                break;
            };
            while y > obs_y + 1 {
                grid.place_belt_spec(&self.spec, col, y, Direction::North)?;
                y -= 1;
            }
            // If `obs_y == target_y` (the target tile itself is on an item row):
            if y == target_y {
                grid.place_belt_spec(&self.spec, col, y, Direction::North)?;
                self.mark_foreign_if_item_row(y, col);
                break;
            }
            // Dive North at `y`!
            grid.place_underground_spec(&self.spec, col, y, Direction::North, "input")?;
            self.mark_foreign_if_item_row(y, col);
            let min_land = (y - max_span).max(target_y);
            let land_y = (min_land..obs_y)
                .find(|&ry| {
                    grid.belt_tile_is_free(col, ry)
                        && (ry == target_y || (!self.is_bus_belt_or_pipe_row(ry)
                            && !self.is_fluid_row(ry - 1) && grid.belt_tile_is_free(col, ry - 1)))
                })
                .or_else(|| (min_land..obs_y).find(|&ry| {
                    grid.belt_tile_is_free(col, ry) && (ry == target_y || grid.belt_tile_is_free(col, ry - 1))
                }))
                .unwrap_or(min_land);
            grid.place_underground_spec(&self.spec, col, land_y, Direction::North, "output")?;
            self.mark_foreign_if_item_row(land_y, col);
            y = land_y - 1;
        }
        Ok(())
    }

    /// Tap or feed a fluid bus row at `f_col`, dropping vertically via `pipe-to-ground` down to `y_bus_end`.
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
        let max_span = self.spec.max_underground_span();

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
            // Walk left-to-right across `x0..=x1`, jumping horizontally underground over any contiguous
            // run of `ForeignObstacle` tiles while connecting directly into `OwnSplitter` tiles!
            let mut x = x0;
            while x <= x1 {
                match blocked.get(&x) {
                    Some(BlockKind::OwnSplitter) => {
                        record(grid, x);
                        x += 1;
                        continue;
                    }
                    Some(BlockKind::FreePartition) => {
                        x += 1;
                        continue;
                    }
                    _ => {}
                }
                let is_foreign = |x| blocked.get(&x) == Some(&BlockKind::ForeignObstacle);
                if x < x1 && !is_foreign(x) && is_foreign(x + 1) && grid.belt_tile_is_free(x, y) {
                    // A landing needs a clear following tile. Otherwise two nearby
                    // crossings can leave the bus feeding into the second obstacle.
                    let last = x1.min(x + max_span);
                    let land = (x + 2..=last)
                        .take_while(|land| {
                            !matches!(
                                blocked.get(land),
                                Some(BlockKind::OwnSplitter | BlockKind::FreePartition)
                            ) && !grid.entity_at(*land, y).is_some_and(|entity| {
                                entity.name == self.spec.underground_name
                                    && crate::topology::dir(entity) == dir
                            })
                        })
                        .find(|&land| {
                            grid.belt_tile_is_free(land, y) && !is_foreign(land) && (land == x1 || !is_foreign(land + 1))
                        });
                    if let Some(land) = land {
                        let (left_io, right_io) = match dir {
                            Direction::West => ("output", "input"),
                            _ => ("input", "output"),
                        };
                        grid.place_underground_spec(&self.spec, x, y, dir, left_io)?;
                        grid.place_underground_spec(&self.spec, land, y, dir, right_io)?;
                        record(grid, x);
                        record(grid, land);
                        x = land + 1;
                        continue;
                    }
                }
                if grid.belt_tile_is_free(x, y) && !is_foreign(x) {
                    grid.place_belt_spec(&self.spec, x, y, dir)?;
                    record(grid, x);
                }
                x += 1;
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
                if (x - last_pump_x) >= pump_interval
                    && x + 2 <= x1
                    && !self.fluid_row_junctions[f_row].contains_key(&(x + 1))
                    && grid.is_free(x + 1, y)
                {
                    grid.place_pump(x, y, pump_dir)?;
                    let _ = grid.place_pole_if_free(pole_name, x, y + 1)
                        .or_else(|| grid.place_pole_if_free(pole_name, x, y - 1));
                    // Bridge pump pole vertically through EVERY bundle gap & fluid gap up to `y = -1`
                    // so every hop is <= 8 tiles (within medium-electric-pole 9-tile wire reach)!
                    for &(gy, _) in &self.item_bundle_gaps {
                        'gap_pole: for &dy in &[0, 1] {
                            for &dx in &[0, 1, -1, 2, -2] {
                                if grid.place_pole_if_free(pole_name, x + dx, gy + dy).is_some() {
                                    break 'gap_pole;
                                }
                            }
                        }
                    }
                    for &fy in &self.fluid_row_y {
                        if fy < y {
                            let _ = grid.place_pole_if_free(pole_name, x, fy + 1)
                                .or_else(|| grid.place_pole_if_free(pole_name, x + 1, fy + 1))
                                .or_else(|| grid.place_pole_if_free(pole_name, x, fy + 2));
                        }
                    }
                    let _ = grid.place_pole_if_free(pole_name, x, -1)
                        .or_else(|| grid.place_pole_if_free(pole_name, x + 1, -1));
                    last_pump_x = x;
                    x += 2;
                    continue;
                }
                grid.place_pipe(x, y)?;
                x += 1;
            }
            bus_fluid_lanes.push(FluidLaneSummary {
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

        Ok((bus_item_lanes, bus_fluid_lanes))
    }

    pub fn bundle_size(&self) -> i32 {
        self.bundle_size
    }

    pub fn item_bundle_gaps(&self) -> &[(i32, i32)] {
        &self.item_bundle_gaps
    }
}
