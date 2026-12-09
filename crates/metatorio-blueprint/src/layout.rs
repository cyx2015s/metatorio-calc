//! Main Bus + Single-Sided Branch physical layout engine for Factorio 2.1.
//!
//! Supports:
//! - Interval-packed bidirectional (Eastbound + Westbound) Main Bus rows
//! - Outward-facing East export stubs for non-strict-sink overflow items & fluids
//! - Direct-drop furnaces (`recycler`, 4x2 East-facing, no `recipe`, no output inserter)
//! - Multi-output Factorio 2.1 Filter Splitter cascades (`scrap-recycling` 12 outputs, etc.)
//! - 4-way exact prototype `fluid_boxes` port routing (`oil-refinery`, `foundry`, `electromagnetic-plant`, `chemical-plant`, `assembling-machine`)
//! - Paired input lanes, tileable multi-input rows, beacon columns and copper power grid

use std::collections::{BTreeMap, HashMap, HashSet};

use serde::{Deserialize, Serialize};

use crate::bus_fabric::{BeltSpec, BusFabric};
use crate::bus_opt::BusTrack;
use crate::extract::{BranchSpec, BusPlan};
use crate::fluid_ports::{FluidPortDef, FluidPortRegistry, external_pipe_tile, external_pipe_tile_mirrored};
use crate::schema::{
    Blueprint, BlueprintEntity, Direction, INVENTORY_ASSEMBLING_MACHINE_MODULES,
    INVENTORY_BEACON_MODULES, INVENTORY_FURNACE_MODULES, Icon, ItemFilter, Position, SignalId,
    WIRE_CONNECTOR_POLE_COPPER, build_module_insert_plans,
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
    /// Optional dedicated belt-output inserter (e.g. `stack-inserter` when `belt_stack_size > 1`).
    #[serde(default)]
    pub output_inserter_name: Option<String>,
    /// Target belt stack size (1..=4). When > 1, output inserters must support belt stacking!
    #[serde(default = "default_belt_stack_size")]
    pub belt_stack_size: u32,
    pub long_inserter_name: String,
    pub pole_name: String,
    pub pole_wire_reach: f64,
    pub pole_supply_radius: i32,
    pub double_row_threshold: usize,
    /// Keep item bus tracks straight and skip folding the whole blueprint.
    #[serde(default)]
    pub keep_bus_straight: bool,
    /// Place `constant-combinator` signal labels beside external inputs & target/overflow outputs.
    #[serde(default)]
    pub include_port_labels: bool,
    /// Pre-attach sandbox test I/O (`electric-energy-interface`, `infinity-chest` + `loader` /
    /// stacked `stack-inserter` feeders, void drains, and `infinity-pipe` fluid sources/sinks).
    #[serde(default)]
    pub include_sandbox_io: bool,
}

fn default_belt_stack_size() -> u32 {
    1
}

impl LayoutOptions {
    pub fn effective_belt_spec(&self) -> BeltSpec {
        self.belt_spec
            .clone()
            .unwrap_or_else(|| BeltSpec::from_tier(self.belt_tier))
    }

    /// Construct fully data-driven `LayoutOptions` from a `LogisticsCatalog` (resolved from
    /// `PrototypeStore` + `Accessibility`), automatically picking the highest unlocked belt tier
    /// (unless `belt_name` is specified), pole properties, and stack-capable output inserter!
    pub fn from_catalog(
        catalog: &crate::catalog::LogisticsCatalog,
        belt_name: Option<&str>,
        requested_stack_size: u32,
        pole_name: Option<&str>,
    ) -> (Self, Vec<String>) {
        let mut warnings = Vec::new();
        let mut opts = Self::default();

        let pole = pole_name
            .and_then(|n| catalog.pole_by_name(n).cloned())
            .unwrap_or_else(|| catalog.default_pole());
        opts.pole_name = pole.name.clone();
        opts.pole_wire_reach = pole.wire_reach;
        opts.pole_supply_radius = pole.supply_radius.floor() as i32;

        let (eff_stack, stack_warn) = catalog.clamp_stack_size(requested_stack_size);
        if let Some(w) = stack_warn {
            warnings.push(w);
        }
        opts.belt_stack_size = eff_stack;

        let belt_fam = belt_name
            .and_then(|n| catalog.belt_by_name(n))
            .or_else(|| catalog.best_belt());
        if let Some(fam) = belt_fam {
            opts.belt_tier = match fam.belt_name.as_str() {
                "transport-belt" => BeltTier::Yellow,
                "fast-transport-belt" => BeltTier::Red,
                "express-transport-belt" => BeltTier::Blue,
                "turbo-transport-belt" => BeltTier::Turbo,
                _ => opts.belt_tier,
            };
            let mut spec = fam.to_belt_spec(eff_stack);
            spec.max_bundle_lanes = Some(pole.max_bundle_lanes(spec.max_underground_gap));
            opts.belt_spec = Some(spec);
        }

        if let Some(short) = catalog.pick_inserter(1, 2.0, 1, Some(&opts.inserter_name)) {
            opts.inserter_name = short.name.clone();
        }
        if let Some(long) = catalog.pick_inserter(2, 1.0, 1, Some(&opts.long_inserter_name)) {
            opts.long_inserter_name = long.name.clone();
        }
        if eff_stack > 1
            && let Some(stack_arm) = catalog.pick_inserter(1, 10.0, eff_stack, None)
        {
            opts.output_inserter_name = Some(stack_arm.name.clone());
        }

        (opts, warnings)
    }
}

