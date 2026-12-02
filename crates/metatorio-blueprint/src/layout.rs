//! Main Bus + Single-Sided Branch physical layout engine for Factorio 2.1.
//!
//! Supports:
//! - Interval-packed bidirectional (Eastbound + Westbound) Main Bus rows
//! - Outward-facing East export stubs for non-strict-sink overflow items & fluids
//! - Direct-drop furnaces (`recycler`, 4x2 East-facing, no `recipe`, no output inserter)
//! - Multi-output Factorio 2.1 Filter Splitter cascades (`scrap-recycling` 12 outputs, etc.)
//! - 4-way exact prototype `fluid_boxes` port routing (`oil-refinery`, `foundry`, `electromagnetic-plant`, `chemical-plant`, `assembling-machine`)
//! - 4-input solid recipes, beacon columns, and MST copper power grid

use std::collections::{BTreeMap, HashMap};

use serde::{Deserialize, Serialize};

use crate::bus_fabric::{BeltSpec, BusFabric};
use crate::bus_opt::BusTrack;
use crate::extract::BusPlan;
use crate::fluid_ports::{FluidPortDef, FluidPortRegistry, external_pipe_tile};
use crate::schema::{
    Blueprint, BlueprintEntity, Direction, INVENTORY_ASSEMBLING_MACHINE_MODULES,
    INVENTORY_BEACON_MODULES, INVENTORY_FURNACE_MODULES, Icon, Position, SignalId,
    ItemFilter, WIRE_CONNECTOR_POLE_COPPER, build_module_insert_plans,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum BeltTier {
    Yellow,
    Red,
    Blue,
    Turbo,
}

impl BeltTier {
    pub fn belt_name(self) -> &'static str {
        match self {
            Self::Yellow => "transport-belt",
            Self::Red => "fast-transport-belt",
            Self::Blue => "express-transport-belt",
            Self::Turbo => "turbo-transport-belt",
        }
    }

    pub fn underground_name(self) -> &'static str {
        match self {
            Self::Yellow => "underground-belt",
            Self::Red => "fast-underground-belt",
            Self::Blue => "express-underground-belt",
            Self::Turbo => "turbo-underground-belt",
        }
    }

    pub fn splitter_name(self) -> &'static str {
        match self {
            Self::Yellow => "splitter",
            Self::Red => "fast-splitter",
            Self::Blue => "express-splitter",
            Self::Turbo => "turbo-splitter",
        }
    }

    pub fn items_per_sec(self) -> f64 {
        match self {
            Self::Yellow => 15.0,
            Self::Red => 30.0,
            Self::Blue => 45.0,
            Self::Turbo => 60.0,
        }
    }

    pub fn max_underground_span(self) -> i32 {
        match self {
            Self::Yellow => 5,
            Self::Red => 7,
            Self::Blue => 9,
            Self::Turbo => 11,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LayoutOptions {
    pub belt_tier: BeltTier,
    /// Optional custom belt specification (overrides `belt_tier` speed & underground span).
    pub belt_spec: Option<BeltSpec>,
    pub inserter_name: String,
    pub long_inserter_name: String,
    pub pole_name: String,
    pub pole_wire_reach: f64,
    pub pole_supply_radius: i32,
    pub double_row_threshold: usize,
}

impl LayoutOptions {
    pub fn effective_belt_spec(&self) -> BeltSpec {
        self.belt_spec
            .clone()
            .unwrap_or_else(|| BeltSpec::from_tier(self.belt_tier))
    }
}

impl Default for LayoutOptions {
    fn default() -> Self {
        Self {
            belt_tier: BeltTier::Red,
            belt_spec: None,
            inserter_name: "fast-inserter".to_string(),
            long_inserter_name: "long-handed-inserter".to_string(),
            pole_name: "medium-electric-pole".to_string(),
            pole_wire_reach: 9.0,
            pole_supply_radius: 3,
            double_row_threshold: 6,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LayoutReport {
    pub label: String,
    pub total_entities: usize,
    pub total_machines: usize,
    pub total_beacons: usize,
    pub total_poles: usize,
    pub total_wires: usize,
    pub bus_item_lanes: Vec<BusLaneSummary>,
    pub bus_fluid_lanes: Vec<FluidLaneSummary>,
    pub branch_layouts: Vec<BranchLayoutSummary>,
    pub bounding_box: (i32, i32, i32, i32),
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BusLaneSummary {
    pub item: String,
    pub lane_index: usize,
    pub physical_row: usize,
    pub direction: u8,
    pub y: i32,
    pub x_start: i32,
    pub x_end: i32,
    pub rate_per_sec: f64,
    pub is_overflow: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FluidLaneSummary {
    pub fluid: String,
    pub physical_row: usize,
    pub y: i32,
    pub x_start: i32,
    pub x_end: i32,
    pub rate_per_sec: f64,
    pub is_overflow: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BranchLayoutSummary {
    pub recipe: String,
    pub machine: String,
    pub machine_count: usize,
    pub exact_machines: f64,
    pub beacon_count: usize,
    pub x_start: i32,
    pub x_end: i32,
    pub is_double_row: bool,
}

#[derive(Debug)]
pub enum LayoutError {
    TileCollision {
        tile: (i32, i32),
        existing_entity: u32,
        new_entity_name: String,
    },
}

impl std::fmt::Display for LayoutError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::TileCollision {
                tile,
                existing_entity,
                new_entity_name,
            } => write!(
                f,
                "tile collision at ({}, {}) between existing entity #{existing_entity} and new `{new_entity_name}`",
                tile.0, tile.1
            ),
        }
    }
}

impl std::error::Error for LayoutError {}

pub(crate) struct GridBuilder {
    next_id: u32,
    entities: Vec<BlueprintEntity>,
    occupied: HashMap<(i32, i32), u32>,
    poles: Vec<(u32, i32, i32)>,
}

impl GridBuilder {
    fn new() -> Self {
        Self {
            next_id: 1,
            entities: Vec::new(),
            occupied: HashMap::new(),
            poles: Vec::new(),
        }
    }

    pub(crate) fn is_free(&self, tx: i32, ty: i32) -> bool {
        !self.occupied.contains_key(&(tx, ty))
    }

    fn place_rect(
        &mut self,
        name: &str,
        tx: i32,
        ty: i32,
        w: i32,
        h: i32,
        direction: Option<Direction>,
        configure: impl FnOnce(&mut BlueprintEntity),
    ) -> Result<u32, LayoutError> {
        for dx in 0..w {
            for dy in 0..h {
                let tile = (tx + dx, ty + dy);
                if let Some(&existing) = self.occupied.get(&tile) {
                    return Err(LayoutError::TileCollision {
                        tile,
                        existing_entity: existing,
                        new_entity_name: name.to_string(),
                    });
                }
            }
        }
        let id = self.next_id;
        self.next_id += 1;
        for dx in 0..w {
            for dy in 0..h {
                self.occupied.insert((tx + dx, ty + dy), id);
            }
        }
        let mut entity = BlueprintEntity {
            entity_number: id,
            name: name.to_string(),
            position: Position {
                x: tx as f64 + w as f64 / 2.0,
                y: ty as f64 + h as f64 / 2.0,
            },
            direction: direction.map(Direction::as_u8),
            quality: None,
            recipe: None,
            recipe_quality: None,
            io_type: None,
            input_priority: None,
            output_priority: None,
            filter: None,
            use_filters: None,
            filters: Vec::new(),
            items: Vec::new(),
        };
        configure(&mut entity);
        self.entities.push(entity);
        Ok(id)
    }

    pub(crate) fn place_belt_spec(&mut self, spec: &BeltSpec, tx: i32, ty: i32, dir: Direction) -> Result<u32, LayoutError> {
        self.place_rect(&spec.belt_name, tx, ty, 1, 1, Some(dir), |_| {})
    }

    pub(crate) fn place_underground_spec(
        &mut self,
        spec: &BeltSpec,
        tx: i32,
        ty: i32,
        dir: Direction,
        io_type: &str,
    ) -> Result<u32, LayoutError> {
        let io = io_type.to_string();
        self.place_rect(&spec.underground_name, tx, ty, 1, 1, Some(dir), |e| {
            e.io_type = Some(io);
        })
    }

    pub(crate) fn place_horiz_splitter_spec(
        &mut self,
        spec: &BeltSpec,
        tx: i32,
        ty: i32,
        dir: Direction,
        output_priority: Option<&str>,
        filter: Option<SignalId>,
    ) -> Result<u32, LayoutError> {
        let prio = output_priority.map(str::to_string);
        self.place_rect(&spec.splitter_name, tx, ty, 1, 2, Some(dir), |e| {
            e.output_priority = prio;
            e.filter = filter;
        })
    }

    fn place_belt(&mut self, tier: BeltTier, tx: i32, ty: i32, dir: Direction) -> Result<u32, LayoutError> {
        self.place_rect(tier.belt_name(), tx, ty, 1, 1, Some(dir), |_| {})
    }

    fn place_underground(
        &mut self,
        tier: BeltTier,
        tx: i32,
        ty: i32,
        dir: Direction,
        io_type: &str,
    ) -> Result<u32, LayoutError> {
        let io = io_type.to_string();
        self.place_rect(tier.underground_name(), tx, ty, 1, 1, Some(dir), |e| {
            e.io_type = Some(io);
        })
    }

    fn place_horiz_splitter(
        &mut self,
        tier: BeltTier,
        tx: i32,
        ty: i32,
        dir: Direction,
        output_priority: Option<&str>,
        filter: Option<SignalId>,
    ) -> Result<u32, LayoutError> {
        let prio = output_priority.map(str::to_string);
        self.place_rect(tier.splitter_name(), tx, ty, 1, 2, Some(dir), |e| {
            e.output_priority = prio;
            e.filter = filter;
        })
    }

    fn place_north_splitter(&mut self, tier: BeltTier, tx: i32, ty: i32) -> Result<u32, LayoutError> {
        self.place_rect(tier.splitter_name(), tx, ty, 2, 1, Some(Direction::North), |_| {})
    }

    fn place_inserter(&mut self, name: &str, tx: i32, ty: i32, dir: Direction) -> Result<u32, LayoutError> {
        self.place_rect(name, tx, ty, 1, 1, Some(dir), |_| {})
    }

    fn place_filtered_inserter(
        &mut self,
        name: &str,
        tx: i32,
        ty: i32,
        dir: Direction,
        filter_item: &str,
    ) -> Result<u32, LayoutError> {
        let base = filter_item.split('@').next().unwrap_or(filter_item).to_string();
        self.place_rect(name, tx, ty, 1, 1, Some(dir), |e| {
            e.use_filters = Some(true);
            e.filters = vec![ItemFilter {
                index: 1,
                name: base,
                quality: None,
            }];
        })
    }

    pub(crate) fn place_pipe(&mut self, tx: i32, ty: i32) -> Result<u32, LayoutError> {
        self.place_rect("pipe", tx, ty, 1, 1, None, |_| {})
    }

    pub(crate) fn place_pipe_to_ground(&mut self, tx: i32, ty: i32, dir: Direction) -> Result<u32, LayoutError> {
        self.place_rect("pipe-to-ground", tx, ty, 1, 1, Some(dir), |_| {})
    }

    pub(crate) fn place_pump(&mut self, tx: i32, ty: i32, dir: Direction) -> Result<u32, LayoutError> {
        let (w, h) = match dir {
            Direction::East | Direction::West => (2, 1),
            Direction::North | Direction::South => (1, 2),
        };
        self.place_rect("pump", tx, ty, w, h, Some(dir), |_| {})
    }

    fn place_pole(&mut self, name: &str, tx: i32, ty: i32) -> Result<u32, LayoutError> {
        let id = self.place_rect(name, tx, ty, 1, 1, None, |_| {})?;
        self.poles.push((id, tx, ty));
        Ok(id)
    }

    pub(crate) fn place_pole_if_free(&mut self, name: &str, tx: i32, ty: i32) -> Option<u32> {
        if self.is_free(tx, ty) {
            self.place_pole(name, tx, ty).ok()
        } else {
            None
        }
    }
}


fn parse_item_signal(item_key: &str) -> SignalId {
    let mut parts = item_key.splitn(2, '@');
    let name = parts.next().unwrap_or(item_key).to_string();
    let quality = parts.next().map(str::to_string);
    SignalId {
        signal_type: Some("item".to_string()),
        name,
        quality,
    }
}

pub fn generate_main_bus_blueprint(
    plan: &BusPlan,
    fluid_ports: &FluidPortRegistry,
    options: &LayoutOptions,
) -> Result<(Blueprint, LayoutReport), LayoutError> {
    let mut grid = GridBuilder::new();
    let tier = options.belt_tier;
    let belt_spec = options.effective_belt_spec();

    let packed_item_rows = plan.bus_opt.packed_item_rows;
    let packed_fluid_rows = plan.bus_opt.packed_fluid_rows;
    let mut bus = BusFabric::new(
        belt_spec.clone(),
        &plan.bus_opt.item_tracks,
        &plan.bus_opt.fluid_tracks,
        packed_item_rows,
        packed_fluid_rows,
    );
    let y_bus_end = bus.y_bus_end();

    let mut item_tracks_by_name: BTreeMap<String, Vec<usize>> = BTreeMap::new();
    for (idx, t) in plan.bus_opt.item_tracks.iter().enumerate() {
        item_tracks_by_name
            .entry(t.resource.clone())
            .or_default()
            .push(idx);
    }
    let ext_item_set: std::collections::BTreeSet<&str> =
        plan.external_items.iter().map(|(k, _)| k.as_str()).collect();
    let mut item_producer_branches: BTreeMap<&str, Vec<usize>> = BTreeMap::new();
    for b in &plan.branches {
        for (k, _) in &b.item_outputs {
            item_producer_branches.entry(k.as_str()).or_default().push(b.index);
        }
    }
    let mut fluid_track_by_name: BTreeMap<String, usize> = BTreeMap::new();
    for (idx, t) in plan.bus_opt.fluid_tracks.iter().enumerate() {
        fluid_track_by_name.insert(t.resource.clone(), idx);
    }



    let mut tap_rr: BTreeMap<String, usize> = BTreeMap::new();
    let mut fb_rr: BTreeMap<String, usize> = BTreeMap::new();

    let mut cursor_x: i32 = 4;
    let routing_height: i32 = 12;
    let y_branch_top = y_bus_end + routing_height;

    let mut branch_summaries: Vec<BranchLayoutSummary> = Vec::new();
    let mut total_machines = 0usize;
    let mut total_beacons = 0usize;

    for branch in &plan.branches {
        let (mw, mh) = branch.footprint;
        let is_direct_drop = branch.is_direct_drop;
        let has_beacon = branch.beacon.is_some();
        let west_inputs_count = branch.item_inputs.len().min(2);
        let east_inputs_count = branch.item_inputs.len().saturating_sub(2).min(2);

        let lane_share_west = has_beacon && west_inputs_count >= 2;
        let west_belt_count = if lane_share_west {
            1
        } else {
            west_inputs_count.max(1)
        };
        let has_fluids = !branch.fluid_inputs.is_empty() || !branch.fluid_outputs.is_empty();
        let has_west_beacon = has_beacon;
        let has_east_beacon = has_beacon && east_inputs_count == 0 && !has_fluids && !is_direct_drop;

        // Generalized Double-Row Symmetric Branch ("双侧输入，中间反向输出"):
        // Applies to ANY machine type (assembling-machine, recycler, electric-furnace, etc.)
        // when machine_count >= double_row_threshold, no fluids, no beacons, <= 2 inputs, >= 1 output!
        // Inspect fluid ports first so rotation-only double-row works cleanly on North/South fluid buildings too!
        let proto_in_ports_dr = fluid_ports.input_ports(&branch.machine);
        let proto_out_ports_dr = fluid_ports.output_ports(&branch.machine);
        let dr_fluid_bindings: Vec<(&str, Option<&FluidPortDef>)> = branch
            .fluid_inputs
            .iter()
            .enumerate()
            .map(|(i, (name, _))| (name.as_str(), proto_in_ports_dr.get(i).copied()))
            .chain(
                branch
                    .fluid_outputs
                    .iter()
                    .enumerate()
                    .map(|(i, (name, _))| (name.as_str(), proto_out_ports_dr.get(i).copied())),
            )
            .collect();
        let dr_ns_only = dr_fluid_bindings.iter().all(|(_, p)| {
            p.is_some_and(|pd| matches!(pd.direction, Direction::North | Direction::South))
        });
        let dr_north_cnt = dr_fluid_bindings.iter().filter(|(_, p)| p.is_some_and(|pd| pd.direction == Direction::North)).count() as i32;
        let dr_south_cnt = dr_fluid_bindings.iter().filter(|(_, p)| p.is_some_and(|pd| pd.direction == Direction::South)).count() as i32;

        let is_spoil_buffer = branch.is_spoil_buffer;
        let use_double_row = !is_spoil_buffer && branch.machine_count >= options.double_row_threshold
            && !has_beacon
            && branch.item_inputs.len() <= 2
            && !branch.item_outputs.is_empty()
            && (!has_fluids || (dr_ns_only && dr_fluid_bindings.len() <= 2));

        if use_double_row {
            let n_machines = branch.machine_count;
            let left_n = (n_machines + 1) / 2;
            let right_n = n_machines / 2;
            let dr_gap = if dr_north_cnt > 0 && dr_south_cnt > 0 { dr_north_cnt + dr_south_cnt + 1 } else { (dr_north_cnt + dr_south_cnt).max(1) };
            let machine_pitch = mh + dr_gap;
            let y_branch_bottom = y_branch_top + (left_n as i32) * machine_pitch;

            let dr_fluid_w = if has_fluids { (dr_fluid_bindings.len() as i32) * 2 + 2 } else { 0 };
            let left_tap_margin = if west_inputs_count >= 2 { 5 } else { 3 };
            let x_branch_start = cursor_x;
            let x_dr_west_fluid = x_branch_start + left_tap_margin;
            let x_left_m = x_dr_west_fluid + dr_fluid_w + (west_belt_count as i32) + 1;
            let x_west_ins = x_left_m - 1;
            let x_west_near = x_left_m - 2;
            let x_west_far = x_left_m - 3;

            let (x_left_out_ins, x_center_out, x_right_out_ins, x_right_m) = if is_direct_drop {
                // Direct-drop recycler: Left faces East, Right faces West, both drop straight onto shared center belt!
                (x_left_m + mw, x_left_m + mw, x_left_m + mw, x_left_m + mw + 1)
            } else {
                let loi = x_left_m + mw;
                let co = loi + 1;
                let roi = co + 1;
                let rm = roi + 1;
                (loi, co, roi, rm)
            };

            let x_east_ins = x_right_m + mw;
            let x_east_near = x_east_ins + 1;
            let x_east_far = x_east_ins + 2;

            let num_item_outs = branch.item_outputs.len();
            let cascade_start_x = if west_inputs_count >= 2 {
                x_east_far + 6
            } else {
                x_east_near + 4
            };
            let x_dr_east_fluid = if west_inputs_count >= 2 { x_east_far + 2 } else { x_east_near + 2 };
            let right_end = if num_item_outs >= 2 {
                cascade_start_x + (num_item_outs as i32) * 5 + 5
            } else if has_fluids {
                x_dr_east_fluid + dr_fluid_w + 2
            } else if west_inputs_count >= 2 {
                x_east_far + 6
            } else {
                x_east_near + 4
            };

            let inv_id = if branch.machine.contains("furnace") || is_direct_drop {
                INVENTORY_FURNACE_MODULES
            } else {
                INVENTORY_ASSEMBLING_MACHINE_MODULES
            };
            let machine_items = build_module_insert_plans(&branch.machine_modules, inv_id);
            let recipe_opt = if is_direct_drop { None } else { Some(branch.recipe.clone()) };
            let recipe_quality = if is_direct_drop || branch.recipe_quality.is_empty() || branch.recipe_quality == "normal" {
                None
            } else {
                Some(branch.recipe_quality.clone())
            };
            let machine_quality = if branch.machine_quality.is_empty() || branch.machine_quality == "normal" {
                None
            } else {
                Some(branch.machine_quality.clone())
            };

            // Place Left column machines + West inputs + Left center output inserter.
            for m_idx in 0..left_n {
                let my = y_branch_top + (m_idx as i32) * machine_pitch;
                let r_opt = recipe_opt.clone();
                let rq = recipe_quality.clone();
                let mq = machine_quality.clone();
                let items = machine_items.clone();
                grid.place_rect(
                    &branch.machine,
                    x_left_m,
                    my,
                    mw,
                    mh,
                    if is_direct_drop { Some(Direction::East) } else if has_fluids { Some(Direction::North) } else { None },
                    |e| {
                        e.recipe = r_opt;
                        e.recipe_quality = rq;
                        e.quality = mq;
                        e.items = items;
                    },
                )?;
                total_machines += 1;

                if !branch.item_inputs.is_empty() {
                    grid.place_inserter(&options.inserter_name, x_west_ins, my, Direction::West)?;
                    if west_inputs_count >= 2 {
                        grid.place_inserter(&options.long_inserter_name, x_west_ins, my + 1, Direction::West)?;
                    }
                }
                if !is_direct_drop {
                    grid.place_inserter(&options.inserter_name, x_left_out_ins, my, Direction::West)?;
                }
            }

            // Place Right column machines (mirrored!) + East inputs + Right center output inserter.
            for m_idx in 0..right_n {
                let my = y_branch_top + (m_idx as i32) * machine_pitch;
                let r_opt = recipe_opt.clone();
                let rq = recipe_quality.clone();
                let mq = machine_quality.clone();
                let items = machine_items.clone();
                grid.place_rect(
                    &branch.machine,
                    x_right_m,
                    my,
                    mw,
                    mh,
                    if is_direct_drop { Some(Direction::West) } else if has_fluids { Some(Direction::North) } else { None },
                    |e| {
                        e.recipe = r_opt;
                        e.recipe_quality = rq;
                        e.quality = mq;
                        e.items = items;
                    },
                )?;
                total_machines += 1;

                if !branch.item_inputs.is_empty() {
                    grid.place_inserter(&options.inserter_name, x_east_ins, my, Direction::East)?;
                    if west_inputs_count >= 2 {
                        grid.place_inserter(&options.long_inserter_name, x_east_ins, my + 1, Direction::East)?;
                    }
                }
                if !is_direct_drop {
                    grid.place_inserter(&options.inserter_name, x_right_out_ins, my, Direction::East)?;
                }
            }

            // Place outer input belts (West & East going South) + shared center output belt (going North)!
            if !branch.item_inputs.is_empty() {
                for y in y_branch_top..y_branch_bottom {
                    grid.place_belt(tier, x_west_near, y, Direction::South)?;
                    grid.place_belt(tier, x_east_near, y, Direction::South)?;
                }
                if west_inputs_count >= 2 {
                    for y in y_branch_top..y_branch_bottom {
                        grid.place_belt(tier, x_west_far, y, Direction::South)?;
                        grid.place_belt(tier, x_east_far, y, Direction::South)?;
                    }
                }
            }
            for y in y_branch_top..y_branch_bottom {
                grid.place_belt(tier, x_center_out, y, Direction::North)?;
            }



            let y_sort = y_bus_end + 5; // Filter splitter cascade rows `y_sort` & `y_sort + 1` if multi-output

            // Route West Input 0 -> `x_west_near` & East Input 0 -> `x_east_near`!
            if let Some((item0, _)) = branch.item_inputs.first() {
                // West side tap
                let tid_w = pick_track_for_consumer(&item_tracks_by_name, &plan.bus_opt.item_tracks, &ext_item_set, &item_producer_branches, &mut tap_rr, item0, branch.index);
                let track_w = &plan.bus_opt.item_tracks[tid_w];
                let exit_x = x_west_near;
                bus.tap_item(&mut grid, track_w, exit_x)?;
                for y in y_bus_end..y_branch_top {
                    grid.place_belt(tier, exit_x, y, Direction::South)?;
                }

                // East side tap (jumps cleanly underneath `y_sort..=y_sort+1` if multi-output cascade crosses!)
                let tid_e = pick_track_for_consumer(&item_tracks_by_name, &plan.bus_opt.item_tracks, &ext_item_set, &item_producer_branches, &mut tap_rr, item0, branch.index);
                let track_e = &plan.bus_opt.item_tracks[tid_e];
                let exit_xe = x_east_near;
                bus.tap_item(&mut grid, track_e, exit_xe)?;
                if num_item_outs >= 2 {
                    for y in y_bus_end..(y_sort - 1) {
                        grid.place_belt(tier, exit_xe, y, Direction::South)?;
                    }
                    grid.place_underground(tier, exit_xe, y_sort - 1, Direction::South, "input")?;
                    grid.place_underground(tier, exit_xe, y_sort + 2, Direction::South, "output")?;
                    for y in (y_sort + 3)..y_branch_top {
                        grid.place_belt(tier, exit_xe, y, Direction::South)?;
                    }
                } else {
                    for y in y_bus_end..y_branch_top {
                        grid.place_belt(tier, exit_xe, y, Direction::South)?;
                    }
                }
            }

            // Route West Input 1 -> `x_west_far` & East Input 1 -> `x_east_far`!
            if let Some((item1, _)) = branch.item_inputs.get(1) {
                // West side tap
                let tid_w = pick_track_for_consumer(&item_tracks_by_name, &plan.bus_opt.item_tracks, &ext_item_set, &item_producer_branches, &mut tap_rr, item1, branch.index);
                let track_w = &plan.bus_opt.item_tracks[tid_w];
                let exit_x = x_branch_start + 1;
                bus.tap_item(&mut grid, track_w, exit_x)?;
                let turn_y = y_bus_end + 2;
                for y in y_bus_end..turn_y {
                    grid.place_belt(tier, exit_x, y, Direction::South)?;
                }
                for x in exit_x..x_west_far {
                    grid.place_belt(tier, x, turn_y, Direction::East)?;
                }
                for y in turn_y..y_branch_top {
                    grid.place_belt(tier, x_west_far, y, Direction::South)?;
                }

                // East side tap
                let tid_e = pick_track_for_consumer(&item_tracks_by_name, &plan.bus_opt.item_tracks, &ext_item_set, &item_producer_branches, &mut tap_rr, item1, branch.index);
                let track_e = &plan.bus_opt.item_tracks[tid_e];
                let desired_e = x_east_far + 3;
                let exit_xe = desired_e;
                bus.tap_item(&mut grid, track_e, exit_xe)?;
                for y in y_bus_end..turn_y {
                    grid.place_belt(tier, exit_xe, y, Direction::South)?;
                }
                for x in (x_east_far + 1..=exit_xe).rev() {
                    grid.place_belt(tier, x, turn_y, Direction::West)?;
                }
                if num_item_outs >= 2 {
                    for y in turn_y..(y_sort - 1) {
                        grid.place_belt(tier, x_east_far, y, Direction::South)?;
                    }
                    grid.place_underground(tier, x_east_far, y_sort - 1, Direction::South, "input")?;
                    grid.place_underground(tier, x_east_far, y_sort + 2, Direction::South, "output")?;
                    for y in (y_sort + 3)..y_branch_top {
                        grid.place_belt(tier, x_east_far, y, Direction::South)?;
                    }
                } else {
                    for y in turn_y..y_branch_top {
                        grid.place_belt(tier, x_east_far, y, Direction::South)?;
                    }
                }
            }

            // Route shared center output (`x_center_out`) North into Main Bus (single or Filter Splitter Cascade)!
            if num_item_outs == 1 {
                let (out_item, _) = &branch.item_outputs[0];
                let tid = pick_track(&item_tracks_by_name, &mut fb_rr, out_item);
                let track = &plan.bus_opt.item_tracks[tid];
                for y in y_bus_end..y_branch_top {
                    grid.place_belt(tier, x_center_out, y, Direction::North)?;
                }
                bus.feed_item(&mut grid, track, x_center_out)?;
            } else {
                for y in (y_sort + 2)..y_branch_top {
                    grid.place_belt(tier, x_center_out, y, Direction::North)?;
                }
                // Run East along `y_sort + 1` across `x_east_near` (which passes underneath!) to `cascade_start_x`!
                for x in x_center_out..cascade_start_x {
                    grid.place_belt(tier, x, y_sort + 1, Direction::East)?;
                }
                let mut cur_x = cascade_start_x;
                for (out_idx, (out_item, _)) in branch.item_outputs.iter().enumerate() {
                    let all_tids = &item_tracks_by_name[out_item];
                    let east_tid = all_tids.iter().copied().find(|&t| plan.bus_opt.item_tracks[t].direction == Direction::East.as_u8());
                    let west_tid = all_tids.iter().copied().find(|&t| plan.bus_opt.item_tracks[t].direction == Direction::West.as_u8());

                    let fb_col = if out_idx + 1 < num_item_outs {
                        let sig = parse_item_signal(out_item);
                        grid.place_horiz_splitter(tier, cur_x, y_sort, Direction::East, Some("left"), Some(sig))?;
                        for step in 1..=4 {
                            grid.place_belt(tier, cur_x + step, y_sort + 1, Direction::East)?;
                        }
                        let col = cur_x + 1;
                        cur_x += 5;
                        col
                    } else {
                        let col = cur_x;
                        grid.place_belt(tier, col, y_sort + 1, Direction::North)?;
                        col
                    };

                    if let (Some(etid), Some(wtid)) = (east_tid, west_tid) {
                        // Bidirectional T-split inside the 5-tile cascade pitch (`fb_col` -> West track, `fb_col + 1` -> East track)!
                        let split_y = y_bus_end + 2;
                        for y in (split_y + 1)..=y_sort {
                            grid.place_belt(tier, fb_col, y, Direction::North)?;
                        }
                        // If Eastbound track has real downstream consumers (like `battery` -> `supercapacitor`),
                        // use balanced 50/50 split; if Eastbound is purely overflow (like `stone`/`ice`), prioritize
                        // Westbound consumers (`left`) so overflow never steals from consumers!
                        let east_has_consumer = plan.branches.iter().any(|b| {
                            b.index > branch.index && b.item_inputs.iter().any(|(k, _)| k == out_item)
                        });
                        let split_prio = if east_has_consumer { None } else { Some("left".to_string()) };
                        grid.place_rect(tier.splitter_name(), fb_col, split_y, 2, 1, Some(Direction::North), |e| {
                            e.output_priority = split_prio;
                        })?;
                        for y in y_bus_end..split_y {
                            grid.place_belt(tier, fb_col, y, Direction::North)?;
                            grid.place_belt(tier, fb_col + 1, y, Direction::North)?;
                        }
                        bus.feed_item(&mut grid, &plan.bus_opt.item_tracks[wtid], fb_col)?;
                        bus.feed_item(&mut grid, &plan.bus_opt.item_tracks[etid], fb_col + 1)?;
                    } else {
                        let tid = east_tid.or(west_tid).unwrap_or_else(|| pick_track(&item_tracks_by_name, &mut fb_rr, out_item));
                        let track = &plan.bus_opt.item_tracks[tid];
                        for y in y_bus_end..=y_sort {
                            grid.place_belt(tier, fb_col, y, Direction::North)?;
                        }
                        bus.feed_item(&mut grid, track, fb_col)?;
                    }
                }
            }

            // Route rotation-only outer fluid manifolds (West manifold -> Left column, East manifold -> Right column)!
            if has_fluids {
                for (b_idx, (fluid_name, port_opt)) in dr_fluid_bindings.iter().enumerate() {
                    if let Some(&f_tid) = fluid_track_by_name.get(*fluid_name) {
                        let f_track = &plan.bus_opt.fluid_tracks[f_tid];
                        let stagger = b_idx as i32;

                        let sides: [(i32, i32, usize, bool); 2] = [
                            (x_dr_west_fluid + (b_idx as i32) * 2, x_left_m, left_n, true),
                            (x_dr_east_fluid + (b_idx as i32) * 2, x_right_m, right_n, false),
                        ];
                        for (f_col, xm, count_side, is_west_side) in sides {
                            bus.tap_fluid(&mut grid, f_track, f_col)?;
                            let manifold_bottom = y_branch_bottom + dr_south_cnt;
                            let mut y = y_bus_end + 1;
                            while y < manifold_bottom {
                                if !grid.is_free(f_col, y) {
                                    y += 1;
                                    continue;
                                }
                                if y + 2 < manifold_bottom && !grid.is_free(f_col, y + 1) && grid.is_free(f_col, y + 2) {
                                    grid.place_pipe_to_ground(f_col, y, Direction::North)?;
                                    grid.place_pipe_to_ground(f_col, y + 2, Direction::South)?;
                                    y += 3;
                                    continue;
                                }
                                grid.place_pipe(f_col, y)?;
                                y += 1;
                            }

                            if let Some(port) = port_opt {
                                for m_idx in 0..count_side {
                                    let my = y_branch_top + (m_idx as i32) * machine_pitch;
                                    let ((port_x, base_y), out_dir) =
                                        external_pipe_tile(xm, my, mw, mh, Direction::North, port);
                                    let step_y = if out_dir == Direction::North { -1 } else { 1 };
                                    for st in 0..stagger {
                                        let py = base_y + st * step_y;
                                        if grid.is_free(port_x, py) {
                                            grid.place_pipe(port_x, py)?;
                                        }
                                    }
                                    let spur_y = base_y + stagger * step_y;
                                    // Perpendicular North/South port: place a plain `pipe` elbow at `(port_x, spur_y)`
                                    // so it connects vertically to the machine port AND horizontally to the adjacent pipe-to-ground!
                                    if grid.is_free(port_x, spur_y) {
                                        grid.place_pipe(port_x, spur_y)?;
                                    }
                                    if is_west_side {
                                        let start_x = f_col + 1;
                                        let elbow_adj = port_x - 1;
                                        if start_x == elbow_adj && grid.is_free(elbow_adj, spur_y) {
                                            grid.place_pipe(elbow_adj, spur_y)?;
                                        } else if start_x < elbow_adj
                                            && (elbow_adj - start_x) <= 10
                                            && grid.is_free(start_x, spur_y)
                                            && grid.is_free(elbow_adj, spur_y)
                                        {
                                            grid.place_pipe_to_ground(start_x, spur_y, Direction::West)?;
                                            grid.place_pipe_to_ground(elbow_adj, spur_y, Direction::East)?;
                                        }
                                    } else {
                                        let dive_x = f_col - 1;
                                        let elbow_adj = port_x + 1;
                                        if dive_x == elbow_adj && grid.is_free(elbow_adj, spur_y) {
                                            grid.place_pipe(elbow_adj, spur_y)?;
                                        } else if dive_x > elbow_adj
                                            && (dive_x - elbow_adj) <= 10
                                            && grid.is_free(dive_x, spur_y)
                                            && grid.is_free(elbow_adj, spur_y)
                                        {
                                            grid.place_pipe_to_ground(dive_x, spur_y, Direction::East)?;
                                            grid.place_pipe_to_ground(elbow_adj, spur_y, Direction::West)?;
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
            }

            // Place electric poles for Double-Row branch (West spine, Center spine, East spine, connected to bus backbone!).
            let bridge_x = x_branch_start - 1;
            grid.place_pole_if_free(&options.pole_name, bridge_x, -1);
            for &(gap_y, _) in bus.item_bundle_gaps() {
                let _ = grid.place_pole_if_free(&options.pole_name, bridge_x, gap_y)
                    .or_else(|| grid.place_pole_if_free(&options.pole_name, bridge_x, gap_y + 1));
            }
            let mut py = -1;
            while py + 6 < y_branch_top {
                py += 6;
                let safe_y = if py < y_bus_end {
                    (py..y_bus_end).find(|&ry| !bus.is_bus_belt_or_pipe_row(ry)).unwrap_or(y_bus_end)
                } else {
                    py
                };
                let _ = grid.place_pole_if_free(&options.pole_name, bridge_x, safe_y)
                    .or_else(|| {
                        if !bus.is_bus_belt_or_pipe_row(safe_y + 1) {
                            grid.place_pole_if_free(&options.pole_name, bridge_x, safe_y + 1)
                        } else {
                            grid.place_pole_if_free(&options.pole_name, bridge_x + 1, safe_y)
                        }
                    });
            }
            let _ = grid.place_pole_if_free(&options.pole_name, bridge_x, y_branch_top - 1)
                .or_else(|| grid.place_pole_if_free(&options.pole_name, bridge_x, y_branch_top - 2));
            let mut hx = bridge_x;
            while hx + 5 < x_east_ins {
                hx += 5;
                let _ = grid.place_pole_if_free(&options.pole_name, hx, y_branch_top - 1)
                    .or_else(|| grid.place_pole_if_free(&options.pole_name, hx + 1, y_branch_top - 1))
                    .or_else(|| grid.place_pole_if_free(&options.pole_name, hx, y_branch_top - 2));
            }
            grid.place_pole_if_free(&options.pole_name, x_west_ins, y_branch_top - 1);
            grid.place_pole_if_free(&options.pole_name, x_east_ins, y_branch_top - 1);
            if !is_direct_drop {
                grid.place_pole_if_free(&options.pole_name, x_left_out_ins, y_branch_top - 1);
                grid.place_pole_if_free(&options.pole_name, x_right_out_ins, y_branch_top - 1);
            }
            for m_idx in 0..left_n {
                let my = y_branch_top + (m_idx as i32) * machine_pitch;
                let pole_y = if has_fluids { my + mh - 1 } else { my + mh };
                grid.place_pole_if_free(&options.pole_name, x_west_ins, pole_y);
                grid.place_pole_if_free(&options.pole_name, x_east_ins, pole_y);
                if is_direct_drop {
                    grid.place_pole_if_free(&options.pole_name, x_left_m + mw - 1, pole_y);
                    grid.place_pole_if_free(&options.pole_name, x_right_m, pole_y);
                } else {
                    grid.place_pole_if_free(&options.pole_name, x_left_out_ins, pole_y);
                    grid.place_pole_if_free(&options.pole_name, x_right_out_ins, pole_y);
                }
            }

            branch_summaries.push(BranchLayoutSummary {
                recipe: branch.recipe.clone(),
                machine: branch.machine.clone(),
                machine_count: n_machines,
                exact_machines: branch.exact_machines,
                beacon_count: 0,
                x_start: x_branch_start,
                x_end: right_end,
                is_double_row: true,
            });
            cursor_x = right_end + 4;
            continue;
        }

        // Inspect exact prototype fluid ports for this machine!
        let proto_in_ports = fluid_ports.input_ports(&branch.machine);
        let proto_out_ports = fluid_ports.output_ports(&branch.machine);
        let fluid_bindings: Vec<(&str, Option<&FluidPortDef>)> = branch
            .fluid_inputs
            .iter()
            .enumerate()
            .map(|(i, (name, _))| (name.as_str(), proto_in_ports.get(i).copied()))
            .chain(
                branch
                    .fluid_outputs
                    .iter()
                    .enumerate()
                    .map(|(i, (name, _))| (name.as_str(), proto_out_ports.get(i).copied())),
            )
            .collect();

        let mut north_port_count = 0i32;
        let mut south_port_count = 0i32;
        let mut west_fluid_count = 0i32;
        let mut has_east_side_fluid = false;
        for (_, p_opt) in &fluid_bindings {
            if let Some(p) = p_opt {
                match p.direction {
                    Direction::North => north_port_count += 1,
                    Direction::South => south_port_count += 1,
                    Direction::West => west_fluid_count += 1,
                    Direction::East => has_east_side_fluid = true,
                }
            }
        }
        let machine_gap = if north_port_count > 0 && south_port_count > 0 { north_port_count + south_port_count + 1 } else { (north_port_count + south_port_count).max(1) };
        let machine_pitch = mh + machine_gap;

        // Horizontal geometry of this branch's exclusive X-band.
        let west_fluid_space = if west_fluid_count > 0 {
            west_fluid_count * 2 + 2
        } else {
            0
        };
        let left_tap_margin = if west_inputs_count >= 2 { 5 } else { 3 };
        let west_beacon_w = if has_west_beacon { 3 } else { 0 };
        let x_branch_start = cursor_x;
        let x_west_fluid_start = x_branch_start + left_tap_margin;
        let x_west_beacon = x_west_fluid_start + west_fluid_space;
        let x_west_belts_start = x_west_beacon + west_beacon_w;
        let x_machine = x_west_belts_start + (west_belt_count as i32) + 1;
        let x_west_ins = x_machine - 1;
        let x_west_near_belt = x_machine - 2;
        let x_west_far_belt = x_machine - 3;

        // Direct-drop furnaces (`recycler`) drop directly onto `x_machine + mw` with NO output inserter!
        let x_east_ins = x_machine + mw;
        let x_east_out_belt = if is_direct_drop {
            x_machine + mw
        } else {
            x_machine + mw + 1
        };
        let x_east_far_belt = x_east_out_belt + 1;
        let has_east_far_belt = east_inputs_count > 0;

        // Multi-output Filter Splitter Cascade width if `branch.item_outputs.len() >= 2`!
        let num_item_outs = branch.item_outputs.len();
        let cascade_w = if num_item_outs >= 2 {
            (num_item_outs as i32) * 5 + 5
        } else {
            0
        };

        let east_fluid_count = fluid_bindings
            .iter()
            .filter(|(_, p)| p.is_none_or(|pd| pd.direction != Direction::West))
            .count() as i32;
        let fluid_manifold_x = if has_east_far_belt {
            x_east_far_belt + 2
        } else if !branch.item_outputs.is_empty() {
            x_east_out_belt + 2
        } else {
            x_machine + mw + 2
        };

        let mut right_end = if has_east_beacon {
            x_machine + mw + 5 + 2
        } else if east_fluid_count > 0 {
            fluid_manifold_x + 2 * east_fluid_count + 2
        } else if has_east_far_belt {
            x_east_far_belt + if east_inputs_count >= 2 { 10 } else { 6 }
        } else {
            x_east_out_belt + 6
        };
        if cascade_w > 0 {
            right_end = right_end.max(x_east_out_belt + cascade_w + 2);
        }

        let n_machines = branch.machine_count;
        let y_branch_bottom = y_branch_top + (n_machines as i32) * machine_pitch;

        // 1. Place machines + inserters.
        let inv_id = if branch.machine.contains("furnace") || is_direct_drop {
            INVENTORY_FURNACE_MODULES
        } else {
            INVENTORY_ASSEMBLING_MACHINE_MODULES
        };
        let machine_items = build_module_insert_plans(&branch.machine_modules, inv_id);

        for m_idx in 0..n_machines {
            let my = y_branch_top + (m_idx as i32) * machine_pitch;
            let recipe_opt = if is_direct_drop || is_spoil_buffer {
                None
            } else {
                Some(branch.recipe.clone())
            };
            let recipe_quality = if is_direct_drop || is_spoil_buffer
                || branch.recipe_quality.is_empty()
                || branch.recipe_quality == "normal"
            {
                None
            } else {
                Some(branch.recipe_quality.clone())
            };
            let machine_quality =
                if branch.machine_quality.is_empty() || branch.machine_quality == "normal" {
                    None
                } else {
                    Some(branch.machine_quality.clone())
                };
            let items = machine_items.clone();
            let machine_dir = if is_direct_drop {
                Some(Direction::East)
            } else if has_fluids {
                Some(Direction::North)
            } else {
                None
            };
            grid.place_rect(&branch.machine, x_machine, my, mw, mh, machine_dir, |e| {
                e.recipe = recipe_opt;
                e.recipe_quality = recipe_quality;
                e.quality = machine_quality;
                e.items = items;
            })?;
            total_machines += 1;

            let max_in_per_m = branch
                .item_inputs
                .iter()
                .map(|(_, r)| *r / n_machines.max(1) as f64)
                .fold(0.0f64, f64::max);
            let max_out_per_m = branch
                .item_outputs
                .iter()
                .map(|(_, r)| *r / n_machines.max(1) as f64)
                .fold(0.0f64, f64::max);
            let in_ins_name = if max_in_per_m > 3.5 { "bulk-inserter" } else { options.inserter_name.as_str() };
            let out_ins_name = if max_out_per_m > 3.5 { "bulk-inserter" } else { options.inserter_name.as_str() };

            // West input inserters (note: for 4x4 EM-plant, West fluid port is at `my + 2`,
            // so `my` and `my + 1` are 100% free!).
            if !branch.item_inputs.is_empty() {
                grid.place_inserter(in_ins_name, x_west_ins, my, Direction::West)?;
                if west_inputs_count >= 2 && !lane_share_west {
                    grid.place_inserter(
                        &options.long_inserter_name,
                        x_west_ins,
                        my + 1,
                        Direction::West,
                    )?;
                } else if lane_share_west {
                    grid.place_inserter(in_ins_name, x_west_ins, my + 1, Direction::West)?;
                } else if max_in_per_m > 22.0 && mh >= 2 && grid.is_free(x_west_ins, my + 1) {
                    grid.place_inserter(in_ins_name, x_west_ins, my + 1, Direction::West)?;
                }
            }

            // East output inserter (SKIP for direct-drop `recycler`; FILTERED on `spoil_result` for spoil buffers!).
            // For catalyst / self-fueling recipes (e.g. `pentapod-egg`, `nutrients-from-bioflux`), place extract at `my + 1`
            // and a filtered re-insert inserter at `my` (1 tile downstream North on the Northbound output belt!).
            if !branch.item_outputs.is_empty() && !is_direct_drop {
                if is_spoil_buffer {
                    grid.place_filtered_inserter(
                        out_ins_name,
                        x_east_ins,
                        my,
                        Direction::West,
                        &branch.item_outputs[0].0,
                    )?;
                } else if let Some(cat_item) = branch
                    .catalyst_items
                    .first()
                    .map(|s| s.as_str())
                    .or_else(|| {
                        branch
                            .item_inputs
                            .iter()
                            .find(|(k, _)| branch.item_outputs.iter().any(|(ok, _)| ok == k))
                            .map(|(k, _)| k.as_str())
                    })
                    && mh >= 2
                    && !has_east_far_belt
                {
                    grid.place_inserter(out_ins_name, x_east_ins, my + 1, Direction::West)?;
                    grid.place_filtered_inserter(
                        out_ins_name,
                        x_east_ins,
                        my,
                        Direction::East,
                        cat_item,
                    )?;
                } else {
                    grid.place_inserter(out_ins_name, x_east_ins, my, Direction::West)?;
                    if max_out_per_m > 22.0 && mh >= 3 && !has_east_far_belt && !has_east_side_fluid && grid.is_free(x_east_ins, my + 1) {
                        grid.place_inserter(out_ins_name, x_east_ins, my + 1, Direction::West)?;
                    }
                }
            }

            // East far input inserter (shift from `my + 1` to `my + 2` if machine has an East side fluid port at `my + 1`!).
            if has_east_far_belt {
                let east_in_row = if has_east_side_fluid && mh >= 4 {
                    my + 2
                } else {
                    my + 1
                };
                grid.place_inserter(
                    &options.long_inserter_name,
                    x_east_ins,
                    east_in_row,
                    Direction::East,
                )?;
            }
        }

        // 2. Place branch solid belts.
        if !branch.item_inputs.is_empty() {
            for y in y_branch_top..y_branch_bottom {
                grid.place_belt(tier, x_west_near_belt, y, Direction::South)?;
            }
            if west_inputs_count >= 2 && !lane_share_west {
                for y in y_branch_top..y_branch_bottom {
                    grid.place_belt(tier, x_west_far_belt, y, Direction::South)?;
                }
            }
        }
        if !branch.item_outputs.is_empty() {
            for y in y_branch_top..y_branch_bottom {
                grid.place_belt(tier, x_east_out_belt, y, Direction::North)?;
            }
        }
        if has_east_far_belt {
            for y in y_branch_top..y_branch_bottom {
                grid.place_belt(tier, x_east_far_belt, y, Direction::South)?;
            }
        }

        // 3. Place Beacons if configured.
        let mut branch_beacon_count = 0usize;
        if let Some(bc) = &branch.beacon {
            let beacon_items =
                build_module_insert_plans(&bc.modules_per_beacon, INVENTORY_BEACON_MODULES);
            let beacon_quality = if bc.quality.is_empty() || bc.quality == "normal" {
                None
            } else {
                Some(bc.quality.clone())
            };
            let mut by = y_branch_top;
            while by < y_branch_bottom {
                let items = beacon_items.clone();
                let q = beacon_quality.clone();
                grid.place_rect(&bc.beacon, x_west_beacon, by, 3, 3, None, |e| {
                    e.quality = q;
                    e.items = items;
                })?;
                branch_beacon_count += 1;
                by += 4;
            }
            if has_east_beacon && bc.count_per_machine >= 2 {
                let x_east_beacon = x_machine + mw + 2;
                let mut by = y_branch_top;
                while by < y_branch_bottom {
                    let items = beacon_items.clone();
                    let q = beacon_quality.clone();
                    grid.place_rect(&bc.beacon, x_east_beacon, by, 3, 3, None, |e| {
                        e.quality = q;
                        e.items = items;
                    })?;
                    branch_beacon_count += 1;
                    by += 4;
                }
            }
        }
        total_beacons += branch_beacon_count;



        // 4. Route up to 4 solid item inputs from Main Bus -> Branch belts.
        if lane_share_west {
            // Opposing T-merge at `(x_west_near_belt, turn_y)`:
            // `item0` enters from East (`x_west_near_belt + 1`) facing West (fills East lane 100%),
            // `item1` enters from West (`x_west_near_belt - 1`) facing East (fills West lane 100%),
            // and `(x_west_near_belt, turn_y)` runs South with NO straight belt behind it — zero lane blocking!
            let turn_y = y_bus_end + 2;
            if let Some((item0, _)) = branch.item_inputs.first() {
                let tid = pick_track_for_consumer(&item_tracks_by_name, &plan.bus_opt.item_tracks, &ext_item_set, &item_producer_branches, &mut tap_rr, item0, branch.index);
                let track = &plan.bus_opt.item_tracks[tid];
                let exit_x = x_west_near_belt + 1;
                bus.tap_item(&mut grid, track, exit_x)?;
                for y in y_bus_end..turn_y {
                    grid.place_belt(tier, exit_x, y, Direction::South)?;
                }
                grid.place_belt(tier, exit_x, turn_y, Direction::West)?;
            }
            if let Some((item1, _)) = branch.item_inputs.get(1) {
                let tid = pick_track_for_consumer(&item_tracks_by_name, &plan.bus_opt.item_tracks, &ext_item_set, &item_producer_branches, &mut tap_rr, item1, branch.index);
                let track = &plan.bus_opt.item_tracks[tid];
                let exit_x = x_branch_start + 1;
                bus.tap_item(&mut grid, track, exit_x)?;
                let target_x = x_west_near_belt - 1;
                for y in y_bus_end..turn_y {
                    grid.place_belt(tier, exit_x, y, Direction::South)?;
                }
                if exit_x < target_x {
                    for x in exit_x..=target_x {
                        grid.place_belt(tier, x, turn_y, Direction::East)?;
                    }
                } else {
                    grid.place_belt(tier, target_x, turn_y, Direction::East)?;
                }
            }
            for y in turn_y..y_branch_top {
                grid.place_belt(tier, x_west_near_belt, y, Direction::South)?;
            }
        } else {
            if let Some((item0, _)) = branch.item_inputs.first() {
                let tid = pick_track_for_consumer(&item_tracks_by_name, &plan.bus_opt.item_tracks, &ext_item_set, &item_producer_branches, &mut tap_rr, item0, branch.index);
                let track = &plan.bus_opt.item_tracks[tid];
                let exit_x = x_west_near_belt;
                bus.tap_item(&mut grid, track, exit_x)?;
                for y in y_bus_end..y_branch_top {
                    grid.place_belt(tier, exit_x, y, Direction::South)?;
                }
            }

            if let Some((item1, _)) = branch.item_inputs.get(1) {
                let tid = pick_track_for_consumer(&item_tracks_by_name, &plan.bus_opt.item_tracks, &ext_item_set, &item_producer_branches, &mut tap_rr, item1, branch.index);
                let track = &plan.bus_opt.item_tracks[tid];
                let exit_x = x_branch_start + 1;
                bus.tap_item(&mut grid, track, exit_x)?;
                let target_x = x_west_far_belt;
                let turn_y = y_bus_end + 2;
                for y in y_bus_end..turn_y {
                    grid.place_belt(tier, exit_x, y, Direction::South)?;
                }
                if exit_x < target_x {
                    for x in exit_x..target_x {
                        grid.place_belt(tier, x, turn_y, Direction::East)?;
                    }
                } else if exit_x > target_x {
                    for x in (target_x + 1..=exit_x).rev() {
                        grid.place_belt(tier, x, turn_y, Direction::West)?;
                    }
                }
                for y in turn_y..y_branch_top {
                    grid.place_belt(tier, target_x, y, Direction::South)?;
                }
            }
        }

        if let (Some((item2, _)), Some((item3, _))) = (branch.item_inputs.get(2), branch.item_inputs.get(3)) {
            // Opposing T-merge at `(merge_x, merge_y)`:
            // `item2` enters from West (`merge_x - 1`) facing East, `item3` enters from East (`merge_x + 1`) facing West,
            // `(merge_x, merge_y)` faces South (1 tile) then turns West to `x_east_far_belt` — zero lane blocking!
            let merge_x = x_east_far_belt + 4;
            let merge_y = y_bus_end + 3;

            let tid2 = pick_track_for_consumer(&item_tracks_by_name, &plan.bus_opt.item_tracks, &ext_item_set, &item_producer_branches, &mut tap_rr, item2, branch.index);
            let track2 = &plan.bus_opt.item_tracks[tid2];
            let exit2 = x_east_far_belt + 2;
            bus.tap_item(&mut grid, track2, exit2)?;
            for y in y_bus_end..merge_y {
                grid.place_belt(tier, exit2, y, Direction::South)?;
            }
            for x in exit2..merge_x {
                grid.place_belt(tier, x, merge_y, Direction::East)?;
            }

            let tid3 = pick_track_for_consumer(&item_tracks_by_name, &plan.bus_opt.item_tracks, &ext_item_set, &item_producer_branches, &mut tap_rr, item3, branch.index);
            let track3 = &plan.bus_opt.item_tracks[tid3];
            let exit3 = x_east_far_belt + 7;
            bus.tap_item(&mut grid, track3, exit3)?;
            for y in y_bus_end..merge_y {
                grid.place_belt(tier, exit3, y, Direction::South)?;
            }
            for x in ((merge_x + 1)..=exit3).rev() {
                grid.place_belt(tier, x, merge_y, Direction::West)?;
            }

            grid.place_belt(tier, merge_x, merge_y, Direction::South)?;
            let turn_y = merge_y + 1;
            for x in ((x_east_far_belt + 1)..=merge_x).rev() {
                grid.place_belt(tier, x, turn_y, Direction::West)?;
            }
            for y in turn_y..y_branch_top {
                grid.place_belt(tier, x_east_far_belt, y, Direction::South)?;
            }
        } else if let Some((item2, _)) = branch.item_inputs.get(2) {
            let tid = pick_track_for_consumer(&item_tracks_by_name, &plan.bus_opt.item_tracks, &ext_item_set, &item_producer_branches, &mut tap_rr, item2, branch.index);
            let track = &plan.bus_opt.item_tracks[tid];
            let exit_x = x_east_far_belt + 3;
            bus.tap_item(&mut grid, track, exit_x)?;
            let turn_y = y_bus_end + 2;
            for y in y_bus_end..turn_y {
                grid.place_belt(tier, exit_x, y, Direction::South)?;
            }
            for x in (x_east_far_belt + 1..=exit_x).rev() {
                grid.place_belt(tier, x, turn_y, Direction::West)?;
            }
            for y in turn_y..y_branch_top {
                grid.place_belt(tier, x_east_far_belt, y, Direction::South)?;
            }
        }

        // 5. Route solid item output(s) from Branch -> Main Bus!
        if num_item_outs == 1 {
            let (out_item, _) = &branch.item_outputs[0];
            let all_item_tids = &item_tracks_by_name[out_item];
            let east_tid = all_item_tids
                .iter()
                .copied()
                .find(|&t| plan.bus_opt.item_tracks[t].direction == Direction::East.as_u8());
            let west_tid = all_item_tids
                .iter()
                .copied()
                .find(|&t| plan.bus_opt.item_tracks[t].direction == Direction::West.as_u8());

            if let (Some(etid), Some(wtid)) = (east_tid, west_tid) && !has_east_far_belt && east_fluid_count == 0 {
                // Bidirectional T-split: feed BOTH the Westbound (`<-`) track AND the Eastbound (`->`) track!
                let split_y = y_bus_end + 4;
                for y in (split_y + 1)..y_branch_top {
                    grid.place_belt(tier, x_east_out_belt, y, Direction::North)?;
                }
                // North-facing splitter at `(x_east_out_belt, split_y)` occupies `x_east_out_belt` & `x_east_out_belt + 1`.
                grid.place_north_splitter(tier, x_east_out_belt, split_y)?;

                // Left output (`x_east_out_belt`) climbs straight North into Westbound track (`<-`)!
                for y in y_bus_end..split_y {
                    grid.place_belt(tier, x_east_out_belt, y, Direction::North)?;
                }
                let w_track = &plan.bus_opt.item_tracks[wtid];
                bus.feed_item(&mut grid, w_track, x_east_out_belt)?;

                // Right output (`x_east_out_belt + 1`) jogs East to `x_east_out_belt + 3` at `split_y - 1`,
                // then climbs straight North into Eastbound track (`->`)!
                let e_col = x_east_out_belt + 3;
                for x in (x_east_out_belt + 1)..e_col {
                    grid.place_belt(tier, x, split_y - 1, Direction::East)?;
                }
                for y in y_bus_end..split_y {
                    grid.place_belt(tier, e_col, y, Direction::North)?;
                }
                let e_track = &plan.bus_opt.item_tracks[etid];
                bus.feed_item(&mut grid, e_track, e_col)?;
            } else {
                let tid = pick_track(&item_tracks_by_name, &mut fb_rr, out_item);
                let track = &plan.bus_opt.item_tracks[tid];
                for y in y_bus_end..y_branch_top {
                    grid.place_belt(tier, x_east_out_belt, y, Direction::North)?;
                }
                bus.feed_item(&mut grid, track, x_east_out_belt)?;
            }
        } else if num_item_outs >= 2 {
            // Multi-output Filter Splitter Cascade (e.g. `scrap-recycling` with 12 outputs!):
            // Rise North along `x_east_out_belt` to `y_sort + 1`, turn East into filter splitters.
            let y_sort = y_bus_end + 3;
            for y in (y_sort + 2)..y_branch_top {
                grid.place_belt(tier, x_east_out_belt, y, Direction::North)?;
            }
            grid.place_belt(tier, x_east_out_belt, y_sort + 1, Direction::East)?;

            let mut cur_x = x_east_out_belt + 1;
            for (out_idx, (out_item, _)) in branch.item_outputs.iter().enumerate() {
                let tid = pick_track(&item_tracks_by_name, &mut fb_rr, out_item);
                let track = &plan.bus_opt.item_tracks[tid];
                if out_idx + 1 < num_item_outs {
                    // Place East-facing Filter Splitter at `(cur_x, y_sort)` occupying `y_sort` (left/North) & `y_sort + 1` (right/South).
                    let sig = parse_item_signal(out_item);
                    grid.place_horiz_splitter(
                        tier,
                        cur_x,
                        y_sort,
                        Direction::East,
                        Some("left"),
                        Some(sig),
                    )?;
                    // Filtered output exits North-East at `(cur_x + 1, y_sort)` -> turns North up to Main Bus!
                    let fb_col = cur_x + 1;
                    for y in y_bus_end..=y_sort {
                        grid.place_belt(tier, fb_col, y, Direction::North)?;
                    }
                    bus.feed_item(&mut grid, track, fb_col)?;

                    // Remaining unfiltered stream continues East on `y_sort + 1` for 3 tiles to next filter splitter.
                    for step in 1..=4 {
                        grid.place_belt(tier, cur_x + step, y_sort + 1, Direction::East)?;
                    }
                    cur_x += 5;
                } else {
                    // Final item: no splitter needed, turn North at `(cur_x, y_sort + 1)` and climb to Main Bus!
                    let fb_col = cur_x;
                    for y in y_bus_end..=(y_sort + 1) {
                        grid.place_belt(tier, fb_col, y, Direction::North)?;
                    }
                    bus.feed_item(&mut grid, track, fb_col)?;
                }
            }
        }

        // 6. Route ALL 4-way prototype `fluid_boxes` ports (North, South, West, East)!
        let mut north_stagger_map: Vec<(usize, f64)> = Vec::new();
        let mut south_stagger_map: Vec<(usize, f64)> = Vec::new();
        for (idx, (_, port_opt)) in fluid_bindings.iter().enumerate() {
            if let Some(p) = port_opt {
                match p.direction {
                    Direction::North => north_stagger_map.push((idx, p.position.0)),
                    Direction::South => south_stagger_map.push((idx, p.position.0)),
                    _ => {}
                }
            }
        }
        north_stagger_map.sort_by(|a, b| b.1.total_cmp(&a.1));
        south_stagger_map.sort_by(|a, b| b.1.total_cmp(&a.1));
        let mut port_stagger = vec![0i32; fluid_bindings.len()];
        for (rank, &(idx, _)) in north_stagger_map.iter().enumerate() {
            port_stagger[idx] = rank as i32;
        }
        for (rank, &(idx, _)) in south_stagger_map.iter().enumerate() {
            port_stagger[idx] = rank as i32;
        }

        let mut east_fluid_col = fluid_manifold_x;
        let mut west_fluid_col = x_west_fluid_start;

        for (b_idx, (fluid_name, port_opt)) in fluid_bindings.iter().enumerate() {
            let is_west_port = port_opt.is_some_and(|p| p.direction == Direction::West);
            let f_col = if is_west_port {
                let c = west_fluid_col;
                west_fluid_col += 2;
                c
            } else {
                let c = east_fluid_col;
                east_fluid_col += 2;
                c
            };

            if let Some(&f_tid) = fluid_track_by_name.get(*fluid_name) {
                let f_track = &plan.bus_opt.fluid_tracks[f_tid];
                bus.tap_fluid(&mut grid, f_track, f_col)?;
                let manifold_bottom = y_branch_bottom + south_port_count;
                let mut y = y_bus_end + 1;
                while y < manifold_bottom {
                    if !grid.is_free(f_col, y) {
                        // A horizontal routing belt crosses `f_col` at `y`: jump underneath it cleanly!
                        y += 1;
                        continue;
                    }
                    // Look ahead: if `y + 1` is blocked by a horizontal belt and `y + 2` is free,
                    // place a vertical pipe-to-ground pair `(y, North)` -> `(y + 2, South)`!
                    if y + 2 < manifold_bottom && !grid.is_free(f_col, y + 1) && grid.is_free(f_col, y + 2) {
                        grid.place_pipe_to_ground(f_col, y, Direction::North)?;
                        grid.place_pipe_to_ground(f_col, y + 2, Direction::South)?;
                        y += 3;
                        continue;
                    }
                    grid.place_pipe(f_col, y)?;
                    y += 1;
                }

                if let Some(port) = port_opt {
                    let stagger = port_stagger[b_idx];
                    for m_idx in 0..n_machines {
                        let my = y_branch_top + (m_idx as i32) * machine_pitch;
                        let ((port_x, base_y), out_dir) =
                            external_pipe_tile(x_machine, my, mw, mh, Direction::North, port);
                        match out_dir {
                            Direction::West => {
                                // West side port (e.g. EM-plant): connect East from `f_col + 1` to `port_x`!
                                let start_x = f_col + 1;
                                if start_x == port_x {
                                    if grid.is_free(port_x, base_y) {
                                        grid.place_pipe(port_x, base_y)?;
                                    }
                                } else if start_x < port_x
                                    && (port_x - start_x) <= 10
                                    && grid.is_free(start_x, base_y)
                                    && grid.is_free(port_x, base_y)
                                {
                                    grid.place_pipe_to_ground(start_x, base_y, Direction::West)?;
                                    grid.place_pipe_to_ground(port_x, base_y, Direction::East)?;
                                }
                            }
                            Direction::East => {
                                // East side port (e.g. EM-plant): connect West from `f_col - 1` to `port_x`!
                                let dive_x = f_col - 1;
                                if dive_x == port_x {
                                    if grid.is_free(port_x, base_y) {
                                        grid.place_pipe(port_x, base_y)?;
                                    }
                                } else if dive_x > port_x
                                    && (dive_x - port_x) <= 10
                                    && grid.is_free(dive_x, base_y)
                                    && grid.is_free(port_x, base_y)
                                {
                                    grid.place_pipe_to_ground(dive_x, base_y, Direction::East)?;
                                    grid.place_pipe_to_ground(port_x, base_y, Direction::West)?;
                                }
                            }
                            Direction::North | Direction::South => {
                                let step_y = if out_dir == Direction::North { -1 } else { 1 };
                                for s in 0..stagger {
                                    let py = base_y + s * step_y;
                                    if grid.is_free(port_x, py) {
                                        grid.place_pipe(port_x, py)?;
                                    }
                                }
                                let spur_y = base_y + stagger * step_y;
                                // Perpendicular North/South port: ALWAYS place a plain `pipe` elbow at `(port_x, spur_y)`
                                // so it connects vertically into the machine port AND horizontally to the adjacent underground pipe!
                                if grid.is_free(port_x, spur_y) {
                                    grid.place_pipe(port_x, spur_y)?;
                                }
                                let elbow_adj = port_x + 1;
                                let dive_x = f_col - 1;
                                if dive_x == elbow_adj {
                                    if grid.is_free(elbow_adj, spur_y) {
                                        grid.place_pipe(elbow_adj, spur_y)?;
                                    }
                                } else if dive_x > elbow_adj {
                                    let mut cx = dive_x;
                                    while cx - elbow_adj > 10 {
                                        let mid = cx - 9;
                                        if grid.is_free(cx, spur_y) && grid.is_free(mid, spur_y) {
                                            grid.place_pipe_to_ground(cx, spur_y, Direction::East)?;
                                            grid.place_pipe_to_ground(mid, spur_y, Direction::West)?;
                                        }
                                        cx = mid - 1;
                                    }
                                    if cx > elbow_adj
                                        && grid.is_free(cx, spur_y)
                                        && grid.is_free(elbow_adj, spur_y)
                                    {
                                        grid.place_pipe_to_ground(cx, spur_y, Direction::East)?;
                                        grid.place_pipe_to_ground(elbow_adj, spur_y, Direction::West)?;
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }

        // 7. Place electric poles to guarantee 100% power coverage + 1 connected power grid!
        let bridge_x = x_branch_start - 1;
        grid.place_pole_if_free(&options.pole_name, bridge_x, -1);
        for &(gap_y, _) in bus.item_bundle_gaps() {
            let _ = grid.place_pole_if_free(&options.pole_name, bridge_x, gap_y)
                .or_else(|| grid.place_pole_if_free(&options.pole_name, bridge_x, gap_y + 1));
        }
        let mut py = -1;
        while py + 6 < y_branch_top {
            py += 6;
            let safe_y = if py < y_bus_end {
                (py..y_bus_end)
                    .find(|&ry| !bus.is_bus_belt_or_pipe_row(ry))
                    .unwrap_or(y_bus_end)
            } else {
                py
            };
            let _ = grid.place_pole_if_free(&options.pole_name, bridge_x, safe_y)
                .or_else(|| {
                    if !bus.is_bus_belt_or_pipe_row(safe_y + 1) {
                        grid.place_pole_if_free(&options.pole_name, bridge_x, safe_y + 1)
                    } else {
                        grid.place_pole_if_free(&options.pole_name, bridge_x - 1, safe_y)
                    }
                })
                .or_else(|| grid.place_pole_if_free(&options.pole_name, bridge_x + 1, safe_y));
        }
        let _ = grid.place_pole_if_free(&options.pole_name, bridge_x, y_branch_top - 1)
            .or_else(|| grid.place_pole_if_free(&options.pole_name, bridge_x, y_branch_top - 2));
        // Step horizontal bridge poles every <= 6 tiles across `y_branch_top - 1` (falling back to `-2` or `-3`)!
        let mut hx = bridge_x;
        while hx + 5 < x_west_ins {
            hx += 5;
            let _ = grid.place_pole_if_free(&options.pole_name, hx, y_branch_top - 1)
                .or_else(|| grid.place_pole_if_free(&options.pole_name, hx + 1, y_branch_top - 1))
                .or_else(|| grid.place_pole_if_free(&options.pole_name, hx - 1, y_branch_top - 1))
                .or_else(|| grid.place_pole_if_free(&options.pole_name, hx, y_branch_top - 2));
        }
        let _ = grid.place_pole_if_free(&options.pole_name, x_west_ins, y_branch_top - 1)
            .or_else(|| grid.place_pole_if_free(&options.pole_name, x_west_ins, y_branch_top - 2));

        let east_pole_col = if is_direct_drop {
            x_east_out_belt + 1
        } else {
            x_east_ins
        };
        for m_idx in 0..n_machines {
            let my = y_branch_top + (m_idx as i32) * machine_pitch;
            if has_fluids {
                grid.place_pole_if_free(&options.pole_name, x_west_ins, my + mh - 1);
                grid.place_pole_if_free(&options.pole_name, east_pole_col, my + mh - 1);
                if mh >= 4 {
                    grid.place_pole_if_free(&options.pole_name, x_west_ins, my + 1);
                    grid.place_pole_if_free(&options.pole_name, east_pole_col, my + 1);
                }
            } else {
                let gap_y = my + mh;
                grid.place_pole_if_free(&options.pole_name, x_west_ins, gap_y);
                grid.place_pole_if_free(&options.pole_name, east_pole_col, gap_y);
            }
        }
        if !has_fluids {
            grid.place_pole_if_free(&options.pole_name, east_pole_col, y_branch_top - 1);
        } else {
            // Connect West and East pole spines cleanly on fluid branches where `y_branch_top - 1` may hold pipes!
            let _ = grid.place_pole_if_free(&options.pole_name, east_pole_col, y_branch_top + mh - 1);
            let _ = grid.place_pole_if_free(&options.pole_name, x_west_ins, y_branch_top + mh - 1);
        }
        if has_west_beacon {
            let mut by = y_branch_top;
            while by < y_branch_bottom {
                grid.place_pole_if_free(&options.pole_name, x_west_beacon + 1, by + 3);
                by += 4;
            }
        }
        if has_east_beacon && branch.beacon.as_ref().is_some_and(|b| b.count_per_machine >= 2) {
            let x_east_beacon = x_machine + mw + 2;
            let mut by = y_branch_top;
            while by < y_branch_bottom {
                grid.place_pole_if_free(&options.pole_name, x_east_beacon + 1, by + 3);
                by += 4;
            }
        }

        let x_branch_end = right_end.max(east_fluid_col + 1);
        branch_summaries.push(BranchLayoutSummary {
            recipe: branch.recipe.clone(),
            machine: branch.machine.clone(),
            machine_count: n_machines,
            exact_machines: branch.exact_machines,
            beacon_count: branch_beacon_count,
            x_start: x_branch_start,
            x_end: x_branch_end,
            is_double_row: false,
        });

        cursor_x = x_branch_end + 4;
    }

    let x_bus_end = cursor_x + 2;
    let x_overflow_end = x_bus_end + 4;
    let num_branches = plan.branches.len();

    let east_export_items: std::collections::BTreeSet<String> = plan
        .target_outputs
        .iter()
        .chain(plan.overflow_items.iter())
        .chain(plan.terrain_demand_items.iter())
        .map(|(k, _)| k.clone())
        .collect();

    // 8-9. Delegate final horizontal Main Bus belts (with dense bundle underground bypasses) & pipes to BusFabric!
    let (bus_item_lanes, bus_fluid_lanes) = bus.finalize(
        &mut grid,
        &plan.bus_opt.item_tracks,
        &plan.bus_opt.fluid_tracks,
        num_branches,
        x_bus_end,
        x_overflow_end,
        &east_export_items,
        &options.pole_name,
    )?;

    // 10. Horizontal Main Bus power backbone at `y = -1` every 7 tiles.
    let mut bx = 0;
    while bx <= x_bus_end {
        grid.place_pole_if_free(&options.pole_name, bx, -1);
        bx += 7;
    }

    let wires = build_pole_mst_wires(&grid.poles, options.pole_wire_reach);

    let (mut min_x, mut min_y, mut max_x, mut max_y) = (i32::MAX, i32::MAX, i32::MIN, i32::MIN);
    for &(tx, ty) in grid.occupied.keys() {
        min_x = min_x.min(tx);
        min_y = min_y.min(ty);
        max_x = max_x.max(tx);
        max_y = max_y.max(ty);
    }
    if min_x == i32::MAX {
        (min_x, min_y, max_x, max_y) = (0, 0, 0, 0);
    }

    let icons: Vec<Icon> = plan
        .target_outputs
        .iter()
        .take(4)
        .enumerate()
        .map(|(i, (name, _))| {
            let clean = name.strip_prefix("fluid:").unwrap_or(name);
            let clean = clean.split('@').next().unwrap_or(clean);
            let sig_type = if name.starts_with("fluid:") {
                Some("fluid".to_string())
            } else {
                Some("item".to_string())
            };
            Icon {
                index: (i + 1) as u32,
                signal: SignalId {
                    signal_type: sig_type,
                    name: clean.to_string(),
                    quality: None,
                },
            }
        })
        .collect();

    let label = format!("Metatorio Bus: {}", plan.name);
    let description = format!(
        "Auto-generated by metatorio-blueprint (Factorio 2.1) | {} branches, {} machines, {} packed bus rows",
        plan.branches.len(),
        total_machines,
        packed_item_rows + packed_fluid_rows
    );

    let mut blueprint = Blueprint::new(label.clone(), Some(description), icons);
    let total_entities = grid.entities.len();
    let total_poles = grid.poles.len();
    let total_wires = wires.len();
    blueprint.entities = grid.entities;
    blueprint.wires = wires;

    let report = LayoutReport {
        label,
        total_entities,
        total_machines,
        total_beacons,
        total_poles,
        total_wires,
        bus_item_lanes,
        bus_fluid_lanes,
        branch_layouts: branch_summaries,
        bounding_box: (min_x, min_y, max_x, max_y),
    };

    Ok((blueprint, report))
}

fn pick_track(
    item_to_tracks: &BTreeMap<String, Vec<usize>>,
    rr: &mut BTreeMap<String, usize>,
    item: &str,
) -> usize {
    let tracks = &item_to_tracks[item];
    let counter = rr.entry(item.to_string()).or_insert(0);
    let idx = tracks[*counter % tracks.len()];
    *counter += 1;
    idx
}

fn pick_track_for_consumer(
    item_to_tracks: &BTreeMap<String, Vec<usize>>,
    all_tracks: &[BusTrack],
    ext_items: &std::collections::BTreeSet<&str>,
    producers: &BTreeMap<&str, Vec<usize>>,
    rr: &mut BTreeMap<String, usize>,
    item: &str,
    consumer_branch_idx: usize,
) -> usize {
    let tracks = &item_to_tracks[item];
    let has_west_supply = ext_items.contains(item)
        || producers
            .get(item)
            .is_some_and(|ps| ps.iter().any(|&p| p <= consumer_branch_idx));
    let desired_dir = if has_west_supply {
        Direction::East.as_u8()
    } else {
        Direction::West.as_u8()
    };
    let matching: Vec<usize> = tracks
        .iter()
        .copied()
        .filter(|&tid| all_tracks[tid].direction == desired_dir)
        .collect();
    let pool = if matching.is_empty() { tracks.as_slice() } else { matching.as_slice() };
    let counter = rr.entry(format!("{item}:{desired_dir}")).or_insert(0);
    let idx = pool[*counter % pool.len()];
    *counter += 1;
    idx
}

fn build_pole_mst_wires(poles: &[(u32, i32, i32)], max_reach: f64) -> Vec<[u32; 4]> {
    let n = poles.len();
    if n <= 1 {
        return Vec::new();
    }
    let max_reach_sq = max_reach * max_reach + 1e-6;
    let mut visited = vec![false; n];
    let mut wires = Vec::new();

    for start in 0..n {
        if visited[start] {
            continue;
        }
        visited[start] = true;
        loop {
            let mut best: Option<(usize, usize, f64)> = None;
            for i in 0..n {
                if !visited[i] {
                    continue;
                }
                for j in 0..n {
                    if visited[j] {
                        continue;
                    }
                    let dx = (poles[i].1 - poles[j].1) as f64;
                    let dy = (poles[i].2 - poles[j].2) as f64;
                    let d2 = dx * dx + dy * dy;
                    if d2 <= max_reach_sq && best.is_none_or(|(_, _, bd)| d2 < bd) {
                        best = Some((i, j, d2));
                    }
                }
            }
            if let Some((u, v, _)) = best {
                visited[v] = true;
                wires.push([
                    poles[u].0,
                    WIRE_CONNECTOR_POLE_COPPER,
                    poles[v].0,
                    WIRE_CONNECTOR_POLE_COPPER,
                ]);
            } else {
                break;
            }
        }
    }
    wires
}
