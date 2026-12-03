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
}

#[path = "item_routing.rs"]
mod item_routing;
use item_routing::{FIRST_JOG_ROW, ItemPort, ItemRouter, JOG_ROW_PITCH};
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
    ItemTopology(String),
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
                write!(f, "could not connect the folded filter splitter exits")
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
            Self::ItemTopology(error) => write!(f, "item transport verification failed: {error}"),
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

    pub(crate) fn reserve_unused_outlet(&mut self, x: i32, y: i32) {
        self.unused_outlets.insert((x, y));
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

    pub(crate) fn place_horiz_filter_splitter_spec(
        &mut self,
        spec: &BeltSpec,
        x: i32,
        y: i32,
        dir: Direction,
        output_priority: Option<&str>,
        filter: Option<SignalId>,
    ) -> Result<u32, LayoutError> {
        self.place_rect(&spec.splitter_name, x, y, 1, 2, Some(dir), |e| {
            e.output_priority = output_priority.map(str::to_string);
            e.filter = filter;
        })
    }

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

fn connect_fluid_column(
    grid: &mut GridBuilder,
    bus: &mut BusFabric,
    track: &BusTrack,
    x: i32,
    rate: f64,
    local_top: i32,
    pipe_span: i32,
    isolated_taps: bool,
) -> Result<(), LayoutError> {
    bus.tap_fluid(grid, track, x, rate)?;
    // Both routing modes see a complete riser. The isolated adapter reserves
    // each fixed belt turn row for horizontal approaches next to a pipe column.
    let bus_top = bus.y_bus_end();
    let first_jog = bus_top + FIRST_JOG_ROW;
    let is_jog_row = |y| y >= first_jog && (y - first_jog) % JOG_ROW_PITCH == 0;
    let mut y = bus_top + 1;
    while y <= local_top {
        if isolated_taps {
            let limit = local_top.min(y + pipe_span);
            let landing = (y + 2..=limit).rev().find(|&land| {
                !is_jog_row(land) && (land == local_top || !is_jog_row(land + 1))
            });
            if let Some(landing) = landing {
                grid.place_pipe_to_ground(x, y, Direction::North)?;
                grid.place_pipe_to_ground(x, landing, Direction::South)?;
                y = landing + 1;
                continue;
            }
        }
        grid.place_pipe(x, y)?;
        y += 1;
    }
    Ok(())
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

fn place_filter_cascade<'a>(
    grid: &mut GridBuilder,
    spec: &BeltSpec,
    outputs: &'a [(String, f64)],
    ports: &mut Vec<ItemPort<'a>>,
    src_x: i32,
    first_splitter_x: i32,
    sort_y: i32,
    local_top: i32,
    machine_top: i32,
) -> Result<(), LayoutError> {
    let entry_y = sort_y + 1;
    debug_assert!(entry_y < machine_top);
    for y in entry_y + 1..machine_top {
        grid.place_belt_spec(spec, src_x, y, Direction::North)?;
    }
    for x in src_x..first_splitter_x {
        grid.place_belt_spec(spec, x, entry_y, Direction::East)?;
    }
    let mut splitter_x = first_splitter_x;
    for (idx, (item, rate)) in outputs.iter().enumerate() {
        let (x, start_y) = if idx + 1 < outputs.len() {
            grid.place_horiz_filter_splitter_spec(
                spec,
                splitter_x,
                sort_y,
                Direction::East,
                Some("left"),
                Some(parse_item_signal(item)),
            )?;
            for x in splitter_x + 1..splitter_x + 4 {
                grid.place_belt_spec(spec, x, entry_y, Direction::East)?;
            }
            let exit_x = splitter_x + 1;
            splitter_x += 4;
            (exit_x, sort_y)
        } else {
            (splitter_x, entry_y)
        };
        for y in local_top..=start_y {
            grid.place_belt_spec(spec, x, y, Direction::North)?;
        }
        ports.push(ItemPort {
            item,
            rate: *rate,
            x,
        });
    }
    Ok(())
}

pub fn generate_main_bus_blueprint(
    plan: &BusPlan,
    fluid_ports: &FluidPortRegistry,
    options: &LayoutOptions,
) -> Result<(Blueprint, LayoutReport), LayoutError> {
    // Port helpers are attached after the layout has passed candidate verification.
    let layout_options = LayoutOptions { include_sandbox_io: false, ..options.clone() };
    let attempt = |options: &LayoutOptions, separate_rows| {
        let (bp, report) = reference_layout_with_spacing(plan, fluid_ports, options, separate_rows)?;
        let (bp, report) = crate::compact::optimize(bp, report, plan, fluid_ports, options);
        let errors = crate::topology::verify_item_transport(&bp, plan, &report, fluid_ports, options);
        if errors.is_empty() {
            Ok((bp, report))
        } else {
            Err(LayoutError::ItemTopology(crate::topology::describe_item_transport_errors(&errors)))
        }
    };
    let retryable = |error: &LayoutError| {
        matches!(
            error,
            LayoutError::ItemTopology(_)
                | LayoutError::OccupiedSplitterOutlet { .. }
                | LayoutError::TileCollision { .. }
                | LayoutError::UndergroundBeltSpan { .. }
                | LayoutError::BlockedBeltRoute { .. }
                | LayoutError::FluidCrossing { .. }
        )
    };
    let error = match attempt(&layout_options, false) {
        Err(error) if retryable(&error) => error,
        result => return result,
    };

    let straight = LayoutOptions { keep_bus_straight: true, ..layout_options };
    if !options.keep_bus_straight {
        match attempt(&straight, false) {
            Ok((bp, mut report)) => {
                report.routing_fallback = Some(error.to_string());
                return Ok((bp, report));
            }
            Err(error) if !retryable(&error) => return Err(error),
            Err(_) => {}
        }
    }
    let (bp, mut report) = match attempt(&straight, true) {
        Err(LayoutError::ItemTopology(detail)) => {
            panic!("generated blueprint `{}` failed item transport verification: {detail}", plan.name);
        }
        result => result?,
    };
    report.routing_fallback = Some(error.to_string());
    Ok((bp, report))
}

#[cfg(test)]
pub(crate) fn reference_layout(
    plan: &BusPlan,
    fluid_ports: &FluidPortRegistry,
    options: &LayoutOptions,
) -> Result<(Blueprint, LayoutReport), LayoutError> {
    reference_layout_with_spacing(plan, fluid_ports, options, false)
}

fn reference_layout_with_spacing(
    plan: &BusPlan,
    fluid_ports: &FluidPortRegistry,
    options: &LayoutOptions,
    separate_rows: bool,
) -> Result<(Blueprint, LayoutReport), LayoutError> {
    let mut channel_heights = BTreeMap::new();
    loop {
        match layout_with_channels(plan, fluid_ports, options, &channel_heights, separate_rows) {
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
    separate_rows: bool,
) -> Result<(Blueprint, LayoutReport), LayoutError> {
    let mut grid = GridBuilder::new();
    let belt_spec = options.effective_belt_spec();

    let packed_item_rows = plan.bus_opt.packed_item_rows;
    let packed_fluid_rows = plan.bus_opt.packed_fluid_rows;
    let pipe_span = fluid_ports.underground_pipe_span();
    let mut bus = BusFabric::with_separated_rows(
        belt_spec.clone(),
        &plan.bus_opt.item_tracks,
        &plan.bus_opt.fluid_tracks,
        packed_item_rows,
        packed_fluid_rows,
        separate_rows,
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
    let mut router = ItemRouter::new(&plan.bus_opt.item_tracks, &plan.external_items, &east_export_set, plan.branches.len(), options.keep_bus_straight, belt_spec.items_per_sec);
    if separate_rows {
        router.isolate_taps();
    }
    let mut fluid_track_by_name: BTreeMap<String, usize> = BTreeMap::new();
    for (idx, t) in plan.bus_opt.fluid_tracks.iter().enumerate() {
        fluid_track_by_name.insert(t.resource.clone(), idx);
    }

    let long_arm = fluid_ports.arm(2, &options.long_inserter_name);
    let mut cursor_x: i32 = 4;
    // Per-branch minimum bus-to-machine routing buffer (computed individually per branch below
    // instead of a giant global 12-tile gap).


    #[derive(Clone)]
    struct PrevEastBeaconCol {
        x: i32,
        beacon: String,
        quality: String,
        modules: Vec<(String, String)>,
        size: (i32, i32),
        ys: Vec<i32>,
        had_adapter: bool,
    }
    let mut prev_east_beacon: Option<PrevEastBeaconCol> = None;
    let mut branch_summaries: Vec<BranchLayoutSummary> = Vec::new();
    let mut total_machines = 0usize;
    let mut total_beacons = 0usize;

    for branch in &plan.branches {
        let mut ports = Vec::new();
        let mut fluid_columns = Vec::new();
        let multi_in = branch
            .item_inputs
            .iter()
            .filter(|(item, _)| router.has_multiple_tracks(item))
            .count();
        let multi_out = branch
            .item_outputs
            .iter()
            .filter(|(item, _)| router.has_multiple_tracks(item))
            .count();
        let self_loops = branch
            .item_inputs
            .iter()
            .filter(|(item, _)| branch.item_outputs.iter().any(|(output, _)| output == item))
            .count();
        let jog_ports = 2 * multi_in + multi_out + 2 * self_loops;
        let adapter_height = if self_loops > 0 {
            4 + 2 * jog_ports as i32
        } else if jog_ports > 0 {
            (4 + jog_ports as i32).min(7)
        } else {
            0
        };
        let adapter_height =
            adapter_height.max(channel_heights.get(&branch.index).copied().unwrap_or(0));
        let solid_ports = 2 * branch.item_inputs.len() + branch.item_outputs.len();
        let adapter_height = if separate_rows && solid_ports > 0 {
            adapter_height.max(FIRST_JOG_ROW + JOG_ROW_PITCH * (solid_ports as i32 - 1) + 2)
        } else {
            adapter_height
        };
        let needs_adapter = adapter_height > 0;
        let y_bus_end = bus.y_bus_end() + adapter_height;
        let input_count = branch.item_inputs.len();
        let use_paired_feeds = input_count > 4 || (input_count >= 3 && long_arm.is_none());
        let short_arm =
            if input_count == 0 && (branch.is_direct_drop || branch.item_outputs.is_empty()) {
                options.inserter_name.as_str()
            } else {
                fluid_ports
                    .arm(1, &options.inserter_name)
                    .ok_or(LayoutError::MissingInserter(1))?
            };
        let fast_arm = fluid_ports.arm(1, "bulk-inserter").unwrap_or(short_arm);
        let branch_extra_clearance = branch
            .beacon
            .as_ref()
            .and_then(|b| b.geometry)
            .map(|g| (g.radius + g.beacon_size.1 - 6).max(0))
            .unwrap_or(0);
        let branch_routing_height = if use_paired_feeds {
            6 + branch_extra_clearance
        } else if branch.beacon.is_some() {
            (10 + branch_extra_clearance).max(10)
        } else if branch.item_outputs.len() >= 6 {
            7
        } else if branch.item_inputs.len() >= 4 {
            7
        } else if branch.item_outputs.len() >= 2 {
            6
        } else if branch.item_inputs.len() >= 2 {
            5
        } else {
            4
        };
        let y_branch_top = y_bus_end
            + branch_routing_height
            + if use_paired_feeds {
                8 + 3 * input_count.div_ceil(2) as i32
            } else {
                0
            };
        let (mw, mh) = branch.footprint;
        let is_direct_drop = branch.is_direct_drop;
        let has_beacon = branch.beacon.is_some();
        let west_inputs_count = branch.item_inputs.len().min(2);
        let east_inputs_count = branch.item_inputs.len().saturating_sub(2).min(2);

        let lane_share_west = (has_beacon || long_arm.is_none()) && west_inputs_count >= 2;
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
            let y_sort = y_bus_end + if num_item_outs >= 6 { 1 } else { 4 };
            let y_entry = y_sort + if num_item_outs >= 6 { 5 } else { 1 };
            let y_branch_top = if num_item_outs >= 2 {
                y_branch_top.max(y_entry + 2)
            } else {
                y_branch_top
            };
            let n_machines = branch.machine_count;
            let left_n = (n_machines + 1) / 2;
            let right_n = n_machines / 2;
            let dr_gap = if dr_north_cnt > 0 && dr_south_cnt > 0 { dr_north_cnt + dr_south_cnt + 1 } else { (dr_north_cnt + dr_south_cnt).max(1) };
            let machine_pitch = mh + dr_gap;
            let y_branch_bottom = y_branch_top + (left_n as i32) * machine_pitch;

            let dr_fluid_w = if has_fluids { (dr_fluid_bindings.len() as i32) * 2 + 2 } else { 0 };
            let left_tap_margin = if branch.item_inputs.is_empty() { 1 } else if west_inputs_count >= 2 { 2 } else { 1 };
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

            let cascade_start_x = if west_inputs_count >= 2 {
                x_east_far + 6
            } else {
                x_east_near + 4
            };
            let x_dr_east_fluid = if west_inputs_count >= 2 {
                x_east_far + 2
            } else {
                x_east_near + 2
            };
            let mut right_end = if num_item_outs >= 6 {
                cascade_start_x + ((num_item_outs / 2) as i32) * 4 + 6
            } else if num_item_outs >= 2 {
                cascade_start_x + (num_item_outs as i32) * 4 + 4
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
            let dr_out_arm = if options.belt_stack_size > 1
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
                    grid.place_inserter(dr_in_arm, x_west_ins, my, Direction::West)?;
                    if west_inputs_count >= 2 {
                        grid.place_inserter(
                            long_arm.ok_or(LayoutError::MissingInserter(2))?,
                            x_west_ins,
                            my + 1,
                            Direction::West,
                        )?;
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
                    grid.place_inserter(dr_in_arm, x_east_ins, my, Direction::East)?;
                    if west_inputs_count >= 2 {
                        grid.place_inserter(
                            long_arm.ok_or(LayoutError::MissingInserter(2))?,
                            x_east_ins,
                            my + 1,
                            Direction::East,
                        )?;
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

            // Place outer input belts (West & East going South) + shared center output belt (going North)!
            if !branch.item_inputs.is_empty() {
                for y in y_branch_top..y_branch_bottom {
                    grid.place_belt_spec(&belt_spec, x_west_near, y, Direction::South)?;
                    grid.place_belt_spec(&belt_spec, x_east_near, y, Direction::South)?;
                }
                if west_inputs_count >= 2 {
                    for y in y_branch_top..y_branch_bottom {
                        grid.place_belt_spec(&belt_spec, x_west_far, y, Direction::South)?;
                        grid.place_belt_spec(&belt_spec, x_east_far, y, Direction::South)?;
                    }
                }
            }
            for y in y_branch_top..y_branch_bottom {
                grid.place_belt_spec(&belt_spec, x_center_out, y, Direction::North)?;
            }

            // Route West Input 0 -> `x_west_near` & East Input 0 -> `x_east_near`!
            if let Some((item0, rate0)) = branch.item_inputs.first() {
                // West side tap
                let exit_x = x_west_near;
                ports.push(ItemPort {
                    item: item0,
                    rate: -*rate0 * left_n as f64 / n_machines as f64,
                    x: exit_x,
                });
                for y in y_bus_end..y_branch_top {
                    grid.place_belt_spec(&belt_spec, exit_x, y, Direction::South)?;
                }

                // East side tap (jumps cleanly underneath `y_sort..=y_sort+1` if multi-output cascade crosses!)
                let exit_xe = x_east_near;
                ports.push(ItemPort {
                    item: item0,
                    rate: -*rate0 * right_n as f64 / n_machines as f64,
                    x: exit_xe,
                });
            }

            // Route West Input 1 -> `x_west_far` & East Input 1 -> `x_east_far`!
            if let Some((item1, rate1)) = branch.item_inputs.get(1) {
                // West side tap
                let exit_x = x_branch_start + 1;
                ports.push(ItemPort { item: item1, rate: -*rate1 * left_n as f64 / n_machines as f64, x: exit_x });
                let turn_y = y_bus_end + 2;
                for y in y_bus_end..turn_y {
                    grid.place_belt_spec(&belt_spec, exit_x, y, Direction::South)?;
                }
                for x in exit_x..x_west_far {
                    grid.place_belt_spec(&belt_spec, x, turn_y, Direction::East)?;
                }
                for y in turn_y..y_branch_top {
                    grid.place_belt_spec(&belt_spec, x_west_far, y, Direction::South)?;
                }

                // East side tap
                let desired_e = x_east_far + 3;
                let exit_xe = desired_e;
                ports.push(ItemPort { item: item1, rate: -*rate1 * right_n as f64 / n_machines as f64, x: exit_xe });
                for y in y_bus_end..turn_y {
                    grid.place_belt_spec(&belt_spec, exit_xe, y, Direction::South)?;
                }
                for x in (x_east_far + 1..=exit_xe).rev() {
                    grid.place_belt_spec(&belt_spec, x, turn_y, Direction::West)?;
                }
            }

            if num_item_outs == 1 {
                let (item, rate) = &branch.item_outputs[0];
                for y in y_bus_end..y_branch_top {
                    grid.place_belt_spec(&belt_spec, x_center_out, y, Direction::North)?;
                }
                ports.push(ItemPort {
                    item,
                    rate: *rate,
                    x: x_center_out,
                });
            }

            let mut fluid_manifolds = Vec::new();
            for (idx, (name, port, rate)) in dr_fluid_bindings.iter().enumerate() {
                let Some(&track_id) = fluid_track_by_name.get(*name) else {
                    continue;
                };
                let stagger = idx as i32;
                let west_col = if dr_flush_side_pipe {
                    x_left_m - 1
                } else {
                    x_dr_west_fluid + stagger * 2
                };
                let east_col = if dr_flush_side_pipe {
                    x_right_m + mw
                } else {
                    x_dr_east_fluid + stagger * 2
                };
                for (f_col, xm, count_side, is_west_side) in [
                    (west_col, x_left_m, left_n, true),
                    (east_col, x_right_m, right_n, false),
                ] {
                    connect_fluid_column(
                        &mut grid,
                        &mut bus,
                        &plan.bus_opt.fluid_tracks[track_id],
                        f_col,
                        rate * count_side as f64 / n_machines as f64,
                        y_bus_end,
                        pipe_span,
                        separate_rows,
                    )?;
                    fluid_columns.push(f_col);
                    fluid_manifolds.push((f_col, xm, count_side, is_west_side, stagger, port));
                }
            }

            let free_end = if num_item_outs >= 2 {
                let routing_right = if has_fluids {
                    x_dr_east_fluid + dr_fluid_w + 2
                } else if west_inputs_count >= 2 {
                    x_east_far + 4
                } else {
                    x_east_near + 3
                };
                router.try_connect_branch_free(
                    &mut grid,
                    &mut bus,
                    &belt_spec,
                    &ports,
                    Some((x_center_out, &branch.item_outputs)),
                    &fluid_columns,
                    y_bus_end,
                    routing_right,
                    branch.index,
                )?
            } else {
                None
            };
            let fixed_sort = num_item_outs >= 2 && free_end.is_none();
            for (i, x) in [x_east_near, x_east_far]
                .into_iter()
                .take(west_inputs_count)
                .enumerate()
            {
                let start = y_bus_end + if i == 0 { 0 } else { 2 };
                if fixed_sort {
                    let required = 2;
                    if belt_spec.max_underground_span() < required {
                        return Err(LayoutError::UndergroundBeltSpan {
                            required,
                            available: belt_spec.max_underground_span(),
                        });
                    }
                    for y in start..y_entry - 1 {
                        grid.place_belt_spec(&belt_spec, x, y, Direction::South)?;
                    }
                    grid.place_underground_spec(
                        &belt_spec,
                        x,
                        y_entry - 1,
                        Direction::South,
                        "input",
                    )?;
                    grid.place_underground_spec(
                        &belt_spec,
                        x,
                        y_entry + 1,
                        Direction::South,
                        "output",
                    )?;
                }
                for y in (if fixed_sort { y_entry + 2 } else { start })..y_branch_top {
                    grid.place_belt_spec(&belt_spec, x, y, Direction::South)?;
                }
            }

            let cascade_start_x = fluid_columns
                .iter()
                .fold(cascade_start_x, |start, &x| start.max(x + 2));
            if fixed_sort && num_item_outs >= 6 && !separate_rows {
                let checkpoint = grid.next_id;
                match crate::pathfinder::place_2d_filter_tree(
                    &mut grid,
                    &belt_spec,
                    &branch.item_outputs,
                    cascade_start_x,
                    y_sort,
                    y_bus_end,
                    parse_item_signal,
                ) {
                    Ok((exits, tree_right)) => {
                        right_end = right_end.max(tree_right + 2);
                        for y in y_entry + 1..y_branch_top {
                            grid.place_belt_spec(&belt_spec, x_center_out, y, Direction::North)?;
                        }
                        for x in x_center_out..cascade_start_x {
                            grid.place_belt_spec(&belt_spec, x, y_entry, Direction::East)?;
                        }
                        ports.extend(branch.item_outputs.iter().zip(exits).map(
                            |((item, rate), (_, _, x))| ItemPort {
                                item,
                                rate: *rate,
                                x,
                            },
                        ));
                    }
                    Err(
                        LayoutError::FilterTreeRouting
                        | LayoutError::TileCollision { .. }
                        | LayoutError::OccupiedSplitterOutlet { .. },
                    ) => {
                        // The folded tree only adds transport entities. Remove its partial
                        // layout before widening to a linear cascade on the same entry row.
                        grid.occupied.retain(|_, id| *id < checkpoint);
                        grid.entities
                            .retain(|entity| entity.entity_number < checkpoint);
                        grid.next_id = checkpoint;
                        place_filter_cascade(
                            &mut grid,
                            &belt_spec,
                            &branch.item_outputs,
                            &mut ports,
                            x_center_out,
                            cascade_start_x,
                            y_entry - 1,
                            y_bus_end,
                            y_branch_top,
                        )?;
                    }
                    Err(error) => return Err(error),
                }
            } else if fixed_sort {
                place_filter_cascade(
                    &mut grid,
                    &belt_spec,
                    &branch.item_outputs,
                    &mut ports,
                    x_center_out,
                    cascade_start_x,
                    y_entry - 1,
                    y_bus_end,
                    y_branch_top,
                )?;
            } else if free_end.is_some() {
                for y in y_bus_end..y_branch_top {
                    grid.place_belt_spec(&belt_spec, x_center_out, y, Direction::North)?;
                }
            }

            for (f_col, xm, count_side, is_west_side, stagger, port_opt) in fluid_manifolds {
                let manifold_bottom = y_branch_bottom + dr_south_cnt;
                place_fluid_manifold(&mut grid, f_col, y_bus_end + 1, manifold_bottom, pipe_span)?;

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
                            // Flush pipe: `f_col == port_x` is already directly adjacent to the machine port!
                            if f_col == port_x {
                                continue;
                            }
                            // Side port diving horizontally to outer fluid manifold under solid input belts.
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

            if fixed_sort {
                right_end = ports
                    .iter()
                    .fold(right_end, |end, port| end.max(port.x + 2));
            }
            let right_end = match free_end {
                Some(end) => end,
                None => router.connect_branch(
                    &mut grid,
                    &mut bus,
                    &belt_spec,
                    &ports,
                    &fluid_columns,
                    y_bus_end,
                    right_end,
                    branch.index,
                )?,
            };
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
                rotated: false,
                is_double_row: true,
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
        let machine_gap = if north_port_count > 0 && south_port_count > 0 { north_port_count + south_port_count + 1 } else { (north_port_count + south_port_count).max(1) };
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
        } else if branch.item_inputs.is_empty() {
            1
        } else if west_inputs_count >= 2 {
            2
        } else {
            1
        };
        let west_beacon_w = beacon_width;
        let cur_beacon_ys: Vec<i32> = geometry
            .map(|g| g.tower_rows(mh, branch.machine_count).into_iter().map(|o| y_branch_top + o).collect())
            .unwrap_or_default();
        let share_prev_beacon_x = if let (Some(prev), Some(bc), Some(g)) = (&prev_east_beacon, &branch.beacon, geometry) {
            let can_share = !use_paired_feeds
                && west_fluid_count == 0
                && west_belt_count <= 1
                && prev.beacon == bc.beacon
                && prev.quality == bc.quality
                && prev.modules == bc.modules_per_beacon
                && prev.size == g.beacon_size
                && prev.ys == cur_beacon_ys
                && !prev.had_adapter
                && !needs_adapter;
            can_share.then_some(prev.x)
        } else {
            None
        };
        let x_branch_start = if let Some(sx) = share_prev_beacon_x {
            sx + west_beacon_w
        } else {
            cursor_x
        };
        let x_west_fluid_start = x_branch_start + if share_prev_beacon_x.is_some() { 0 } else { left_tap_margin };
        let x_west_beacon = share_prev_beacon_x.unwrap_or(x_west_fluid_start + west_fluid_space);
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
        let cascade_w = if num_item_outs >= 6 {
            ((num_item_outs / 2) as i32) * 6 + 6
        } else if num_item_outs >= 2 {
            (num_item_outs as i32) * 4 + 4
        } else {
            0
        };

        let east_fluid_count = fluid_bindings
            .iter()
            .filter(|(_, p, _)| p.is_none_or(|pd| pd.direction != Direction::West))
            .count() as i32;
        let fluid_manifold_x = if use_paired_feeds {
            x_east_out_belt + mh + 2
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
        let mut right_end = if has_east_beacon {
            x_machine + mw + 2 + beacon_width + 2
        } else if east_fluid_count > 0 {
            fluid_manifold_x + 2 * east_fluid_count + 2
        } else if has_east_far_belt {
            x_east_far_belt + if east_inputs_count >= 2 { 10 } else { 6 }
        } else {
            x_east_out_belt + 6
        };
        let local_right = feeds
            .as_ref()
            .map_or(right_end, |f| right_end.max(f.right() + 2));
        if cascade_w > 0 {
            right_end = right_end.max(x_east_out_belt + cascade_w + 2);
        }

        if let Some(f) = &feeds {
            right_end = right_end.max(f.right() + cascade_w + 6);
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
            let in_ins_name = if options.belt_stack_size > 1 && max_in_per_m > 13.0
                && let Some(stack_arm) = options.output_inserter_name.as_deref()
            {
                stack_arm
            } else if max_in_per_m > 3.5 {
                fast_arm
            } else {
                short_arm
            };
            let out_ins_name = if options.belt_stack_size > 1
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
            let out_belt_rate = if options.belt_stack_size > 1 && options.output_inserter_name.as_deref() == Some(out_ins_name) {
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
                .filter_map(|(fi, (fnm, _))| fluid_ports.input_port_for_recipe(&branch.machine, &branch.recipe, fnm, fi))
                .chain(
                    branch
                        .fluid_outputs
                        .iter()
                        .enumerate()
                        .filter_map(|(fi, (fnm, _))| fluid_ports.output_port_for_recipe(&branch.machine, &branch.recipe, fnm, fi)),
                )
                .filter(|p| p.direction == Direction::West)
                .map(|p| crate::fluid_ports::external_pipe_tile(x_machine, my, mw, mh, Direction::North, p).0.1 - my)
                .collect();

            // West input inserters (automatically parallelize up to `needed_in` arms on free non-fluid rows!).
            if !use_paired_feeds && !branch.item_inputs.is_empty() {
                grid.place_inserter(in_ins_name, x_west_ins, my, Direction::West)?;
                let mut placed_west_near = 1usize;
                if west_inputs_count >= 2 && !lane_share_west {
                    grid.place_inserter(
                        long_arm.ok_or(LayoutError::MissingInserter(2))?,
                        x_west_ins,
                        my + 1,
                        Direction::West,
                    )?;
                } else if lane_share_west {
                    grid.place_inserter(in_ins_name, x_west_ins, my + 1, Direction::West)?;
                    placed_west_near += 1;
                }
                let needed_in = (west_sum_per_m / in_belt_rate).ceil().max(1.0) as usize;
                for r in 1..(if mh == 4 { 3 } else { (mh - 1).min(2) }) {
                    if placed_west_near >= needed_in {
                        break;
                    }
                    if west_fluid_rows.contains(&r) || !grid.is_free(x_west_ins, my + r) {
                        continue;
                    }
                    grid.place_inserter(in_ins_name, x_west_ins, my + r, Direction::West)?;
                    placed_west_near += 1;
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
                        for r in 0..(if mh == 4 { 3 } else { (mh - 1).min(2) }) {
                            if placed_out >= needed_out {
                                break;
                            }
                            if r == output_row || east_in_reserved == Some(r) || !grid.is_free(x_east_ins, my + r) {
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
                let la_rate = (fluid_ports.arm_rate(la) * 0.65).clamp(2.0, 4.5);
                let needed_la = (east_sum_per_m / la_rate).ceil().max(1.0) as usize;
                let mut placed_la = 1usize;
                for r in 1..(if mh == 4 { 3 } else { (mh - 1).min(2) }) {
                    if placed_la >= needed_la {
                        break;
                    }
                    let ry = my + r;
                    if ry == east_in_row || !grid.is_free(x_east_ins, ry) {
                        continue;
                    }
                    grid.place_inserter(la, x_east_ins, ry, Direction::East)?;
                    placed_la += 1;
                }
            }
        }

        // 2. Place branch solid belts.
        if !use_paired_feeds && !branch.item_inputs.is_empty() {
            for y in y_branch_top..y_branch_bottom {
                grid.place_belt_spec(&belt_spec, x_west_near_belt, y, Direction::South)?;
            }
            if west_inputs_count >= 2 && !lane_share_west {
                for y in y_branch_top..y_branch_bottom {
                    grid.place_belt_spec(&belt_spec, x_west_far_belt, y, Direction::South)?;
                }
            }
        }
        if !use_paired_feeds && !branch.item_outputs.is_empty() {
            for y in y_branch_top..y_branch_bottom {
                grid.place_belt_spec(&belt_spec, x_east_out_belt, y, Direction::North)?;
            }
        }
        if !use_paired_feeds && has_east_far_belt {
            for y in y_branch_top..y_branch_bottom {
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
                    had_adapter: needs_adapter,
                });
            }
        }
        prev_east_beacon = new_east_beacon;
        total_beacons += branch_beacon_count;

        let legacy_inputs = if use_paired_feeds {
            &[][..]
        } else {
            branch.item_inputs.as_slice()
        };
        // 4. Route up to 4 solid item inputs from Main Bus -> Branch belts.
        if !use_paired_feeds && lane_share_west {
            // Opposing T-merge at `(x_west_near_belt, turn_y)`:
            // `item0` enters from East (`x_west_near_belt + 1`) facing West (fills East lane 100%),
            // `item1` enters from West (`x_west_near_belt - 1`) facing East (fills West lane 100%),
            // and `(x_west_near_belt, turn_y)` runs South with NO straight belt behind it — zero lane blocking!
            let turn_y = y_bus_end + 2;
            if let Some((item0, rate0)) = legacy_inputs.first() {
                let exit_x = x_west_near_belt + 1;
                ports.push(ItemPort {
                    item: item0,
                    rate: -*rate0,
                    x: exit_x,
                });
                for y in y_bus_end..turn_y {
                    grid.place_belt_spec(&belt_spec, exit_x, y, Direction::South)?;
                }
                grid.place_belt_spec(&belt_spec, exit_x, turn_y, Direction::West)?;
            }
            if let Some((item1, rate1)) = legacy_inputs.get(1) {
                let exit_x = if share_prev_beacon_x.is_some() {
                    x_west_near_belt - 1
                } else {
                    x_branch_start + 1
                };
                ports.push(ItemPort { item: item1, rate: -*rate1, x: exit_x });
                let target_x = x_west_near_belt - 1;
                for y in y_bus_end..turn_y {
                    grid.place_belt_spec(&belt_spec, exit_x, y, Direction::South)?;
                }
                if exit_x < target_x {
                    for x in exit_x..=target_x {
                        grid.place_belt_spec(&belt_spec, x, turn_y, Direction::East)?;
                    }
                } else {
                    grid.place_belt_spec(&belt_spec, target_x, turn_y, Direction::East)?;
                }
            }
            for y in turn_y..y_branch_top {
                grid.place_belt_spec(&belt_spec, x_west_near_belt, y, Direction::South)?;
            }
        } else {
            if let Some((item0, rate0)) = legacy_inputs.first() {
                let exit_x = x_west_near_belt;
                ports.push(ItemPort {
                    item: item0,
                    rate: -*rate0,
                    x: exit_x,
                });
                for y in y_bus_end..y_branch_top {
                    grid.place_belt_spec(&belt_spec, exit_x, y, Direction::South)?;
                }
            }

            if let Some((item1, rate1)) = legacy_inputs.get(1) {
                let exit_x = x_branch_start + 1;
                ports.push(ItemPort { item: item1, rate: -*rate1, x: exit_x });
                let target_x = x_west_far_belt;
                let turn_y = y_bus_end + 2;
                for y in y_bus_end..turn_y {
                    grid.place_belt_spec(&belt_spec, exit_x, y, Direction::South)?;
                }
                if exit_x < target_x {
                    for x in exit_x..target_x {
                        grid.place_belt_spec(&belt_spec, x, turn_y, Direction::East)?;
                    }
                } else if exit_x > target_x {
                    for x in (target_x + 1..=exit_x).rev() {
                        grid.place_belt_spec(&belt_spec, x, turn_y, Direction::West)?;
                    }
                }
                for y in turn_y..y_branch_top {
                    grid.place_belt_spec(&belt_spec, target_x, y, Direction::South)?;
                }
            }
        }

        if let (Some((item2, rate2)), Some((item3, rate3))) =
            (legacy_inputs.get(2), legacy_inputs.get(3))
        {
            // Opposing T-merge at `(merge_x, merge_y)`:
            // `item2` enters from West (`merge_x - 1`) facing East, `item3` enters from East (`merge_x + 1`) facing West,
            // `(merge_x, merge_y)` faces South (1 tile) then turns West to `x_east_far_belt` — zero lane blocking!
            let merge_x = x_east_far_belt + 4;
            let merge_y = y_bus_end + 3;

            let exit2 = x_east_far_belt + 2;
            ports.push(ItemPort {
                item: item2,
                rate: -*rate2,
                x: exit2,
            });
            for y in y_bus_end..merge_y {
                grid.place_belt_spec(&belt_spec, exit2, y, Direction::South)?;
            }
            for x in exit2..merge_x {
                grid.place_belt_spec(&belt_spec, x, merge_y, Direction::East)?;
            }

            let exit3 = x_east_far_belt + 7;
            ports.push(ItemPort {
                item: item3,
                rate: -*rate3,
                x: exit3,
            });
            for y in y_bus_end..merge_y {
                grid.place_belt_spec(&belt_spec, exit3, y, Direction::South)?;
            }
            for x in ((merge_x + 1)..=exit3).rev() {
                grid.place_belt_spec(&belt_spec, x, merge_y, Direction::West)?;
            }

            grid.place_belt_spec(&belt_spec, merge_x, merge_y, Direction::South)?;
            let turn_y = merge_y + 1;
            for x in ((x_east_far_belt + 1)..=merge_x).rev() {
                grid.place_belt_spec(&belt_spec, x, turn_y, Direction::West)?;
            }
            for y in turn_y..y_branch_top {
                grid.place_belt_spec(&belt_spec, x_east_far_belt, y, Direction::South)?;
            }
        } else if let Some((item2, rate2)) = legacy_inputs.get(2) {
            let exit_x = x_east_far_belt + 3;
            ports.push(ItemPort { item: item2, rate: -*rate2, x: exit_x });
            let turn_y = y_bus_end + 2;
            for y in y_bus_end..turn_y {
                grid.place_belt_spec(&belt_spec, exit_x, y, Direction::South)?;
            }
            for x in (x_east_far_belt + 1..=exit_x).rev() {
                grid.place_belt_spec(&belt_spec, x, turn_y, Direction::West)?;
            }
            for y in turn_y..y_branch_top {
                grid.place_belt_spec(&belt_spec, x_east_far_belt, y, Direction::South)?;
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

        // 6. Route ALL 4-way prototype `fluid_boxes` ports (North, South, West, East)!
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
                let f_track = &plan.bus_opt.fluid_tracks[f_tid];
                connect_fluid_column(
                    &mut grid, &mut bus, f_track, f_col, *signed_rate, y_bus_end, pipe_span, separate_rows,
                )?;
                fluid_columns.push(f_col);
                fluid_manifolds.push((b_idx, port_opt, f_col));
            }
        }

        let free_end = if num_item_outs >= 2 {
            router.try_connect_branch_free(
                &mut grid,
                &mut bus,
                &belt_spec,
                &ports,
                Some((x_east_out_belt, &branch.item_outputs)),
                &fluid_columns,
                y_bus_end,
                local_right.max(east_fluid_col + 1),
                branch.index,
            )?
        } else {
            None
        };

        if num_item_outs == 1 || free_end.is_some() {
            for y in y_bus_end..y_branch_top {
                grid.place_belt_spec(&belt_spec, x_east_out_belt, y, Direction::North)?;
            }
        } else if num_item_outs >= 2 {
            let cascade_start = feeds
                .as_ref()
                .map_or(x_east_out_belt + 1, |f| f.right().max(x_east_out_belt) + 4);
            let cascade_start = fluid_columns
                .iter()
                .fold(cascade_start, |start, &x| start.max(x + 2));
            place_filter_cascade(
                &mut grid,
                &belt_spec,
                &branch.item_outputs,
                &mut ports,
                x_east_out_belt,
                cascade_start,
                y_bus_end + 3,
                y_bus_end,
                y_branch_top,
            )?;
        }

        if let Some(feeds) = &feeds {
            feeds.route(
                &mut grid,
                &belt_spec,
                branch,
                x_machine,
                x_east_out_belt,
                y_bus_end,
                y_branch_top,
                machine_pitch,
                fast_arm,
                row_arm,
            )?;
        }

        for (b_idx, port_opt, f_col) in fluid_manifolds {
            let manifold_bottom = y_branch_bottom + south_port_count;
            place_fluid_manifold(&mut grid, f_col, y_bus_end + 1, manifold_bottom, pipe_span)?;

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
                                && (port_x - start_x) <= pipe_span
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

        right_end = ports
            .iter()
            .fold(right_end, |end, port| end.max(port.x + 2));
        let x_branch_end = match free_end {
            Some(end) => end,
            None => router.connect_branch(
                &mut grid,
                &mut bus,
                &belt_spec,
                &ports,
                &fluid_columns,
                y_bus_end,
                right_end.max(east_fluid_col + 1),
                branch.index,
            )?,
        };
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
            if use_paired_feeds {
                for x in [x_west_ins, east_pole_col] {
                    grid.place_pole_if_free(&options.pole_name, x, my + mh);
                }
                grid.place_pole_if_free(&options.pole_name, x_west_ins, my + 1);
                grid.place_pole_if_free(&options.pole_name, east_pole_col, my + 1);
            }
            if has_fluids {
                grid.place_pole_if_free(&options.pole_name, x_west_ins, my + mh - 1);
                grid.place_pole_if_free(&options.pole_name, east_pole_col, my + mh - 1);
                if mh >= 4 {
                    let _ = grid.place_pole_if_free(&options.pole_name, x_west_ins, my + 1)
                        .or_else(|| grid.place_pole_if_free(&options.pole_name, x_west_ins, my + 2))
                        .or_else(|| grid.place_pole_if_free(&options.pole_name, x_west_ins, my + 3));
                    let _ = grid.place_pole_if_free(&options.pole_name, east_pole_col, my + 1)
                        .or_else(|| grid.place_pole_if_free(&options.pole_name, east_pole_col, my + 2))
                        .or_else(|| grid.place_pole_if_free(&options.pole_name, east_pole_col, my + 3));
                }
            } else {
                let gap_y = my + mh - i32::from(machine_pitch == mh);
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
        });

        cursor_x = x_branch_end + 2 + branch_extra_clearance;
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

    // 10. Horizontal Main Bus power backbone at `y = -1` every 7 tiles.
    let mut bx = 0;
    while bx <= x_bus_end {
        grid.place_pole_if_free(&options.pole_name, bx, -1);
        bx += ((options.pole_wire_reach - 1.5).floor() as i32).max(4);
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