impl Default for LayoutOptions {
    fn default() -> Self {
        Self {
            belt_tier: BeltTier::Red,
            belt_spec: None,
            inserter_name: "fast-inserter".to_string(),
            output_inserter_name: None,
            belt_stack_size: 1,
            long_inserter_name: "long-handed-inserter".to_string(),
            pole_name: "medium-electric-pole".to_string(),
            pole_wire_reach: 9.0,
            pole_supply_radius: 3,
            double_row_threshold: 2,
            keep_bus_straight: false,
            include_port_labels: false,
            include_sandbox_io: false,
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
    /// Opposing side-loads at branch inputs, keyed by the physical merge belt ID.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub mixed_belt_inputs: BTreeMap<u32, BeltLanes<String>>,
    pub bus_fluid_lanes: Vec<FluidLaneSummary>,
    pub branch_layouts: Vec<BranchLayoutSummary>,
    pub bounding_box: (i32, i32, i32, i32),
    #[serde(default)]
    pub compaction: Option<crate::compact::CompactionReport>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub routing_fallback: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BusLaneSummary {
    pub item: String,
    pub lane_index: usize,
    /// Centerline in the order of the original branch sequence, including any bends.
    #[serde(default)]
    pub path: Vec<(i32, i32)>,
    pub physical_row: usize,
    /// Belt entity and splitter half belonging to this item on the bus.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub belt_checkpoints: Vec<(u32, u16)>,
    /// Flow direction in the original branch order. A fold changes the path, not the terminal roles.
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
    /// Centerline in the order of the original branch sequence, including any bends.
    #[serde(default)]
    pub path: Vec<(i32, i32)>,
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
    #[serde(default)]
    pub rotated: bool,
    pub is_double_row: bool,
    #[serde(default)]
    pub used_free_routing: bool,
}

#[path = "item_routing.rs"]
mod item_routing;
use crate::belt_lanes::{BeltLanes, LaneFlow};
use item_routing::{FluidPin, ItemPort, ItemRouter, LaneSharePort};
#[path = "many_inputs.rs"]
pub(crate) mod many_inputs;

#[derive(Debug)]
pub enum LayoutError {
    TileCollision {
        tile: (i32, i32),
        existing_entity: u32,
        new_entity_name: String,
    },
    UnsupportedBeacon(String),
    MissingInserter(i32),
    MissingOutputPort(String),
    RequiresSingleMachine(String),
    ItemTrackCapacity(String),
    RoutingChannel {
        branch: usize,
        height: i32,
    },
    UndergroundBeltSpan {
        required: i32,
        available: i32,
    },
    FilterTreeRouting,
    FluidCrossing {
        x: i32,
        y: i32,
    },
    BlockedBeltRoute { start: (i32, i32), end: (i32, i32) },
    OccupiedSplitterOutlet { x: i32, y: i32 },
    UnsupportedInputCount {
        recipe: String,
        count: usize,
        max_supported: usize,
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
            Self::ItemTrackCapacity(item) => {
                write!(f, "bus tracks cannot carry the transfer for `{item}`")
            }
            Self::RoutingChannel { branch, height } => {
                write!(
                    f,
                    "branch {} needs a routing channel at least {height} tiles high",
                    branch + 1
                )
            }
            Self::UndergroundBeltSpan {
                required,
                available,
            } => {
                write!(
                    f,
                    "belt crossing needs an underground span of {required} tiles (available: {available})"
                )
            }
            Self::FilterTreeRouting => {
                write!(f, "could not route the mixed products to separate belt ports")
            }
            Self::FluidCrossing { x, y } => {
                write!(f, "could not route the fluid manifold through ({x}, {y})")
            }
            Self::OccupiedSplitterOutlet { x, y } => {
                write!(f, "belt at ({x}, {y}) would connect to an unused splitter outlet")
            }
            Self::BlockedBeltRoute { start, end } => {
                write!(f, "no continuous belt route from {start:?} to {end:?}")
            }
            Self::MissingOutputPort(recipe) => {
                write!(f, "no free east-side output port for `{recipe}`")
            }
            Self::RequiresSingleMachine(recipe) => write!(
                f,
                "paired input fan for `{recipe}` requires one machine per branch"
            ),
            Self::MissingInserter(reach) => write!(
                f,
                "no placeable electric inserter with {reach}-tile pickup and drop"
            ),
            Self::UnsupportedBeacon(recipe) => write!(
                f,
                "beacon layout cannot cover the machines for recipe `{recipe}`"
            ),
            Self::UnsupportedInputCount {
                recipe,
                count,
                max_supported,
            } => write!(
                f,
                "recipe `{recipe}` requires {count} solid item inputs, exceeding layout limit ({max_supported})"
            ),
        }
    }
}

impl std::error::Error for LayoutError {}

pub(crate) struct GridBuilder {
    next_id: u32,
    pub(crate) entities: Vec<BlueprintEntity>,
    occupied: HashMap<(i32, i32), u32>,
    unused_outlets: HashSet<(i32, i32)>,
    poles: Vec<(u32, i32, i32)>,
}

impl GridBuilder {
    pub(crate) fn new() -> Self {
        Self {
            next_id: 1,
            entities: Vec::new(),
            occupied: HashMap::new(),
            unused_outlets: HashSet::new(),
            poles: Vec::new(),
        }
    }

    #[cfg(test)]
    pub(crate) fn reserve_unused_outlet(&mut self, x: i32, y: i32) {
        self.unused_outlets.insert((x, y));
    }

    /// The placement may add belts and splitters. Outlet reservations are
    /// registered only once the entire placement has succeeded.
    pub(crate) fn place_belt_batch<T>(
        &mut self,
        place: impl FnOnce(&mut Self) -> Result<T, LayoutError>,
    ) -> Result<T, LayoutError> {
        let next_id = self.next_id;
        let count = self.entities.len();
        let result = place(self);
        if result.is_err() {
            self.occupied.retain(|_, id| *id < next_id);
            self.entities.truncate(count);
            self.next_id = next_id;
        }
        result
    }

    pub(crate) fn belt_tile_is_free(&self, x: i32, y: i32) -> bool {
        self.is_free(x, y) && !self.unused_outlets.contains(&(x, y))
    }

    pub(crate) fn entity_at(&self, x: i32, y: i32) -> Option<&BlueprintEntity> {
        let id = *self.occupied.get(&(x, y))?;
        self.entities.get(id as usize - 1)
    }

    pub(crate) fn is_free(&self, tx: i32, ty: i32) -> bool {
        !self.occupied.contains_key(&(tx, ty))
    }

    pub(crate) fn place_rect(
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
            mirror: None,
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
            infinity_settings: None,
            control_behavior: None,
        };
        configure(&mut entity);
        self.entities.push(entity);
        Ok(id)
    }

    pub(crate) fn place_belt_spec(&mut self, spec: &BeltSpec, tx: i32, ty: i32, dir: Direction) -> Result<u32, LayoutError> {
        if self.unused_outlets.contains(&(tx, ty)) {
            return Err(LayoutError::OccupiedSplitterOutlet { x: tx, y: ty });
        }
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
        if self.unused_outlets.contains(&(tx, ty)) {
            return Err(LayoutError::OccupiedSplitterOutlet { x: tx, y: ty });
        }
        self.place_rect(&spec.underground_name, tx, ty, 1, 1, Some(dir), |e| {
            e.io_type = Some(io);
        })
    }

    #[cfg(test)]
    pub(crate) fn place_horiz_splitter_spec(
        &mut self,
        spec: &BeltSpec,
        tx: i32,
        ty: i32,
        dir: Direction,
        output_priority: Option<&str>,
        input_priority: Option<&str>,
    ) -> Result<u32, LayoutError> {
        let prio = output_priority.map(str::to_string);
        self.place_rect(&spec.splitter_name, tx, ty, 1, 2, Some(dir), |e| {
            e.output_priority = prio;
            e.input_priority = input_priority.map(str::to_owned);
        })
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
        let (pw, ph) = pole_footprint(name);
        let id = self.place_rect(name, tx, ty, pw, ph, None, |_| {})?;
        self.poles.push((id, tx, ty));
        Ok(id)
    }

    pub(crate) fn place_pole_if_free(&mut self, name: &str, tx: i32, ty: i32) -> Option<u32> {
        let (pw, ph) = pole_footprint(name);
        if (0..pw).all(|dx| (0..ph).all(|dy| self.is_free(tx + dx, ty + dy))) {
            self.place_pole(name, tx, ty).ok()
        } else {
            None
        }
    }
}

pub(crate) fn pole_footprint(name: &str) -> (i32, i32) {
    match name {
        "substation" | "big-electric-pole" => (2, 2),
        _ => (1, 1),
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

fn place_fluid_manifold(
    grid: &mut GridBuilder,
    x: i32,
    mut y: i32,
    end: i32,
    pipe_span: i32,
) -> Result<(), LayoutError> {
    while y < end {
        if y + 1 < end && !grid.is_free(x, y + 1) {
            let last = (end - 1).min(y + pipe_span);
            let Some(landing) = (y + 2..=last).find(|&tile| grid.is_free(x, tile)) else {
                return Err(LayoutError::FluidCrossing { x, y: y + 1 });
            };
            grid.place_pipe_to_ground(x, y, Direction::North)?;
            grid.place_pipe_to_ground(x, landing, Direction::South)?;
            y = landing + 1;
        } else {
            grid.place_pipe(x, y)?;
            y += 1;
        }
    }
    Ok(())
}

pub fn generate_main_bus_blueprint(
    plan: &BusPlan,
    fluid_ports: &FluidPortRegistry,
    options: &LayoutOptions,
) -> Result<(Blueprint, LayoutReport), LayoutError> {
    generate_rows(plan, fluid_ports, options, RowPacking::Spaced)
}

fn west_lane_flows(branch: &BranchSpec) -> Option<BeltLanes<LaneFlow<'_>>> {
    let [(left, left_rate), (right, right_rate), ..] = branch.item_inputs.as_slice() else {
        return None;
    };
    Some(BeltLanes {
        left: LaneFlow {
            item: left,
            rate: *left_rate,
        },
        right: LaneFlow {
            item: right,
            rate: *right_rate,
        },
    })
}

pub(crate) fn can_pack_machine_rows(branch: &BranchSpec) -> bool {
    branch.machine_count > 1
        && branch.footprint.1 >= 3
        && branch.beacon.is_none()
        && branch.fluid_inputs.is_empty()
        && branch.fluid_outputs.is_empty()
        && !branch.is_spoil_buffer
        && !branch.is_direct_drop
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum RowPacking {
    Spaced,
    Adjacent,
    AdjacentWithMixedBelts,
}

fn can_share_west_belt(branch: &BranchSpec, belt_rate: f64) -> bool {
    can_pack_machine_rows(branch)
        && (3..=4).contains(&branch.item_inputs.len())
        && branch.catalyst_items.is_empty()
        && west_lane_flows(branch).is_some_and(|flows| flows.fits(belt_rate))
}

pub(crate) fn packing_candidates(
    plan: &BusPlan,
    fluid_ports: &FluidPortRegistry,
    options: &LayoutOptions,
) -> impl Iterator<Item = RowPacking> {
    let belt_rate = options.effective_belt_spec().items_per_sec;
    let adjacent = plan.branches.iter().any(can_pack_machine_rows);
    let mixed = fluid_ports.arm(2, &options.long_inserter_name).is_some()
        && plan.branches.iter().any(|b| can_share_west_belt(b, belt_rate));
    [
        adjacent.then_some(RowPacking::Adjacent),
        mixed.then_some(RowPacking::AdjacentWithMixedBelts),
    ]
    .into_iter()
    .flatten()
}

pub(crate) fn generate_rows(
    plan: &BusPlan,
    fluid_ports: &FluidPortRegistry,
    options: &LayoutOptions,
    packing: RowPacking,
) -> Result<(Blueprint, LayoutReport), LayoutError> {
    let (bp, report) = reference_layout_inner(plan, fluid_ports, options, packing)?;
    Ok(crate::compact::optimize(
        bp,
        report,
        plan,
        fluid_ports,
        options,
    ))
}

#[cfg(test)]
pub(crate) fn reference_layout(
    plan: &BusPlan,
    fluid_ports: &FluidPortRegistry,
    options: &LayoutOptions,
) -> Result<(Blueprint, LayoutReport), LayoutError> {
    reference_layout_inner(plan, fluid_ports, options, RowPacking::Spaced)
}

fn reference_layout_inner(
    plan: &BusPlan,
    fluid_ports: &FluidPortRegistry,
    options: &LayoutOptions,
    packing: RowPacking,
) -> Result<(Blueprint, LayoutReport), LayoutError> {
    let mut channel_heights = BTreeMap::new();
    loop {
        match layout_with_channels(plan, fluid_ports, options, &channel_heights, packing) {
            Err(LayoutError::RoutingChannel { branch, height })
                if channel_heights
                    .get(&branch)
                    .is_none_or(|&previous| previous < height) =>
            {
                channel_heights.insert(branch, height);
            }
            result => return result,
        }
    }
}

fn layout_with_channels(
    plan: &BusPlan,
    fluid_ports: &FluidPortRegistry,
    options: &LayoutOptions,
    channel_heights: &BTreeMap<usize, i32>,
    packing: RowPacking,
) -> Result<(Blueprint, LayoutReport), LayoutError> {
    let mut grid = GridBuilder::new();
    let belt_spec = options.effective_belt_spec();

    let packed_item_rows = plan.bus_opt.packed_item_rows;
    let packed_fluid_rows = plan.bus_opt.packed_fluid_rows;
    let pipe_span = fluid_ports.underground_pipe_span();
    let mut bus = BusFabric::new(
        belt_spec.clone(),
        &plan.bus_opt.item_tracks,
        &plan.bus_opt.fluid_tracks,
        packed_item_rows,
        packed_fluid_rows,
    )
    .with_pipe_span(pipe_span)
    .with_pipeline_extent(fluid_ports.pipeline_extent());
    let east_export_set: std::collections::BTreeSet<String> = plan
        .target_outputs
        .iter()
        .chain(plan.overflow_items.iter())
        .chain(plan.terrain_demand_items.iter())
        .map(|(k, _)| k.clone())
        .collect();
    let mut router = ItemRouter::new(
        &plan.bus_opt.item_tracks,
        &plan.external_items,
        &east_export_set,
        plan.branches.len(),
        belt_spec.items_per_sec,
    );
    let mut fluid_track_by_name: BTreeMap<String, usize> = BTreeMap::new();
    for (idx, t) in plan.bus_opt.fluid_tracks.iter().enumerate() {
        fluid_track_by_name.insert(t.resource.clone(), idx);
    }

    let long_arm = fluid_ports.arm(2, &options.long_inserter_name);
    let unstacked_lane_cap =
        (belt_spec.items_per_sec / (options.belt_stack_size.max(1) as f64)) * 0.5;
    let mut total_produced_by_item: BTreeMap<&str, f64> = BTreeMap::new();
    for b in &plan.branches {
        for (it, r) in &b.item_outputs {
            *total_produced_by_item.entry(it.as_str()).or_insert(0.0) += *r;
        }
    }
    let mut cursor_x: i32 = 4;

    #[derive(Clone)]
    struct PrevEastBeaconCol {
        x: i32,
        beacon: String,
        quality: String,
        modules: Vec<(String, String)>,
        size: (i32, i32),
        ys: Vec<i32>,
        y_branch_top: i32,
    }
    let mut prev_east_beacon: Option<PrevEastBeaconCol> = None;
    let mut mixed_belt_inputs = BTreeMap::new();
    let mut branch_summaries: Vec<BranchLayoutSummary> = Vec::new();
    let mut total_machines = 0usize;
    let mut total_beacons = 0usize;

    for branch in &plan.branches {
        let mut ports: Vec<ItemPort> = Vec::new();
        let mut lane_shares: Vec<LaneSharePort> = Vec::new();
        let mut fluid_pins: Vec<FluidPin> = Vec::new();
        let extra_y_min = channel_heights.get(&branch.index).copied().unwrap_or(0);
        let input_count = branch.item_inputs.len();
        let far_in_rate_per_m = branch
            .item_inputs
            .get(1)
            .map_or(0.0, |(_, r)| *r / branch.machine_count.max(1) as f64);
        let use_paired_feeds = input_count > 4
            || (input_count >= 3 && long_arm.is_none())
            || (input_count >= 3
                && branch.machine_count == 1
                && branch.beacon.is_none()
                && far_in_rate_per_m > 10.5);
        let short_arm =
            if input_count == 0 && (branch.is_direct_drop || branch.item_outputs.is_empty()) {
                options.inserter_name.as_str()
            } else {
                fluid_ports
                    .arm(1, &options.inserter_name)
                    .ok_or(LayoutError::MissingInserter(1))?
            };
        let fast_arm = fluid_ports.arm(1, "bulk-inserter").unwrap_or(short_arm);
        let (mw, mh) = branch.footprint;
        let close_packed = packing != RowPacking::Spaced && can_pack_machine_rows(branch);
        let is_direct_drop = branch.is_direct_drop;
        let has_beacon = branch.beacon.is_some();
        let west_inputs_count = branch.item_inputs.len().min(2);
        let east_inputs_count = branch.item_inputs.len().saturating_sub(2).min(2);

        // A three/four-input column can free its outer west belt by putting
        // its first two ingredients on opposite sides of the inner belt.
        let compact_pair = packing == RowPacking::AdjacentWithMixedBelts
            && !use_paired_feeds
            && can_share_west_belt(branch, belt_spec.items_per_sec);
        let lane_share_west =
            (compact_pair || has_beacon || long_arm.is_none()) && west_inputs_count >= 2;
        let west_belt_count = if use_paired_feeds && has_beacon {
            1
        } else if use_paired_feeds {
            mh.max(3) as usize
        } else if lane_share_west {
            1
        } else {
            west_inputs_count.max(1)
        };
        let has_fluids = !branch.fluid_inputs.is_empty() || !branch.fluid_outputs.is_empty();
        let east_available = east_inputs_count == 0 && !has_fluids && !is_direct_drop;

        // Generalized Double-Row Symmetric Branch ("双侧输入，中间反向输出"):
        // Applies to ANY machine type (assembling-machine, recycler, electric-furnace, etc.)
        // when machine_count >= double_row_threshold, no fluids, no beacons, <= 2 inputs, >= 1 output!
        // Inspect fluid ports first so rotation-only double-row works cleanly on North/South fluid buildings too!
        let dr_fluid_bindings: Vec<(&str, Option<&FluidPortDef>, f64)> = branch
            .fluid_inputs
            .iter()
            .enumerate()
            .map(|(i, (name, rate))| {
                (
                    name.as_str(),
                    fluid_ports.input_port_for_recipe(&branch.machine, &branch.recipe, name, i),
                    -*rate,
                )
            })
            .chain(
                branch
                    .fluid_outputs
                    .iter()
                    .enumerate()
                    .map(|(i, (name, rate))| {
                        (
                            name.as_str(),
                            fluid_ports.output_port_for_recipe(&branch.machine, &branch.recipe, name, i),
                            *rate,
                        )
                    }),
            )
            .collect();
        let dr_ns_only = dr_fluid_bindings.iter().all(|(_, p, _)| {
            p.is_some_and(|pd| matches!(pd.direction, Direction::North | Direction::South))
        });
        let dr_west_mirrorable = has_fluids
            && branch.can_mirror
            && dr_fluid_bindings.len() <= 2
            && dr_fluid_bindings.iter().all(|(_, p, _)| {
                p.is_some_and(|pd| pd.direction == Direction::West)
            });
        let dr_flush_side_pipe = dr_west_mirrorable
            && branch.item_inputs.is_empty()
            && dr_fluid_bindings.len() == 1;
        let dr_north_cnt = dr_fluid_bindings.iter().filter(|(_, p, _)| p.is_some_and(|pd| pd.direction == Direction::North)).count() as i32;
        let dr_south_cnt = dr_fluid_bindings.iter().filter(|(_, p, _)| p.is_some_and(|pd| pd.direction == Direction::South)).count() as i32;

        let is_spoil_buffer = branch.is_spoil_buffer;
        let use_double_row = !use_paired_feeds
            && (input_count < 2 || long_arm.is_some())
            && !is_spoil_buffer
            && branch.machine_count >= options.double_row_threshold.max(2)
            && !has_beacon
            && branch.item_inputs.len() <= 2
            && !branch.item_outputs.is_empty()
            && (!has_fluids || ((dr_ns_only || dr_west_mirrorable) && dr_fluid_bindings.len() <= 2));

        if use_double_row {
            prev_east_beacon = None;
            let num_item_outs = branch.item_outputs.len();
            let n_machines = branch.machine_count;
            let left_n = (n_machines + 1) / 2;
            let right_n = n_machines / 2;
            let dr_gap = if close_packed { 0 } else if dr_north_cnt > 0 && dr_south_cnt > 0 {
                dr_north_cnt + dr_south_cnt + 1
            } else {
                (dr_north_cnt + dr_south_cnt).max(1)
            };
            let machine_pitch = mh + dr_gap;
            let branch_body_height = (left_n as i32) * machine_pitch + dr_north_cnt + dr_south_cnt;

            let dr_fluid_w = if has_fluids {
                (dr_fluid_bindings.len() as i32) * 2 + 2
            } else {
                0
            };
            let left_tap_margin = 1;
            let x_branch_start = cursor_x.max(router.prev_right() + 2);
            let x_dr_west_fluid = x_branch_start + left_tap_margin;
            let x_left_m = x_dr_west_fluid + dr_fluid_w + (west_belt_count as i32) + 1;
            let x_west_ins = x_left_m - 1;
            let x_west_near = x_left_m - 2;
            let x_west_far = x_left_m - 3;

            let (x_left_out_ins, x_center_out, x_right_out_ins, x_right_m) = if is_direct_drop {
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

            let x_dr_east_fluid = if west_inputs_count >= 2 {
                x_east_far + 2
            } else {
                x_east_near + 2
            };
            let min_right_end = if has_fluids {
                x_dr_east_fluid + dr_fluid_w
            } else if west_inputs_count >= 2 {
                x_east_far + 2
            } else {
                x_east_near + 2
            };

            // Collect all branch-entry terminals at exact machine-column X coordinates!
            if let Some((item0, rate0)) = branch.item_inputs.first() {
                ports.push(ItemPort {
                    item: item0,
                    rate: -*rate0 * left_n as f64 / n_machines as f64,
                    x: x_west_near,
                });
                ports.push(ItemPort {
                    item: item0,
                    rate: -*rate0 * right_n as f64 / n_machines as f64,
                    x: x_east_near,
                });
            }
            if let Some((item1, rate1)) = branch.item_inputs.get(1) {
                ports.push(ItemPort {
                    item: item1,
                    rate: -*rate1 * left_n as f64 / n_machines as f64,
                    x: x_west_far,
                });
                ports.push(ItemPort {
                    item: item1,
                    rate: -*rate1 * right_n as f64 / n_machines as f64,
                    x: x_east_far,
                });
            }
            if num_item_outs == 1 {
                let (item, rate) = &branch.item_outputs[0];
                ports.push(ItemPort {
                    item,
                    rate: *rate,
                    x: x_center_out,
                });
            }
            let mut fluid_manifolds = Vec::new();
            let mut dr_north_rank = 0i32;
            let mut dr_south_rank = 0i32;
            for (idx, (name, port, rate)) in dr_fluid_bindings.iter().enumerate() {
                let Some(&track_id) = fluid_track_by_name.get(*name) else {
                    continue;
                };
                let col_idx = idx as i32;
                let stagger = match port.map(|p| p.direction) {
                    Some(Direction::North) => {
                        let r = dr_north_rank;
                        dr_north_rank += 1;
                        r
                    }
                    Some(Direction::South) => {
                        let r = dr_south_rank;
                        dr_south_rank += 1;
                        r
                    }
                    _ => 0,
                };
                let west_col = if dr_flush_side_pipe {
                    x_left_m - 1
                } else {
                    x_dr_west_fluid + col_idx * 2
                };
                let east_col = if dr_flush_side_pipe {
                    x_right_m + mw
                } else {
                    x_dr_east_fluid + col_idx * 2
                };
                for (f_col, xm, count_side, is_west_side) in [
                    (west_col, x_left_m, left_n, true),
                    (east_col, x_right_m, right_n, false),
                ] {
                    fluid_pins.push(FluidPin {
                        track_id,
                        x: f_col,
                        signed_rate: rate * count_side as f64 / n_machines as f64,
                    });
                    fluid_manifolds.push((f_col, xm, count_side, is_west_side, stagger, port));
                }
            }

            let y_bot_min = (bus.y_bus_end() + extra_y_min).max(2);
            let y_bot_max = y_bot_min + 32;
            let seg = router.connect_branch_unified(
                &mut grid,
                &mut bus,
                &belt_spec,
                &ports,
                &lane_shares,
                (num_item_outs >= 2).then_some((x_center_out, branch.item_outputs.as_slice())),
                &fluid_pins,
                &plan.bus_opt.fluid_tracks,
                pipe_span,
                y_bot_min,
                y_bot_max,
                branch_body_height,
                x_branch_start,
                min_right_end,
                branch.index,
            )?;

            let y_entry_top = seg.y_bot + 1;
            // Add +1 buffer row whenever North fluid ports exist so horizontal North spurs
            // sit at `>= seg.y_bot + 2` and can NEVER touch segment pipes on `seg.y_bot`!
            let dr_north_clearance = if dr_north_cnt > 0 { dr_north_cnt + 1 } else { 0 };
            let y_branch_top = y_entry_top + dr_north_clearance;
            let y_branch_bottom = y_branch_top + (left_n as i32) * machine_pitch;
            let right_end = seg.x_right;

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

            let dr_max_in_per_m = branch
                .item_inputs
                .iter()
                .map(|(_, r)| *r / n_machines.max(1) as f64)
                .fold(0.0f64, f64::max);
            let dr_max_out_per_m = branch
                .item_outputs
                .iter()
                .map(|(_, r)| *r / n_machines.max(1) as f64)
                .fold(0.0f64, f64::max);
            let dr_in_arm = if options.belt_stack_size > 1 && dr_max_in_per_m > 13.0
                && let Some(stack_arm) = options.output_inserter_name.as_deref()
            {
                stack_arm
            } else if dr_max_in_per_m > 3.5 {
                fast_arm
            } else {
                short_arm
            };
            let dr_needs_stack_out = dr_max_out_per_m > 13.0
                || branch.item_outputs.iter().any(|(it, _)| {
                    total_produced_by_item.get(it.as_str()).copied().unwrap_or(0.0)
                        > unstacked_lane_cap * 0.85
                });
            let dr_out_arm = if options.belt_stack_size > 1 && dr_needs_stack_out
                && let Some(stack_arm) = options.output_inserter_name.as_deref()
            {
                stack_arm
            } else if dr_max_out_per_m > 3.5 {
                fast_arm
            } else {
                short_arm
            };
            let dr_out_rate = if options.belt_stack_size > 1 && options.output_inserter_name.as_deref() == Some(dr_out_arm) {
                (fluid_ports.arm_rate(dr_out_arm) * 0.70).clamp(4.0, 24.0)
            } else {
                (fluid_ports.arm_rate(dr_out_arm) * 0.48).clamp(2.5, 13.0)
            };
            let dr_extra_out_arms = if !is_direct_drop {
                ((dr_max_out_per_m / dr_out_rate).ceil() as i32).clamp(1, mh)
            } else {
                1
            };

            let dr_in0_per_m = branch
                .item_inputs
                .first()
                .map_or(0.0, |(_, r)| *r / n_machines.max(1) as f64);
            let dr_in1_per_m = branch
                .item_inputs
                .get(1)
                .map_or(0.0, |(_, r)| *r / n_machines.max(1) as f64);
            let dr_in_rate = if options.belt_stack_size > 1
                && options.output_inserter_name.as_deref() == Some(dr_in_arm)
            {
                (fluid_ports.arm_rate(dr_in_arm) * 0.70).clamp(4.0, 24.0)
            } else {
                (fluid_ports.arm_rate(dr_in_arm) * 0.48).clamp(2.5, 13.0)
            };
            let dr_needed_near = (dr_in0_per_m / dr_in_rate).ceil().max(1.0) as usize;
            let dr_la_rate = long_arm
                .map(|la| (fluid_ports.arm_rate(la) * 0.55).clamp(2.0, 3.3))
                .unwrap_or(3.0);
            let dr_needed_far = if west_inputs_count >= 2 {
                (dr_in1_per_m / dr_la_rate).ceil().max(1.0) as usize
            } else {
                0
            };

            // Avoid placing input inserters on rows occupied by West/East side fluid ports (e.g. EM-plant!).
            let dr_left_fluid_rows: Vec<i32> = dr_fluid_bindings
                .iter()
                .filter_map(|(_, p_opt, _)| *p_opt)
                .filter(|p| matches!(p.direction, Direction::West | Direction::East))
                .map(|p| {
                    external_pipe_tile_mirrored(
                        x_left_m,
                        0,
                        mw,
                        mh,
                        Direction::North,
                        false,
                        p,
                    )
                })
                .filter(|((px, _), _)| *px == x_west_ins)
                .map(|((_, py), _)| py)
                .collect();
            let dr_right_fluid_rows: Vec<i32> = dr_fluid_bindings
                .iter()
                .filter_map(|(_, p_opt, _)| *p_opt)
                .filter(|p| matches!(p.direction, Direction::West | Direction::East))
                .map(|p| {
                    external_pipe_tile_mirrored(
                        x_right_m,
                        0,
                        mw,
                        mh,
                        Direction::North,
                        dr_west_mirrorable,
                        p,
                    )
                })
                .filter(|((px, _), _)| *px == x_east_ins)
                .map(|((_, py), _)| py)
                .collect();

            // Place Left column machines + West inputs (parallelized near + far, skipping side fluid ports!) + Left center output inserter.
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
                    let free_rows: Vec<i32> = (0..mh)
                        .filter(|r| !dr_left_fluid_rows.contains(r) && grid.is_free(x_west_ins, my + r))
                        .collect();
                    let mut ri = 0usize;
                    let mut placed_near = 0usize;
                    let mut placed_far = 0usize;
                    if let Some(&r0) = free_rows.get(ri) {
                        grid.place_inserter(dr_in_arm, x_west_ins, my + r0, Direction::West)?;
                        placed_near += 1;
                        ri += 1;
                    }
                    if west_inputs_count >= 2
                        && let Some(&r1) = free_rows.get(ri)
                    {
                        let la = long_arm.ok_or(LayoutError::MissingInserter(2))?;
                        grid.place_inserter(la, x_west_ins, my + r1, Direction::West)?;
                        placed_far += 1;
                        ri += 1;
                    }
                    for &r in &free_rows[ri..] {
                        if placed_far < dr_needed_far {
                            let la = long_arm.ok_or(LayoutError::MissingInserter(2))?;
                            grid.place_inserter(la, x_west_ins, my + r, Direction::West)?;
                            placed_far += 1;
                        } else if placed_near < dr_needed_near {
                            grid.place_inserter(dr_in_arm, x_west_ins, my + r, Direction::West)?;
                            placed_near += 1;
                        }
                    }
                }
                if !is_direct_drop {
                    for dy in 0..dr_extra_out_arms {
                        if grid.is_free(x_left_out_ins, my + dy) {
                            grid.place_inserter(dr_out_arm, x_left_out_ins, my + dy, Direction::West)?;
                        }
                    }
                }
            }

            // Place Right column machines (mirrored!) + East inputs (parallelized near + far, skipping side fluid ports!) + Right center output inserter.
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
                        if dr_west_mirrorable {
                            e.mirror = Some(true);
                        }
                        e.recipe = r_opt;
                        e.recipe_quality = rq;
                        e.quality = mq;
                        e.items = items;
                    },
                )?;
                total_machines += 1;

                if !branch.item_inputs.is_empty() {
                    let free_rows: Vec<i32> = (0..mh)
                        .filter(|r| !dr_right_fluid_rows.contains(r) && grid.is_free(x_east_ins, my + r))
                        .collect();
                    let mut ri = 0usize;
                    let mut placed_near = 0usize;
                    let mut placed_far = 0usize;
                    if let Some(&r0) = free_rows.get(ri) {
                        grid.place_inserter(dr_in_arm, x_east_ins, my + r0, Direction::East)?;
                        placed_near += 1;
                        ri += 1;
                    }
                    if west_inputs_count >= 2
                        && let Some(&r1) = free_rows.get(ri)
                    {
                        let la = long_arm.ok_or(LayoutError::MissingInserter(2))?;
                        grid.place_inserter(la, x_east_ins, my + r1, Direction::East)?;
                        placed_far += 1;
                        ri += 1;
                    }
                    for &r in &free_rows[ri..] {
                        if placed_far < dr_needed_far {
                            let la = long_arm.ok_or(LayoutError::MissingInserter(2))?;
                            grid.place_inserter(la, x_east_ins, my + r, Direction::East)?;
                            placed_far += 1;
                        } else if placed_near < dr_needed_near {
                            grid.place_inserter(dr_in_arm, x_east_ins, my + r, Direction::East)?;
                            placed_near += 1;
                        }
                    }
                }
                if !is_direct_drop {
                    for dy in 0..dr_extra_out_arms {
                        if grid.is_free(x_right_out_ins, my + dy) {
                            grid.place_inserter(dr_out_arm, x_right_out_ins, my + dy, Direction::East)?;
                        }
                    }
                }
            }

            // Place outer input belts (starting directly at `y_entry_top = seg.y_bot + 1`!) + shared center output belt!
            if !branch.item_inputs.is_empty() {
                for y in y_entry_top..y_branch_bottom {
                    grid.place_belt_spec(&belt_spec, x_west_near, y, Direction::South)?;
                    grid.place_belt_spec(&belt_spec, x_east_near, y, Direction::South)?;
                }
                if west_inputs_count >= 2 {
                    for y in y_entry_top..y_branch_bottom {
                        grid.place_belt_spec(&belt_spec, x_west_far, y, Direction::South)?;
                        grid.place_belt_spec(&belt_spec, x_east_far, y, Direction::South)?;
                    }
                }
            }
            for y in y_entry_top..y_branch_bottom {
                grid.place_belt_spec(&belt_spec, x_center_out, y, Direction::North)?;
            }

            // Place fluid manifolds starting right at `y_entry_top`!
            for (f_col, xm, count_side, is_west_side, stagger, port_opt) in fluid_manifolds {
                let manifold_bottom = y_branch_bottom + dr_south_cnt;
                place_fluid_manifold(&mut grid, f_col, y_entry_top, manifold_bottom, pipe_span)?;

                if let Some(port) = port_opt {
                    let is_mirrored = !is_west_side && dr_west_mirrorable;
                    for m_idx in 0..count_side {
                        let my = y_branch_top + (m_idx as i32) * machine_pitch;
                        let ((port_x, base_y), out_dir) = external_pipe_tile_mirrored(
                            xm,
                            my,
                            mw,
                            mh,
                            Direction::North,
                            is_mirrored,
                            port,
                        );
                        if matches!(out_dir, Direction::West | Direction::East) {
                            if f_col == port_x {
                                continue;
                            }
                            if is_west_side {
                                if f_col + 1 == port_x && grid.is_free(port_x, base_y) {
                                    grid.place_pipe(port_x, base_y)?;
                                } else if f_col + 1 < port_x
                                    && (port_x - (f_col + 1)) <= pipe_span
                                    && grid.is_free(f_col + 1, base_y)
                                    && grid.is_free(port_x, base_y)
                                {
                                    grid.place_pipe_to_ground(f_col + 1, base_y, Direction::West)?;
                                    grid.place_pipe_to_ground(port_x, base_y, Direction::East)?;
                                }
                            } else if f_col - 1 == port_x && grid.is_free(port_x, base_y) {
                                grid.place_pipe(port_x, base_y)?;
                            } else if f_col - 1 > port_x
                                && ((f_col - 1) - port_x) <= pipe_span
                                && grid.is_free(f_col - 1, base_y)
                                && grid.is_free(port_x, base_y)
                            {
                                grid.place_pipe_to_ground(f_col - 1, base_y, Direction::East)?;
                                grid.place_pipe_to_ground(port_x, base_y, Direction::West)?;
                            }
                            continue;
                        }
                        let step_y = if out_dir == Direction::North { -1 } else { 1 };
                        for st in 0..stagger {
                            let py = base_y + st * step_y;
                            if grid.is_free(port_x, py) {
                                grid.place_pipe(port_x, py)?;
                            }
                        }
                        let spur_y = base_y + stagger * step_y;
                        if grid.is_free(port_x, spur_y) {
                            grid.place_pipe(port_x, spur_y)?;
                        }
                        if is_west_side {
                            let start_x = f_col + 1;
                            let elbow_adj = port_x - 1;
                            if start_x == elbow_adj && grid.is_free(elbow_adj, spur_y) {
                                grid.place_pipe(elbow_adj, spur_y)?;
                            } else if start_x < elbow_adj
                                && (elbow_adj - start_x) <= pipe_span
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
                                && (dive_x - elbow_adj) <= pipe_span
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

            let (_, pole_h) = pole_footprint(&options.pole_name);
            let place_pole_safe = |grid: &mut GridBuilder, x: i32, y: i32| {
                let in_seg = x >= seg.x_left && x <= seg.x_right;
                if in_seg || (0..pole_h).all(|dy| !bus.is_bus_belt_or_pipe_row(y + dy)) {
                    grid.place_pole_if_free(&options.pole_name, x, y)
                } else {
                    None
                }
            };
            let bridge_x = x_branch_start - 1;
            place_pole_safe(&mut grid, bridge_x, -pole_h);
            for &(gap_y, _) in bus.item_bundle_gaps() {
                let _ = place_pole_safe(&mut grid, bridge_x, gap_y);
            }
            let mut py = -pole_h;
            while py + 6 < y_branch_top {
                py += 6;
                let safe_y = if py < y_entry_top {
                    (py..y_entry_top)
                        .find(|&ry| (0..pole_h).all(|dy| !bus.is_bus_belt_or_pipe_row(ry + dy)))
                        .unwrap_or(y_entry_top)
                } else {
                    py
                };
                let _ = place_pole_safe(&mut grid, bridge_x, safe_y)
                    .or_else(|| place_pole_safe(&mut grid, bridge_x + 1, safe_y));
            }
            place_pole_safe(&mut grid, x_west_ins, y_branch_top - 1);
            place_pole_safe(&mut grid, x_east_ins, y_branch_top - 1);
            if !is_direct_drop {
                place_pole_safe(&mut grid, x_left_out_ins, y_branch_top - 1);
                place_pole_safe(&mut grid, x_right_out_ins, y_branch_top - 1);
            }
            for m_idx in 0..left_n {
                let my = y_branch_top + (m_idx as i32) * machine_pitch;
                let pole_y = if has_fluids || close_packed { my + mh - 1 } else { my + mh };
                place_pole_safe(&mut grid, x_west_ins, pole_y);
                place_pole_safe(&mut grid, x_east_ins, pole_y);
                if is_direct_drop {
                    place_pole_safe(&mut grid, x_left_m + mw - 1, pole_y);
                    place_pole_safe(&mut grid, x_right_m, pole_y);
                } else {
                    place_pole_safe(&mut grid, x_left_out_ins, pole_y);
                    place_pole_safe(&mut grid, x_right_out_ins, pole_y);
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
                rotated: false,
                is_double_row: true,
                used_free_routing: true,
            });
            cursor_x = right_end + 2;
            continue;
        }

        // Inspect exact prototype fluid ports for this machine (honoring Factorio 2.0/2.1 `fluidbox_index`!).
        let fluid_bindings = dr_fluid_bindings;

        let mut north_port_count = 0i32;
        let mut south_port_count = 0i32;
        let mut west_fluid_count = 0i32;
        let mut has_east_side_fluid = false;
        for (_, p_opt, _) in &fluid_bindings {
            if let Some(p) = p_opt {
                match p.direction {
                    Direction::North => north_port_count += 1,
                    Direction::South => south_port_count += 1,
                    Direction::West => west_fluid_count += 1,
                    Direction::East => has_east_side_fluid = true,
                }
            }
        }
        let machine_gap = if close_packed { 0 } else if north_port_count > 0 && south_port_count > 0 { north_port_count + south_port_count + 1 } else { (north_port_count + south_port_count).max(1) };
        let geometry = if let Some(b) = &branch.beacon {
            let gap = if has_fluids || mh < 3 { machine_gap } else { 0 };
            // Older serialized bus plans carry only the vanilla tower count and share.
            let g = b.geometry.or_else(|| metatorio_runtime::beacon_strategy::BeaconRow::new(
                mh, mh + gap, (3, 3), 3, east_available,
            ).for_config(b.count_per_machine, b.share))
                .ok_or_else(|| LayoutError::UnsupportedBeacon(branch.recipe.clone()))?;
            if g.machine_pitch < mh + gap || (g.dual_sided && !east_available)
                || g.beacon_pitch < g.beacon_size.1 || g.beacon_size.1 <= 0 || g.beacon_size.0 <= 0
                || g.radius <= 2 || g.count != b.count_per_machine {
                return Err(LayoutError::UnsupportedBeacon(branch.recipe.clone()));
            }
            Some(g)
        } else {
            None
        };
        let row_arm = many_inputs::woven_arm(branch, fluid_ports, options);
        let machine_pitch = if use_paired_feeds && row_arm.is_some() {
            mh
        } else {
            geometry.map_or(mh + machine_gap, |g| g.machine_pitch)
        };
        let has_east_beacon = geometry.is_some_and(|g| g.dual_sided);
        let beacon_width = geometry.map_or(0, |g| g.beacon_size.0);

        let n_machines = branch.machine_count;
        let beacon_top_overhang = geometry.map_or(0, |g| {
            g.tower_rows(mh, n_machines)
                .into_iter()
                .map(|o| (-o).max(0))
                .max()
                .unwrap_or(0)
        });
        let east_share_clearance = i32::from(!use_paired_feeds && east_inputs_count == 2);
        // Add +1 buffer row whenever North fluid ports exist so horizontal North spurs
        // sit at `>= seg.y_bot + 2` and can NEVER touch segment pipes on `seg.y_bot`!
        let north_fluid_clearance = if north_port_count > 0 {
            north_port_count + 1
        } else {
            0
        };
        let base_top_clearance = north_fluid_clearance
            .max(beacon_top_overhang)
            .max(east_share_clearance);
        let y_bot_min = (bus.y_bus_end() + extra_y_min).max(2);

        // Horizontal geometry of this branch's exclusive X-band.
        let sr_flush_west_pipe = branch.item_inputs.is_empty()
            && west_fluid_count == 1
            && !has_beacon
            && !use_paired_feeds;
        let west_fluid_space = if sr_flush_west_pipe {
            1
        } else if west_fluid_count > 0 {
            west_fluid_count * 2 + 2
        } else {
            0
        };
        let left_tap_margin = if use_paired_feeds {
            8 * (input_count.div_ceil(2) as i32) + 4
        } else if lane_share_west {
            2
        } else {
            1
        };
        let west_beacon_w = beacon_width;

        // Precompute north/south fluid port stagger (independent of X/Y).
        let mut north_stagger_map: Vec<(usize, f64)> = Vec::new();
        let mut south_stagger_map: Vec<(usize, f64)> = Vec::new();
        for (idx, (_, port_opt, _)) in fluid_bindings.iter().enumerate() {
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

        let num_item_outs = branch.item_outputs.len();
        let east_fluid_count = fluid_bindings
            .iter()
            .filter(|(_, p, _)| p.is_none_or(|pd| pd.direction != Direction::West))
            .count() as i32;

        // Check if this branch can share the previous branch's East beacon column.
        let mut share_prev_beacon_x = if let (Some(prev), Some(bc), Some(g)) =
            (&prev_east_beacon, &branch.beacon, geometry)
        {
            let cur_beacon_ys: Vec<i32> = g
                .tower_rows(mh, n_machines)
                .into_iter()
                .map(|o| prev.y_branch_top + o)
                .collect();
            let target_y_bot = prev.y_branch_top - 1 - base_top_clearance;
            let shared_west_near_belt = prev.x + g.beacon_size.0;
            let min_needed_x = shared_west_near_belt - i32::from(lane_share_west);
            let can_share = !use_paired_feeds
                && west_fluid_count == 0
                && west_belt_count <= 1
                && prev.beacon == bc.beacon
                && prev.quality == bc.quality
                && prev.modules == bc.modules_per_beacon
                && prev.size == g.beacon_size
                && prev.ys == cur_beacon_ys
                && target_y_bot >= y_bot_min
                && min_needed_x > router.prev_right();
            can_share.then_some((prev.x, prev.y_branch_top, target_y_bot))
        } else {
            None
        };

        // Helper closure to compute X geometry, collect all terminals, and run the unified segment router.
        // If beacon-sharing was attempted and its fixed `y_bot_max` proved too tight, retry unshared cleanly.
        let mut attempts = 0usize;
        let (
            x_branch_start,
            x_west_beacon,
            x_machine,
            x_west_ins,
            x_west_near_belt,
            x_west_far_belt,
            x_east_ins,
            x_east_out_belt,
            x_east_far_belt,
            has_east_far_belt,
            feeds,
            fluid_manifolds,
            top_clearance,
            branch_body_right,
            seg,
            shared_y_branch_top,
        ) = loop {
            attempts += 1;
            ports.clear();
            lane_shares.clear();
            fluid_pins.clear();

            let shared_x = share_prev_beacon_x.map(|(sx, _, _)| sx);
            let x_branch_start = if let Some(sx) = shared_x {
                sx + west_beacon_w
            } else {
                cursor_x
            };
            let x_west_fluid_start =
                x_branch_start + if shared_x.is_some() { 0 } else { left_tap_margin };
            let x_west_beacon = shared_x.unwrap_or(x_west_fluid_start + west_fluid_space);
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

            let fluid_manifold_x = if use_paired_feeds {
                x_east_out_belt + mh + 2
            } else if has_east_far_belt && east_inputs_count >= 2 {
                // Leave room for the East opposing T-merge at `shared_x = x_east_far_belt + 1` (East arm at `+2`).
                x_east_far_belt + 4
            } else if has_east_far_belt {
                x_east_far_belt + 2
            } else if !branch.item_outputs.is_empty() {
                x_east_out_belt + 2
            } else {
                x_machine + mw + 2
            };

            let feeds = if use_paired_feeds {
                let blocked: Vec<_> = fluid_bindings
                    .iter()
                    .filter_map(|(_, p, _)| {
                        let p = p.as_ref()?;
                        let ((_, y), side) =
                            external_pipe_tile(x_machine, 0, mw, mh, Direction::North, p);
                        Some((side, y))
                    })
                    .collect();
                Some(many_inputs::Feeds::new(
                    branch,
                    x_machine,
                    x_east_out_belt,
                    &blocked,
                    (west_fluid_count > 0).then_some(x_west_fluid_start),
                    (east_fluid_count > 0).then_some(fluid_manifold_x + 2 * (east_fluid_count - 1)),
                    row_arm.map(|(_, n)| n),
                )?)
            } else {
                None
            };

            let top_clearance = base_top_clearance
                .max(feeds.as_ref().map_or(0, |f| f.min_clearance()));

            // Collect solid item terminals (inputs, lane-shared opposing T-merges, paired feeds, single output).
            if !use_paired_feeds {
                if lane_share_west {
                    if let Some(lanes) = west_lane_flows(branch) {
                        lane_shares.push(LaneSharePort {
                            shared_x: x_west_near_belt,
                            lanes,
                        });
                    }
                } else {
                    if let Some((item0, rate0)) = branch.item_inputs.first() {
                        ports.push(ItemPort {
                            item: item0,
                            rate: -*rate0,
                            x: x_west_near_belt,
                        });
                    }
                    if let Some((item1, rate1)) = branch.item_inputs.get(1) {
                        ports.push(ItemPort {
                            item: item1,
                            rate: -*rate1,
                            x: x_west_far_belt,
                        });
                    }
                }

                if let [_, _, west, east, ..] = branch.item_inputs.as_slice() {
                    lane_shares.push(LaneSharePort::southbound(x_east_far_belt + 1, west, east));
                } else if let Some((item2, rate2)) = branch.item_inputs.get(2) {
                    ports.push(ItemPort {
                        item: item2,
                        rate: -*rate2,
                        x: x_east_far_belt,
                    });
                }
            }
            if let Some(feeds) = &feeds {
                ports.extend(feeds.ports(branch));
            }
            if num_item_outs == 1 {
                let (item, rate) = &branch.item_outputs[0];
                ports.push(ItemPort {
                    item,
                    rate: *rate,
                    x: x_east_out_belt,
                });
            }

            // Collect fluid manifold pins for unified pipe + belt routing.
            let mut east_fluid_col = fluid_manifold_x;
            let mut west_fluid_col = x_west_fluid_start;
            let mut fluid_manifolds = Vec::new();
            for (b_idx, (fluid_name, port_opt, signed_rate)) in fluid_bindings.iter().enumerate() {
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
                    fluid_pins.push(FluidPin {
                        track_id: f_tid,
                        x: f_col,
                        signed_rate: *signed_rate,
                    });
                    fluid_manifolds.push((b_idx, *port_opt, f_col));
                }
            }

            let mut branch_body_right = x_machine + mw - 1;
            if !branch.item_outputs.is_empty() {
                branch_body_right = branch_body_right.max(x_east_out_belt);
            }
            if has_east_far_belt {
                branch_body_right =
                    branch_body_right.max(x_east_far_belt + i32::from(east_inputs_count >= 2));
            }
            if has_east_beacon {
                branch_body_right = branch_body_right.max(x_machine + mw + 2 + beacon_width - 1);
            }
            if east_fluid_count > 0 {
                branch_body_right = branch_body_right.max(east_fluid_col - 1);
            }
            if let Some(feeds) = &feeds {
                branch_body_right = branch_body_right.max(feeds.right());
            }

            // Keep segment right bound tight (especially when `has_east_beacon` so the next branch can share it!).
            let min_right_end = if has_east_beacon {
                x_east_out_belt + 1
            } else {
                branch_body_right + 1
            };
            let branch_body_height =
                top_clearance + (n_machines as i32) * machine_pitch + south_port_count;
            let y_bot_max = share_prev_beacon_x
                .map_or(y_bot_min + 36, |(_, _, target_y_bot)| target_y_bot);

            match router.connect_branch_unified(
                &mut grid,
                &mut bus,
                &belt_spec,
                &ports,
                &lane_shares,
                (num_item_outs >= 2).then_some((x_east_out_belt, branch.item_outputs.as_slice())),
                &fluid_pins,
                &plan.bus_opt.fluid_tracks,
                pipe_span,
                y_bot_min,
                y_bot_max,
                branch_body_height,
                x_branch_start,
                min_right_end,
                branch.index,
            ) {
                Ok(seg) => {
                    break (
                        x_branch_start,
                        x_west_beacon,
                        x_machine,
                        x_west_ins,
                        x_west_near_belt,
                        x_west_far_belt,
                        x_east_ins,
                        x_east_out_belt,
                        x_east_far_belt,
                        has_east_far_belt,
                        feeds,
                        fluid_manifolds,
                        top_clearance,
                        branch_body_right,
                        seg,
                        share_prev_beacon_x.map(|(_, prev_top, _)| prev_top),
                    );
                }
                Err(_) if share_prev_beacon_x.is_some() && attempts == 1 => {
                    share_prev_beacon_x = None;
                    continue;
                }
                Err(e) => return Err(e),
            }
        };

        let y_entry_top = seg.y_bot + 1;
        for port in &lane_shares {
            port.record(seg.y_bot, &grid, belt_spec.items_per_sec, &mut mixed_belt_inputs)?;
        }
        let y_branch_top = shared_y_branch_top.unwrap_or(y_entry_top + top_clearance);
        let y_branch_bottom = y_branch_top + (n_machines as i32) * machine_pitch;
        let x_branch_end = seg.x_right.max(branch_body_right);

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
            let in_ins_name = if options.belt_stack_size > 1 && max_in_per_m > 13.0
                && let Some(stack_arm) = options.output_inserter_name.as_deref()
            {
                stack_arm
            } else if max_in_per_m > 3.5 {
                fast_arm
            } else {
                short_arm
            };
            let needs_stack_out = max_out_per_m > 13.0
                || branch.item_outputs.iter().any(|(it, _)| {
                    total_produced_by_item.get(it.as_str()).copied().unwrap_or(0.0)
                        > unstacked_lane_cap * 0.85
                });
            let out_ins_name = if options.belt_stack_size > 1 && needs_stack_out
                && let Some(stack_arm) = options.output_inserter_name.as_deref()
            {
                stack_arm
            } else if use_paired_feeds || max_out_per_m > 3.5 {
                fast_arm
            } else {
                short_arm
            };

            // Realistic belt<->machine single-arm throughput from prototype rotation/stack speed:
            // chest-to-chest `arm_rate` is ~2x faster than belt-to-machine pickup/drop on 1-high belts.
            let in_belt_rate = if options.belt_stack_size > 1 {
                (fluid_ports.arm_rate(in_ins_name) * 0.70).clamp(4.0, 24.0)
            } else {
                (fluid_ports.arm_rate(in_ins_name) * 0.48).clamp(2.5, 13.0)
            };
            let out_belt_rate = if options.belt_stack_size > 1
                && options.output_inserter_name.as_deref() == Some(out_ins_name)
            {
                (fluid_ports.arm_rate(out_ins_name) * 0.70).clamp(4.0, 24.0)
            } else {
                (fluid_ports.arm_rate(out_ins_name) * 0.48).clamp(2.5, 13.0)
            };
            let west_sum_per_m: f64 = branch
                .item_inputs
                .iter()
                .take(west_inputs_count)
                .map(|(_, r)| *r / n_machines.max(1) as f64)
                .sum();
            let out_sum_per_m: f64 = branch
                .item_outputs
                .iter()
                .map(|(_, r)| *r / n_machines.max(1) as f64)
                .sum();
            // Avoid placing extra parallel arms on rows occupied by West/East side fluid ports.
            let west_fluid_rows: Vec<i32> = branch
                .fluid_inputs
                .iter()
                .enumerate()
                .filter_map(|(fi, (fnm, _))| {
                    fluid_ports.input_port_for_recipe(&branch.machine, &branch.recipe, fnm, fi)
                })
                .chain(
                    branch
                        .fluid_outputs
                        .iter()
                        .enumerate()
                        .filter_map(|(fi, (fnm, _))| {
                            fluid_ports.output_port_for_recipe(
                                &branch.machine,
                                &branch.recipe,
                                fnm,
                                fi,
                            )
                        }),
                )
                .filter(|p| p.direction == Direction::West)
                .map(|p| {
                    crate::fluid_ports::external_pipe_tile(
                        x_machine,
                        my,
                        mw,
                        mh,
                        Direction::North,
                        p,
                    )
                    .0
                    .1 - my
                })
                .collect();

            // Reserve `r = mh - 1` for an electric pole on multi-machine close-packed beaconed rows (`machine_pitch == mh`)!
            let reserve_pole_row = (n_machines > 1 && machine_pitch == mh && has_beacon && m_idx % 2 == 0).then_some(mh - 1);

            // West input inserters (parallelize BOTH near and far arms separately on free non-fluid rows!).
            if !use_paired_feeds && !branch.item_inputs.is_empty() {
                let free_west_rows: Vec<i32> = (0..mh)
                    .filter(|r| {
                        !west_fluid_rows.contains(r)
                            && reserve_pole_row != Some(*r)
                            && grid.is_free(x_west_ins, my + r)
                    })
                    .collect();
                let mut ri = 0usize;
                let mut placed_west_near = 0usize;
                let mut placed_west_far = 0usize;
                let needed_west_near;
                let needed_west_far;
                if let Some(&r0) = free_west_rows.get(ri) {
                    grid.place_inserter(in_ins_name, x_west_ins, my + r0, Direction::West)?;
                    placed_west_near += 1;
                    ri += 1;
                }
                if west_inputs_count >= 2 && !lane_share_west {
                    let la = long_arm.ok_or(LayoutError::MissingInserter(2))?;
                    if let Some(&r1) = free_west_rows.get(ri) {
                        grid.place_inserter(la, x_west_ins, my + r1, Direction::West)?;
                        placed_west_far += 1;
                        ri += 1;
                    }
                    let item0_per_m = branch.item_inputs[0].1 / n_machines.max(1) as f64;
                    let item1_per_m = branch.item_inputs[1].1 / n_machines.max(1) as f64;
                    let la_rate = (fluid_ports.arm_rate(la) * 0.55).clamp(2.0, 3.3);
                    needed_west_near = (item0_per_m / in_belt_rate).ceil().max(1.0) as usize;
                    needed_west_far = (item1_per_m / la_rate).ceil().max(1.0) as usize;
                } else if lane_share_west {
                    if let Some(&r1) = free_west_rows.get(ri) {
                        grid.place_inserter(in_ins_name, x_west_ins, my + r1, Direction::West)?;
                        placed_west_near += 1;
                        ri += 1;
                    }
                    needed_west_near = (west_sum_per_m / in_belt_rate).ceil().max(1.0) as usize;
                    needed_west_far = 0;
                } else {
                    needed_west_near = (west_sum_per_m / in_belt_rate).ceil().max(1.0) as usize;
                    needed_west_far = 0;
                }
                for &r in &free_west_rows[ri..] {
                    if placed_west_far < needed_west_far {
                        let la = long_arm.ok_or(LayoutError::MissingInserter(2))?;
                        grid.place_inserter(la, x_west_ins, my + r, Direction::West)?;
                        placed_west_far += 1;
                    } else if placed_west_near < needed_west_near {
                        grid.place_inserter(in_ins_name, x_west_ins, my + r, Direction::West)?;
                        placed_west_near += 1;
                    }
                }
            }

            // East output inserters (SKIP for direct-drop `recycler`; FILTERED on `spoil_result` for spoil buffers;
            // automatically parallelize up to `needed_out` arms on free rows when single-arm belt drop caps out!).
            if !branch.item_outputs.is_empty() && !is_direct_drop {
                if is_spoil_buffer {
                    grid.place_filtered_inserter(
                        out_ins_name,
                        x_east_ins,
                        my,
                        Direction::West,
                        &branch.item_outputs[0].0,
                    )?;
                } else {
                    let output_row = feeds.as_ref().map_or(0, |f| f.output_row(m_idx, mh));
                    grid.place_inserter(
                        out_ins_name,
                        x_east_ins,
                        my + output_row,
                        Direction::West,
                    )?;
                    let east_in_reserved = if !use_paired_feeds && has_east_far_belt {
                        Some(if has_east_side_fluid && mh >= 4 { 2 } else { 1 })
                    } else {
                        None
                    };
                    let needed_out = (out_sum_per_m / out_belt_rate).ceil().max(1.0) as usize;
                    let mut placed_out = 1usize;
                    if !has_east_side_fluid {
                        for r in 0..mh {
                            if placed_out >= needed_out {
                                break;
                            }
                            if r == output_row
                                || east_in_reserved == Some(r)
                                || reserve_pole_row == Some(r)
                                || !grid.is_free(x_east_ins, my + r)
                            {
                                continue;
                            }
                            grid.place_inserter(out_ins_name, x_east_ins, my + r, Direction::West)?;
                            placed_out += 1;
                        }
                    }
                }
            }

            // East far input inserters (automatically parallelize `long-handed-inserter`s when rate exceeds 1 arm!).
            if !use_paired_feeds && has_east_far_belt {
                let la = long_arm.ok_or(LayoutError::MissingInserter(2))?;
                let east_in_row = if has_east_side_fluid && mh >= 4 {
                    my + 2
                } else {
                    my + 1
                };
                grid.place_inserter(la, x_east_ins, east_in_row, Direction::East)?;
                let east_sum_per_m: f64 = branch
                    .item_inputs
                    .iter()
                    .skip(2)
                    .map(|(_, r)| *r / n_machines.max(1) as f64)
                    .sum();
                let la_rate = (fluid_ports.arm_rate(la) * 0.55).clamp(2.0, 3.3);
                let needed_la = (east_sum_per_m / la_rate).ceil().max(1.0) as usize;
                let mut placed_la = 1usize;
                for r in 0..mh {
                    if placed_la >= needed_la {
                        break;
                    }
                    let ry = my + r;
                    if ry == east_in_row
                        || reserve_pole_row == Some(r)
                        || !grid.is_free(x_east_ins, ry)
                    {
                        continue;
                    }
                    grid.place_inserter(la, x_east_ins, ry, Direction::East)?;
                    placed_la += 1;
                }
            }
        }

        // 2. Place branch solid belts starting directly at `y_entry_top = seg.y_bot + 1`!
        if !use_paired_feeds && !branch.item_inputs.is_empty() {
            for y in y_entry_top..y_branch_bottom {
                grid.place_belt_spec(&belt_spec, x_west_near_belt, y, Direction::South)?;
            }
            if west_inputs_count >= 2 && !lane_share_west {
                for y in y_entry_top..y_branch_bottom {
                    grid.place_belt_spec(&belt_spec, x_west_far_belt, y, Direction::South)?;
                }
            }
        }
        if !branch.item_outputs.is_empty() {
            let out_end = if use_paired_feeds {
                y_branch_top
            } else {
                y_branch_bottom
            };
            for y in y_entry_top..out_end {
                grid.place_belt_spec(&belt_spec, x_east_out_belt, y, Direction::North)?;
            }
        }
        if !use_paired_feeds && has_east_far_belt {
            if east_inputs_count >= 2 {
                // 1-tile West turn from `LaneSharePort` (`x_east_far_belt + 1`) into `x_east_far_belt`!
                grid.place_belt_spec(&belt_spec, x_east_far_belt + 1, y_entry_top, Direction::West)?;
            }
            for y in y_entry_top..y_branch_bottom {
                grid.place_belt_spec(&belt_spec, x_east_far_belt, y, Direction::South)?;
            }
        }

        // 3. Place Beacons if configured (reusing previous branch's East beacon column when shared!).
        let mut branch_beacon_count = 0usize;
        let mut new_east_beacon: Option<PrevEastBeaconCol> = None;
        if let (Some(bc), Some(g)) = (&branch.beacon, geometry) {
            let items = build_module_insert_plans(&bc.modules_per_beacon, INVENTORY_BEACON_MODULES);
            let quality = (!bc.quality.is_empty() && bc.quality != "normal").then(|| bc.quality.clone());
            let mut east_ys = Vec::new();
            for offset in g.tower_rows(mh, n_machines) {
                let y = y_branch_top + offset;
                if has_east_beacon {
                    east_ys.push(y);
                }
                let west_opt = share_prev_beacon_x.is_none().then_some(x_west_beacon);
                let east_opt = has_east_beacon.then_some(x_machine + mw + 2);
                for x in west_opt.into_iter().chain(east_opt) {
                    grid.place_rect(&bc.beacon, x, y, g.beacon_size.0, g.beacon_size.1, None, |e| {
                        e.quality = quality.clone();
                        e.items = items.clone();
                    })?;
                    branch_beacon_count += 1;
                }
            }
            if has_east_beacon && !east_ys.is_empty() {
                new_east_beacon = Some(PrevEastBeaconCol {
                    x: x_machine + mw + 2,
                    beacon: bc.beacon.clone(),
                    quality: bc.quality.clone(),
                    modules: bc.modules_per_beacon.clone(),
                    size: g.beacon_size,
                    ys: east_ys,
                    y_branch_top,
                });
            }
        }
        prev_east_beacon = new_east_beacon;
        total_beacons += branch_beacon_count;

        // 4. Route paired feeds (5+ input recipes) starting directly at `y_entry_top`!
        if let Some(feeds) = &feeds {
            feeds.route(
                &mut grid,
                &belt_spec,
                branch,
                x_machine,
                x_east_out_belt,
                y_entry_top,
                y_branch_top,
                machine_pitch,
                fast_arm,
                row_arm,
            )?;
            for port in feeds.shared_inputs(branch) {
                port.record(y_entry_top + 1, &grid, belt_spec.items_per_sec, &mut mixed_belt_inputs)?;
            }
        }

        // 5. Place fluid manifolds starting directly at `y_entry_top` + connect machine fluid ports!
        for (b_idx, port_opt, f_col) in fluid_manifolds {
            let manifold_bottom = y_branch_bottom + south_port_count;
            place_fluid_manifold(&mut grid, f_col, y_entry_top, manifold_bottom, pipe_span)?;

            if let Some(port) = port_opt {
                let stagger = port_stagger[b_idx];
                for m_idx in 0..n_machines {
                    let my = y_branch_top + (m_idx as i32) * machine_pitch;
                    let ((port_x, base_y), out_dir) =
                        external_pipe_tile(x_machine, my, mw, mh, Direction::North, port);
                    match out_dir {
                        Direction::West => {
                            let start_x = f_col + 1;
                            if start_x == port_x {
                                if grid.is_free(port_x, base_y) {
                                    grid.place_pipe(port_x, base_y)?;
                                }
                            } else if start_x < port_x
                                && (port_x - start_x) <= pipe_span
                                && grid.is_free(start_x, base_y)
                                && grid.is_free(port_x, base_y)
                            {
                                grid.place_pipe_to_ground(start_x, base_y, Direction::West)?;
                                grid.place_pipe_to_ground(port_x, base_y, Direction::East)?;
                            }
                        }
                        Direction::East => {
                            let dive_x = f_col - 1;
                            if dive_x == port_x {
                                if grid.is_free(port_x, base_y) {
                                    grid.place_pipe(port_x, base_y)?;
                                }
                            } else if dive_x > port_x
                                && (dive_x - port_x) <= pipe_span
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
                                while cx - elbow_adj > pipe_span {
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

        // 6. Place electric poles to guarantee 100% power coverage + 1 connected power grid!
        // NEVER place poles on inter-segment bus belt/fluid rows before `bus.finalize()`!
        let (_, pole_h) = pole_footprint(&options.pole_name);
        let place_pole_safe = |grid: &mut GridBuilder, x: i32, y: i32| {
            let in_seg = x >= seg.x_left && x <= seg.x_right;
            if in_seg || (0..pole_h).all(|dy| !bus.is_bus_belt_or_pipe_row(y + dy)) {
                grid.place_pole_if_free(&options.pole_name, x, y)
            } else {
                None
            }
        };
        let bridge_x = x_branch_start - 1;
        place_pole_safe(&mut grid, bridge_x, -pole_h);
        for &(gap_y, _) in bus.item_bundle_gaps() {
            let _ = place_pole_safe(&mut grid, bridge_x, gap_y);
        }
        let mut py = -pole_h;
        while py + 6 < y_branch_top {
            py += 6;
            let safe_y = if py < y_entry_top {
                (py..y_entry_top)
                    .find(|&ry| (0..pole_h).all(|dy| !bus.is_bus_belt_or_pipe_row(ry + dy)))
                    .unwrap_or(y_entry_top)
            } else {
                py
            };
            let _ = place_pole_safe(&mut grid, bridge_x, safe_y)
                .or_else(|| place_pole_safe(&mut grid, bridge_x - 1, safe_y))
                .or_else(|| place_pole_safe(&mut grid, bridge_x + 1, safe_y));
        }
        let _ = place_pole_safe(&mut grid, bridge_x, y_branch_top - 1)
            .or_else(|| place_pole_safe(&mut grid, bridge_x, y_branch_top - 2));
        let mut hx = bridge_x;
        while hx + 5 < x_west_ins {
            hx += 5;
            let _ = place_pole_safe(&mut grid, hx, y_branch_top - 1)
                .or_else(|| place_pole_safe(&mut grid, hx + 1, y_branch_top - 1))
                .or_else(|| place_pole_safe(&mut grid, hx - 1, y_branch_top - 1))
                .or_else(|| place_pole_safe(&mut grid, hx, y_branch_top - 2));
        }
        let _ = place_pole_safe(&mut grid, x_west_ins, y_branch_top - 1)
            .or_else(|| place_pole_safe(&mut grid, x_west_ins, y_branch_top - 2));

        let east_pole_col = if is_direct_drop {
            x_east_out_belt + 1
        } else {
            x_east_ins
        };
        for m_idx in 0..n_machines {
            let my = y_branch_top + (m_idx as i32) * machine_pitch;
            if use_paired_feeds {
                for x in [x_west_ins, east_pole_col] {
                    place_pole_safe(&mut grid, x, my + mh);
                }
                place_pole_safe(&mut grid, x_west_ins, my + 1);
                place_pole_safe(&mut grid, east_pole_col, my + 1);
            }
            if has_fluids {
                place_pole_safe(&mut grid, x_west_ins, my + mh - 1);
                place_pole_safe(&mut grid, east_pole_col, my + mh - 1);
                if mh >= 4 {
                    let _ = place_pole_safe(&mut grid, x_west_ins, my + 1)
                        .or_else(|| place_pole_safe(&mut grid, x_west_ins, my + 2))
                        .or_else(|| place_pole_safe(&mut grid, x_west_ins, my + 3));
                    let _ = place_pole_safe(&mut grid, east_pole_col, my + 1)
                        .or_else(|| place_pole_safe(&mut grid, east_pole_col, my + 2))
                        .or_else(|| place_pole_safe(&mut grid, east_pole_col, my + 3));
                }
            } else {
                let gap_y = my + mh - i32::from(machine_pitch == mh);
                place_pole_safe(&mut grid, x_west_ins, gap_y);
                place_pole_safe(&mut grid, east_pole_col, gap_y);
            }
        }
        if !has_fluids {
            place_pole_safe(&mut grid, east_pole_col, y_branch_top - 1);
        } else {
            let _ = place_pole_safe(&mut grid, east_pole_col, y_branch_top + mh - 1);
            let _ = place_pole_safe(&mut grid, x_west_ins, y_branch_top + mh - 1);
        }

        branch_summaries.push(BranchLayoutSummary {
            recipe: branch.recipe.clone(),
            machine: branch.machine.clone(),
            machine_count: n_machines,
            exact_machines: branch.exact_machines,
            beacon_count: branch_beacon_count,
            x_start: x_branch_start,
            x_end: x_branch_end,
            rotated: false,
            is_double_row: false,
            used_free_routing: true,
        });

        cursor_x = x_branch_end + 2;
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
        &plan.external_fluids,
        &options.pole_name,
    )?;

    // 10. Horizontal Main Bus power backbone above `y = 0` (at `-ph` so 2x2 poles stay clear of row 0).
    let (_, pole_h) = pole_footprint(&options.pole_name);
    let mut bx = 0;
    while bx <= x_bus_end {
        grid.place_pole_if_free(&options.pole_name, bx, -pole_h);
        bx += ((options.pole_wire_reach - 1.5).floor() as i32).max(4);
    }

    ensure_all_electric_covered(&mut grid, options);
    bridge_power_grid_components(&mut grid, &options.pole_name, options.pole_wire_reach);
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
    let mut description = format!(
        "Auto-generated by metatorio-blueprint (Factorio 2.1) | {} branches, {} machines, {} packed bus rows",
        plan.branches.len(),
        total_machines,
        packed_item_rows + packed_fluid_rows
    );
    if !plan.cold_start_loops.is_empty() {
        let hints: Vec<String> = plan
            .cold_start_loops
            .iter()
            .map(|l| format!("{} (seed: {})", l.recipes.join(" <-> "), l.suggested_seed))
            .collect();
        description.push_str(&format!("\nCold-start loops: {}", hints.join("; ")));
    }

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
        mixed_belt_inputs,
        bus_fluid_lanes,
        branch_layouts: branch_summaries,
        compaction: None,
        routing_fallback: None,
        bounding_box: (min_x, min_y, max_x, max_y),
    };

    Ok((blueprint, report))
}

pub(crate) fn build_pole_mst_wires(poles: &[(u32, i32, i32)], max_reach: f64) -> Vec<[u32; 4]> {
    // Prim's algorithm retains the best reachable parent for each unvisited pole.
    // Repacking can try several pole arrangements, so avoid rescanning all visited
    // parents at every step. Start another tree if this candidate is disconnected.
    let n = poles.len();
    let mut visited = vec![false; n];
    let mut best: Vec<Option<(i64, usize)>> = vec![None; n];
    let mut wires = Vec::with_capacity(n.saturating_sub(1));
    let limit = max_reach * max_reach + 1e-6;
    for root in 0..n {
        if visited[root] {
            continue;
        }
        let mut u = root;
        loop {
            visited[u] = true;
            let mut next = None;
            for v in 0..n {
                if visited[v] {
                    continue;
                }
                let dx = i64::from(poles[u].1) - i64::from(poles[v].1);
                let dy = i64::from(poles[u].2) - i64::from(poles[v].2);
                let dist = dx * dx + dy * dy;
                if dist as f64 <= limit && best[v].is_none_or(|old| (dist, u) < old) {
                    best[v] = Some((dist, u));
                }
                if let Some((d, parent)) = best[v]
                    && next.is_none_or(|old| (d, parent, v) < old)
                {
                    next = Some((d, parent, v));
                }
            }
            let Some((_, parent, v)) = next else { break };
            wires.push([
                poles[parent].0,
                WIRE_CONNECTOR_POLE_COPPER,
                poles[v].0,
                WIRE_CONNECTOR_POLE_COPPER,
            ]);
            u = v;
        }
    }
    wires
}

fn ensure_all_electric_covered(
    grid: &mut GridBuilder,
    options: &LayoutOptions,
) {
    let (pw, ph) = pole_footprint(&options.pole_name);
    // 1x1 poles (medium/small) have half-tile supply distance (3.5/2.5), while 2x2 poles
    // (substation/big-electric-pole) have integer supply distance (9.0/2.0) around their 2x2 center!
    let r = if pw == 1 {
        options.pole_supply_radius as f64 + 0.5
    } else {
        options.pole_supply_radius as f64
    };
    let is_electric = |name: &str| {
        name.starts_with("assembling-machine")
            || name == "electric-furnace"
            || name == "chemical-plant"
            || name == "oil-refinery"
            || name == "foundry"
            || name == "electromagnetic-plant"
            || name == "cryogenic-plant"
            || name == "centrifuge"
            || name == "recycler"
            || name == "beacon"
            || name == "pump"
            || name.ends_with("inserter")
    };
    let consumers: Vec<(i32, i32, i32, i32)> = grid
        .entities
        .iter()
        .filter(|e| is_electric(&e.name))
        .map(|e| {
            let sz = crate::verify::entity_size(e);
            crate::verify::top_left(e, sz)
        })
        .collect();
    for (tx, ty, w, h) in consumers {
        let ex0 = tx as f64;
        let ey0 = ty as f64;
        let ex1 = (tx + w) as f64;
        let ey1 = (ty + h) as f64;
        let covered = grid.poles.iter().any(|&(_, px, py)| {
            let pcx = px as f64 + pw as f64 / 2.0;
            let pcy = py as f64 + ph as f64 / 2.0;
            (pcx - r) < ex1 && (pcx + r) > ex0 && (pcy - r) < ey1 && (pcy + r) > ey0
        });
        if covered {
            continue;
        }
        let cx = tx + w / 2;
        let cy = ty + h / 2;
        let max_rad = options.pole_supply_radius + w.max(h) + 2;
        'find_spot: for rad in 1..=max_rad {
            for dy in -rad..=rad {
                for dx in -rad..=rad {
                    if dx.abs().max(dy.abs()) != rad {
                        continue;
                    }
                    let px = cx + dx;
                    let py = cy + dy;
                    let pcx = px as f64 + pw as f64 / 2.0;
                    let pcy = py as f64 + ph as f64 / 2.0;
                    if (pcx - r) < ex1
                        && (pcx + r) > ex0
                        && (pcy - r) < ey1
                        && (pcy + r) > ey0
                        && grid.place_pole_if_free(&options.pole_name, px, py).is_some()
                    {
                        break 'find_spot;
                    }
                }
            }
        }
    }
}

fn bridge_power_grid_components(grid: &mut GridBuilder, pole_name: &str, wire_reach: f64) {
    let reach_sq = wire_reach * wire_reach + 1e-6;
    for _ in 0..64 {
        let n = grid.poles.len();
        if n <= 1 {
            return;
        }
        let mut parent: Vec<usize> = (0..n).collect();
        fn find(p: &mut [usize], mut x: usize) -> usize {
            while p[x] != x {
                p[x] = p[p[x]];
                x = p[x];
            }
            x
        }
        for i in 0..n {
            for j in (i + 1)..n {
                let dx = (grid.poles[i].1 - grid.poles[j].1) as f64;
                let dy = (grid.poles[i].2 - grid.poles[j].2) as f64;
                if dx * dx + dy * dy <= reach_sq {
                    let ri = find(&mut parent, i);
                    let rj = find(&mut parent, j);
                    if ri != rj {
                        parent[ri] = rj;
                    }
                }
            }
        }
        let mut best: Option<(f64, (i32, i32), (i32, i32))> = None;
        for i in 0..n {
            let ri = find(&mut parent, i);
            for j in (i + 1)..n {
                if ri != find(&mut parent, j) {
                    let dx = (grid.poles[i].1 - grid.poles[j].1) as f64;
                    let dy = (grid.poles[i].2 - grid.poles[j].2) as f64;
                    let d2 = dx * dx + dy * dy;
                    if best.is_none_or(|(bd, _, _)| d2 < bd) {
                        best = Some((d2, (grid.poles[i].1, grid.poles[i].2), (grid.poles[j].1, grid.poles[j].2)));
                    }
                }
            }
        }
        let Some((d2, a, b)) = best else {
            return;
        };
        let dist = d2.sqrt();
        let step = (wire_reach - 1.0).max(2.0).min(dist * 0.5);
        let tx = a.0 + (((b.0 - a.0) as f64) * (step / dist)).round() as i32;
        let ty = a.1 + (((b.1 - a.1) as f64) * (step / dist)).round() as i32;
        let mut placed = false;
        'search: for r in 0..=4i32 {
            for dy in -r..=r {
                for dx in -r..=r {
                    if dx.abs().max(dy.abs()) != r {
                        continue;
                    }
                    let px = tx + dx;
                    let py = ty + dy;
                    let da2 = ((px - a.0) as f64).powi(2) + ((py - a.1) as f64).powi(2);
                    let db2 = ((px - b.0) as f64).powi(2) + ((py - b.1) as f64).powi(2);
                    if da2 <= reach_sq && db2 < d2 - 1.0 && grid.place_pole_if_free(pole_name, px, py).is_some() {
                        placed = true;
                        break 'search;
                    }
                }
            }
        }
        if !placed {
            return;
        }
    }
}
