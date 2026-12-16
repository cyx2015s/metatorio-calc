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
    INVENTORY_BEACON_MODULES, INVENTORY_FURNACE_MODULES, Icon, ItemFilter, SignalId,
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
    /// Technology available in the exporting project, not necessarily all research.
    #[serde(default)]
    pub tech_bonuses: crate::TechBonuses,
    pub long_inserter_name: String,
    pub pole_name: String,
    pub pole_wire_reach: f64,
    pub pole_supply_radius: i32,
    /// Retain nonstandard pole sizes and fractional supply distances.
    /// Older options only have the fields above.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pole_spec: Option<crate::PoleSpec>,
    pub double_row_threshold: usize,
    /// Keep item bus tracks straight and skip folding the whole blueprint.
    #[serde(default)]
    pub keep_bus_straight: bool,
    /// Disable the independent production line candidate. Straight
    /// bus requests always retain a single bus, even if this is false.
    #[serde(default)]
    pub single_bus: bool,
    /// Pace a compatible export for random recovery or competing consumers.
    #[serde(default = "default_pacing")]
    pub pace_recovery: bool,
    /// Place `constant-combinator` signal labels beside external inputs & target/overflow outputs.
    #[serde(default)]
    pub include_port_labels: bool,
    /// Pre-attach sandbox test I/O (`electric-energy-interface`, `infinity-chest` + `loader` /
    /// stacked `stack-inserter` feeders, void drains, and `infinity-pipe` fluid sources/sinks).
    #[serde(default)]
    pub include_sandbox_io: bool,
}

fn default_pacing() -> bool {
    true
}

fn default_belt_stack_size() -> u32 {
    1
}

impl LayoutOptions {
    pub fn set_pole(&mut self, pole: &crate::PoleSpec) {
        self.pole_name.clone_from(&pole.name);
        self.pole_wire_reach = pole.wire_reach;
        self.pole_supply_radius = pole.supply_radius.floor() as i32;
        self.pole_spec = Some(pole.clone());
    }

    pub(crate) fn pole_size(&self) -> (i32, i32) {
        self.pole_spec
            .as_ref()
            .filter(|p| p.name == self.pole_name)
            .map(|p| p.footprint)
            .unwrap_or_else(|| pole_footprint(&self.pole_name))
    }

    pub(crate) fn supply_distance(&self) -> f64 {
        let radius = self.pole_supply_radius;
        if let Some(p) = &self.pole_spec
            && p.name == self.pole_name
            && p.supply_radius.floor() as i32 == radius
        {
            p.supply_radius
        } else if self.pole_size().0 == 1 {
            f64::from(radius) + 0.5
        } else {
            f64::from(radius)
        }
    }

    pub fn effective_belt_spec(&self) -> BeltSpec {
        self.belt_spec
            .clone()
            .unwrap_or_else(|| BeltSpec::from_tier(self.belt_tier).with_stack_size(self.belt_stack_size))
    }

    /// A manual override must also change the effective speed used by the
    /// solver, branch splitter, sandbox feeders and desktop summary.
    pub fn set_output_inserter(
        &mut self,
        inserter: Option<&crate::InserterSpec>,
    ) -> Option<String> {
        self.output_inserter_name = inserter.map(|i| i.name.clone());
        let requested = self.belt_stack_size.max(1);
        let limit = inserter
            .filter(|i| i.reach == 1)
            .map_or(1, |i| i.max_belt_stack_size)
            .min(self.tech_bonuses.max_belt_stack_size())
            .max(1);
        if requested <= limit {
            return None;
        }
        self.belt_stack_size = limit;
        if let Some(spec) = &mut self.belt_spec {
            spec.items_per_sec *= f64::from(limit) / f64::from(requested);
        }
        Some(format!(
            "所选输出机械臂无法实现 {requested} 层堆叠，已按 {limit} 层重新计算带速和分支。"
        ))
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
        opts.set_pole(&pole);

        let (eff_stack, stack_warn) = catalog.clamp_stack_size(requested_stack_size);
        if let Some(w) = stack_warn {
            warnings.push(w);
        }
        opts.belt_stack_size = eff_stack;
        opts.tech_bonuses = catalog.tech_bonuses;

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
            tech_bonuses: crate::TechBonuses::default(),
            long_inserter_name: "long-handed-inserter".to_string(),
            pole_name: "medium-electric-pole".to_string(),
            pole_wire_reach: 9.0,
            pole_supply_radius: 3,
            pole_spec:None,
            double_row_threshold: 2,
            keep_bus_straight: false,
            single_bus:false,
            pace_recovery:default_pacing(),
            include_port_labels: false,
            include_sandbox_io: false,
        }
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct LayoutReport {
    /// Horizontal production rows with local belts and direct transfers.
    #[serde(default)]
    pub dense: bool,
    /// Clean bounds in the order of BusOptimizationReport.lines. Empty
    /// for single-bus layouts. Does not include inter-line power bridges.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub line_bounds: Vec<(i32, i32, i32, i32)>,
    /// Extra equipment relative to applying ordinary belt splitting to
    /// the same production mix on one bus, including integer rounding.
    #[serde(default)]
    pub additional_machines: usize,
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
    /// Physical belt ids survive folding. Use their actual consumers
    /// instead of inferring a branch from an overlapping x interval.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub mixed_input_branches: BTreeMap<u32, usize>,
    /// The merge belt of every closed lane-preserving perishable loop.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub circulating_inputs: Vec<u32>,
    pub bus_fluid_lanes: Vec<FluidLaneSummary>,
    pub branch_layouts: Vec<BranchLayoutSummary>,
    pub bounding_box: (i32, i32, i32, i32),
    #[serde(default)]
    pub compaction: Option<crate::compact::CompactionReport>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub routing_fallback: Option<String>,
    /// Steel chests reserved for spoiled ingredients and spoiled fuel.
    #[serde(default)]
    pub cleanup_chests: usize,
    #[serde(default)]
    pub routing_probes: usize,
    #[serde(default)]
    pub reused_routing_probes: usize,
    /// Extra parallel branches in the selected geometry. The solved
    /// amounts and physical machine counts stay unchanged.
    #[serde(default)]
    pub height_splits: usize,
    /// Short branches deliberately placed in one column after the first routing pass.
    #[serde(default)]
    pub narrowed_branches: usize,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub metered_inputs: Vec<freshness::MeteredFeed>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub paced_output: Option<PacedOutput>,
    /// Separate controls for competing branches of a dense network.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub branch_clocks: Vec<PacedOutput>,
    /// Shared pulse counter for competing item exports.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub export_quota: Option<ExportQuota>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub bank_quotas: Vec<quota::BankQuota>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub fluid_controls: Vec<FluidControl>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub work_clocks: Vec<duty::WorkClock>,
    /// At least one required gate or reader could not be placed for this item.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub unmetered_inputs: Vec<String>,
    /// Perishable ports lacking room for an outgoing filter.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub unsorted_exports: Vec<String>,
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
    /// Bus lanes use the original branch order even after folding. Single-tile
    /// dense connectors instead record the physical belt direction at the edge.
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
    /// External face of a single-tile terminal, or the first pipe of a run.
    /// Older reports used west inlets.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub inlet_side: Option<Direction>,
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

impl FluidLaneSummary {
    /// A folded outlet may face west. Follow the final non-zero segment.
    pub(crate) fn outward(&self) -> Direction {
        if self.path.len() == 1
            && let Some(side) = self.inlet_side
        {
            return side;
        }
        let end = self.path.last().copied().unwrap_or((self.x_end, self.y));
        let from = self
            .path
            .iter()
            .rev()
            .find(|&&p| p != end)
            .copied()
            .unwrap_or((self.x_start, self.y));
        match (end.0 - from.0, end.1 - from.1) {
            (dx, _) if dx < 0 => Direction::West,
            (0, dy) if dy < 0 => Direction::North,
            (0, dy) if dy > 0 => Direction::South,
            _ => Direction::East,
        }
    }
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
    /// Inclusive tile bounds of the machine rows. Several blocks can
    /// overlap in X and face the same direction after bus compaction.
    #[serde(default)]
    pub machine_rows: Option<(i32, i32)>,
    pub is_double_row: bool,
    #[serde(default)]
    pub used_free_routing: bool,
}

impl BranchLayoutSummary {
    pub fn contains_machine(&self, x: f64, y: f64) -> bool {
        (f64::from(self.x_start)..f64::from(self.x_end) + 1.).contains(&x)
            && match self.machine_rows {
                Some((lo, hi)) => (f64::from(lo)..f64::from(hi) + 1.).contains(&y),
                // Layout reports produced before explicit row bounds.
                None => self.rotated == (y < -1.),
            }
    }
}

mod boxes;
pub(crate) mod duty;
pub(crate) mod fluid_control;
mod intakes;
pub(crate) mod outlets;
pub(crate) mod power;
mod rows;
pub(crate) mod transfer;
pub use fluid_control::FluidControl;
pub(crate) mod columns;
#[path = "item_routing.rs"]
mod item_routing;
use crate::belt_lanes::{BeltLanes, LaneFlow};
pub(crate) use item_routing::RouteCache;
use item_routing::{FluidPin, ItemPort, ItemRouter, LaneSharePort};
#[path = "freshness.rs"]
pub(crate) mod freshness;
#[path = "many_inputs.rs"]
pub(crate) mod many_inputs;
pub(crate) mod pace;
#[path = "perishables.rs"]
mod perishables;
pub(crate) mod quota;
mod recirculation;
pub use pace::PacedOutput;
pub use quota::ExportQuota;

#[derive(Debug)]
pub enum LayoutError {
    InvalidProductionLines,
    TileCollision {
        tile: (i32, i32),
        existing_entity: u32,
        new_entity_name: String,
    },
    UnsupportedBeacon(String),
    MissingInserter(i32),
    UnsupportedStack(u32),
    MissingOutputPort(String),
    RequiresSingleMachine(String),
    ItemTrackCapacity(String),
    PumpBankTooTall {
        fluid: String,
        required: i32,
        limit: i32,
    },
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
    BlockedBeltRoute {
        start: (i32, i32),
        end: (i32, i32),
    },
    OccupiedSplitterOutlet {
        x: i32,
        y: i32,
    },
    UnsupportedInputCount {
        recipe: String,
        count: usize,
        max_supported: usize,
    },
}

impl std::fmt::Display for LayoutError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::InvalidProductionLines=>write!(f,"分区边界与生产分支不匹配，无法合并蓝图"),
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
            Self::PumpBankTooTall { fluid, required, limit } => write!(f,
                "{fluid} 需要高 {required} 格的并联泵组，超过了单段管线的 {limit} 格上限"
            ),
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
            Self::UnsupportedStack(n) => write!(f, "缺少能支持 {n} 层堆叠的输出机械臂或科技"),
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

pub(crate) struct PlacementMark(u32, HashSet<(i32, i32)>);

#[derive(Clone)]
pub(crate) struct GridBuilder {
    next_id: u32,
    pub(crate) entities: Vec<BlueprintEntity>,
    occupied: HashMap<(i32, i32), u32>,
    unused_outlets: HashSet<(i32, i32)>,
    poles: Vec<(u32, i32, i32)>,
    pole_size: Option<(i32, i32)>,
}

impl GridBuilder {
    fn with_options(options: &LayoutOptions) -> Self {
        Self {
            pole_size: Some(options.pole_size()),
            ..Self::new()
        }
    }

    pub(crate) fn new() -> Self {
        Self {
            next_id: 1,
            entities: Vec::new(),
            occupied: HashMap::new(),
            unused_outlets: HashSet::new(),
            poles: Vec::new(),
            pole_size:None,
        }
    }

    pub(crate) fn occupied_bounds(&self) -> Option<(i32, i32, i32, i32)> {
        let mut iter = self.occupied.keys();
        let &(x, y) = iter.next()?;
        Some(iter.fold((x, y, x, y), |(l, t, r, b), &(u, v)| {
            (l.min(u), t.min(v), r.max(u), b.max(v))
        }))
    }

    // The cluster search appends machines, belts and reservations before
    // any poles are placed. Keep the ids of all previous entities stable.
    pub(crate) fn placement_mark(&self) -> PlacementMark {
        debug_assert!(self.poles.is_empty());
        PlacementMark(self.next_id, self.unused_outlets.clone())
    }

    pub(crate) fn undo_placement(&mut self, mark: PlacementMark) {
        self.occupied.retain(|_, id| *id < mark.0);
        self.next_id = mark.0;
        self.entities.truncate(mark.0 as usize - 1);
        self.unused_outlets = mark.1;
    }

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

    /// Enumerate obstacles in a local routing grid. Reserved splitter
    /// outlets also block placement even though they carry no entity.
    pub(crate) fn belt_obstacles(
        &self,
    ) -> impl Iterator<Item = ((i32, i32), Option<&BlueprintEntity>)> {
        self.occupied
            .iter()
            .map(|(&p, &id)| (p, self.entities.get(id as usize - 1)))
            .chain(
                self.unused_outlets
                    .iter()
                    .filter(|&p| !self.occupied.contains_key(p))
                    .map(|&p| (p, None)),
            )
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
        let mut entity = BlueprintEntity::new(
            id, name, tx as f64 + w as f64 / 2.0, ty as f64 + h as f64 / 2.0,
        );
        entity.direction = direction.map(Direction::as_u8);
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
        let item = parse_item_signal(filter_item);
        self.place_rect(name, tx, ty, 1, 1, Some(dir), |e| {
            e.use_filters = Some(true);
            e.filters = vec![ItemFilter {
                index: 1,
                name: item.name,
                quality: item.quality,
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
        let (pw, ph) = self.pole_size.unwrap_or_else(|| pole_footprint(name));
        let id = self.place_rect(name, tx, ty, pw, ph, None, |_| {})?;
        self.poles.push((id, tx, ty));
        Ok(id)
    }

    pub(crate) fn place_pole_if_free(&mut self, name: &str, tx: i32, ty: i32) -> Option<u32> {
        let (pw, ph) = self.pole_size.unwrap_or_else(|| pole_footprint(name));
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


pub(crate) fn parse_item_signal(item_key: &str) -> SignalId {
    let mut parts = item_key.splitn(2, '@');
    let name = parts.next().unwrap_or(item_key).to_string();
    let quality = parts.next().map(str::to_string);
    SignalId {
        signal_type: Some("item".to_string()),
        name,
        quality,
    }
}

#[test]
fn filtered_pickups_distinguish_quality() {
    let mut grid = GridBuilder::new();
    grid.place_filtered_inserter("fast-inserter", 0, 0, Direction::West, "circuit@rare")
        .unwrap();
    let item = &grid.entities[0].filters[0];
    assert_eq!(item.name, "circuit");
    assert_eq!(item.quality.as_deref(), Some("rare"));
}

/// Return the final pickup or drop on a vertical branch belt, including
/// long-handed inserters which pass over the adjacent belt.
fn last_transfer(
    grid: &GridBuilder,
    ports: &FluidPortRegistry,
    x: i32,
    rows: std::ops::Range<i32>,
    pickup: bool,
) -> Option<i32> {
    rows.rev().find(|&y| {
        [-2_i32, -1, 1, 2].into_iter().any(|dx| {
            let Some(e) = grid.entity_at(x + dx, y) else {
                return false;
            };
            let Some(dir) = e.direction.and_then(Direction::from_u8) else {
                return false;
            };
            let reach = if pickup { -dx } else { dx };
            dir.delta().0 * dx.abs() == reach && ports.inserter_reach(&e.name) == Some(dx.abs())
        })
    })
}

pub(crate) fn target_icons(plan: &BusPlan) -> Vec<Icon> {
    plan.target_outputs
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
        .collect()
}

#[path = "layout/packing.rs"]
mod packing;
mod ports;
#[path = "layout/production.rs"]
pub(crate) mod production;
pub use ports::ProductionPort;

pub fn generate_main_bus_blueprint(
    plan: &BusPlan,
    fluid_ports: &FluidPortRegistry,
    options: &LayoutOptions,
) -> Result<(Blueprint, LayoutReport), LayoutError> {
    if !plan.bus_opt.lines.is_empty() {
        return production::render_spaced(plan, fluid_ports, options);
    }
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

fn pack_dry_rows(branch: &BranchSpec) -> bool {
    can_pack_machine_rows(branch)
        || (branch.is_direct_drop
            && branch.beacon.is_none()
            && branch.machine_count > 1
            && branch.fluid_inputs.is_empty()
            && branch.fluid_outputs.is_empty())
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
    SharedCenter { min_height: usize },
}

#[derive(Clone, Copy)]
pub(crate) struct RowPolicy<'a> {
    pub packing: RowPacking,
    pub narrow: &'a [bool],
}

impl From<RowPacking> for RowPolicy<'_> {
    fn from(packing: RowPacking) -> Self {
        Self {
            packing,
            narrow: &[],
        }
    }
}

// With an odd count, a plain 50/50 splitter can strand a small
// ingredient on the shorter side for many minutes. Until that side
// backs up, throughput is bounded by the smaller machine count plus
// half the production available to the two sides. Keep a single column
// if even this optimistic bound falls short on a slow, internal feed.
fn starved_half(plan: &BusPlan, branch: &BranchSpec) -> bool {
    if branch.machine_count.is_multiple_of(2) || branch.exact_machines <= 0. {
        return false;
    }
    let small = (branch.machine_count / 2) as f64 / branch.exact_machines;
    if small >= 0.5 {
        return false;
    }
    branch.item_inputs.iter().take(2).any(|(key, rate)| {
        if *rate > 1. || plan.external_items.iter().any(|(k, _)| k == key) {
            return false;
        }
        let (mut required, mut available) = (0., 0.);
        for source in &plan.branches {
            if let Some((_, speed)) = source.item_outputs.iter().find(|(k, _)| k == key) {
                required += speed;
                available += speed * source.machine_count as f64 / source.exact_machines;
            }
        }
        required > 0. && small + available / (2. * required) < 1. - 1e-8
    })
}

#[test]
fn odd_rows_require_enough_supply_to_feed_the_longer_half() {
    let mut plan = crate::tests::many_plan(1, 5);
    let key = plan.branches[0].item_inputs[0].0.clone();
    let mut source = plan.branches[0].clone();
    source.item_inputs.clear();
    source.item_outputs = vec![(key, 0.1)];
    source.machine_count = 2;
    source.exact_machines = 1.9;
    plan.branches.push(source);
    let starved = |p: &BusPlan| starved_half(p, &p.branches[0]);
    assert!(!starved(&plan), "external input is not producer limited");
    plan.external_items.clear();
    assert!(
        starved(&plan),
        "two machines plus half the supply cannot cover five machines"
    );
    plan.branches[1].exact_machines = 1.5;
    assert!(
        !starved(&plan),
        "extra upstream capacity covers the long side"
    );
    plan.branches[1].exact_machines = 1.9;
    plan.branches[0].machine_count = 6;
    assert!(!starved(&plan));
}

fn center_column_height(
    branch: &BranchSpec,
    ports: &FluidPortRegistry,
    options: &LayoutOptions,
) -> Option<usize> {
    if branch.item_inputs.len() != 3
        || branch.item_outputs.len() != 1
        || branch.footprint.0 < 2
        || !can_pack_machine_rows(branch)
        || !branch.catalyst_items.is_empty()
        || options.belt_stack_size != 1
        || branch.machine_count < options.double_row_threshold.max(2)
        || branch
            .item_inputs
            .iter()
            .chain(&branch.item_outputs)
            .any(|(k, _)| ports.spoil_ticks(k).is_some())
    {
        return None;
    }
    // Both outer ingredients are split again. Keep at least 15
    // items/minute per pickup side after dividing a tall column.
    if branch.item_inputs[1].1 < 0.5 {
        return None;
    }
    let short = ports.arm(1, &options.inserter_name)?;
    let long = ports.arm(2, &options.long_inserter_name)?;
    let short_rate = ports.arm_rate(short, options.tech_bonuses);
    let long_rate = ports.arm_rate(long, options.tech_bonuses);
    let count = branch.machine_count as f64;
    // Inner arms share space with power poles. Each side has one pickup
    // and one output, with the long and short reaches exchanged.
    let inner = branch.item_inputs[2].1.max(branch.item_outputs[0].1) / count;
    let outer_short = (branch.item_inputs[0].1 / count / short_rate)
        .ceil()
        .max(1.);
    let outer_long = (branch.item_inputs[1].1 / count / long_rate).ceil().max(1.);
    let height = branch.footprint.1;
    if inner > short_rate.min(long_rate) || outer_short + outer_long >= f64::from(height) {
        return None;
    }
    Some(branch.machine_count * height as usize)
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
    let adjacent = plan.bus_opt.allocation != crate::bus_opt::Allocation::Individual
        && plan.branches.iter().any(|b| {
            pack_dry_rows(b)
                || b.beacon.is_none()
                    && b.machine_count > 1
                    && (!b.fluid_inputs.is_empty() || !b.fluid_outputs.is_empty())
                || b.machine_count == 1
                    && many_inputs::Feeds::side_inputs(b, fluid_ports, options).is_some()
                || (5..=6).contains(&b.item_inputs.len())
                    && many_inputs::woven_arm(b, fluid_ports, options).is_some()
        });
    let mixed = fluid_ports.arm(2, &options.long_inserter_name).is_some()
        && plan.branches.iter().any(|b| can_share_west_belt(b, belt_rate));
    [
        adjacent.then_some(RowPacking::Adjacent),
        mixed.then_some(RowPacking::AdjacentWithMixedBelts),
    ].into_iter().flatten()
}

pub(crate) fn center_packing(
    plan: &BusPlan,
    fluid_ports: &FluidPortRegistry,
    options: &LayoutOptions,
) -> Option<RowPacking> {
    // Halving the tallest eligible column sets a lower bound on the
    // remaining height. Shorter columns do not warrant extra routing.
    plan.branches
        .iter()
        .filter_map(|b| center_column_height(b, fluid_ports, options))
        .max()
        .filter(|&h| h >= 12)
        .map(|h| RowPacking::SharedCenter {
            min_height: h.div_ceil(2),
        })
}

pub(crate) fn generate_rows(
    plan: &BusPlan,
    fluid_ports: &FluidPortRegistry,
    options: &LayoutOptions,
    packing: RowPacking,
) -> Result<(Blueprint, LayoutReport), LayoutError> {
    generate_rows_cached(
        plan,
        fluid_ports,
        options,
        packing.into(),
        &mut RouteCache::default(),
    )
}

pub(crate) fn generate_rows_cached(
    plan: &BusPlan,
    fluid_ports: &FluidPortRegistry,
    options: &LayoutOptions,
    policy: RowPolicy<'_>,
    cache: &mut RouteCache,
) -> Result<(Blueprint, LayoutReport), LayoutError> {
    if options.belt_stack_size > 1 {
        let limit = options
            .output_inserter_name
            .as_deref()
            .map_or(1, |name| fluid_ports.arm_stack_limit(name))
            .min(options.tech_bonuses.max_belt_stack_size());
        if limit < options.belt_stack_size {
            return Err(LayoutError::UnsupportedStack(options.belt_stack_size));
        }
    }
    let (bp, mut report) = reference_layout_inner(plan, fluid_ports, options, policy, cache)?;
    report.routing_probes = cache.solved;
    report.reused_routing_probes = cache.reused;
    let (mut bp, mut report) = crate::compact::optimize(bp, report, plan, fluid_ports, options);
    // Bind sensors after the compactor has removed unused tiles and
    // rotated the return leg. Wire reach depends on the final positions.
    recirculation::attach(&mut bp, &mut report, plan, fluid_ports, options);
    freshness::limit_inputs(&mut bp, &mut report, plan, fluid_ports, options);
    pace::attach(&mut bp, &mut report, plan, fluid_ports, options);
    fluid_control::attach(&mut bp, &mut report, plan, fluid_ports, options);
    Ok((bp, report))
}

#[cfg(test)]
pub(crate) fn reference_layout(
    plan: &BusPlan,
    fluid_ports: &FluidPortRegistry,
    options: &LayoutOptions,
) -> Result<(Blueprint, LayoutReport), LayoutError> {
    reference_layout_inner(
        plan,
        fluid_ports,
        options,
        RowPacking::Spaced.into(),
        &mut RouteCache::default(),
    )
}

fn reference_layout_inner(
    plan: &BusPlan,
    fluid_ports: &FluidPortRegistry,
    options: &LayoutOptions,
    policy: RowPolicy<'_>,
    cache: &mut RouteCache,
) -> Result<(Blueprint, LayoutReport), LayoutError> {
    let mut channel_heights = BTreeMap::new();
    loop {
        match layout_with_channels(plan, fluid_ports, options, &channel_heights, policy, cache) {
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
    policy: RowPolicy<'_>,
    cache: &mut RouteCache,
) -> Result<(Blueprint, LayoutReport), LayoutError> {
    let packing = policy.packing;
    let mut grid = GridBuilder::with_options(options);
    let cleanup = perishables::Cleanup::new(plan, fluid_ports);
    let belt_spec = options.effective_belt_spec();

    let packed_item_rows = plan.bus_opt.packed_item_rows;
    let packed_fluid_rows = plan.bus_opt.packed_fluid_rows;
    let pipe_span = fluid_ports.underground_pipe_span();
    let mut bus = BusFabric::with_fluid_prototypes(
        belt_spec.clone(),
        &plan.bus_opt.item_tracks,
        &plan.bus_opt.fluid_tracks,
        packed_item_rows,
        packed_fluid_rows,
        fluid_ports,
    )
    .with_pipe_span(pipe_span);
    let east_export_set: std::collections::BTreeSet<String> = plan
        .target_outputs
        .iter()
        .chain(plan.overflow_items.iter())
        .chain(plan.terrain_demand_items.iter())
        .map(|(k, _)| k.clone())
        .collect();
    let mut router = ItemRouter::new(
        cache,
        &plan.bus_opt.item_tracks,
        &plan.external_items,
        &east_export_set,
        plan.branches.len(),
    );
    router.intakes = intakes::Intakes::new(plan, fluid_ports.available_pump_capacity());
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
    let recovering = plan
        .branches
        .iter()
        .any(|b| b.is_direct_drop && b.item_outputs.len() > 1);
    if !recovering {
        router.feeds = freshness::FeedPolicy::new(plan, belt_spec.items_per_sec);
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
    let mut mixed_input_branches = BTreeMap::new();
    let mut metered_inputs = Vec::new();
    let mut unmetered_inputs = Vec::new();
    let mut monitor_returns = |grid: &GridBuilder,
                               seg: &item_routing::UnifiedBranchResult,
                               branch: &BranchSpec,
                               x,
                               ys: std::ops::Range<i32>,
                               metered_inputs: &mut Vec<_>| {
        for (item, belt) in &seg.feedback {
            let hatches = fluid_ports.spoils_without_item(item);
            let fuel = fluid_ports.spoil_result(item).is_some()
                && plan
                    .cold_start_loops
                    .iter()
                    .flat_map(|c| &c.seeds)
                    .any(|s| s.fuel && s.item == *item && s.recipe == branch.recipe);
            if !hatches && !fuel {
                continue;
            }
            let Some(belt) = belt else {
                unmetered_inputs.push(item.clone());
                continue;
            };
            let outlet = if hatches && branch.item_outputs.len() == 1 {
                belt.outlet.as_deref().and_then(|c| {
                    let control = freshness::outlet_limit(grid, fluid_ports, c, x, ys.clone());
                    if control.is_none() {
                        unmetered_inputs.push(item.clone());
                    }
                    control
                })
            } else {
                None
            };
            // A fuel return feeds the burner alone. Keep more stock for
            // a catalyst that refills both return legs at once.
            let limit = (branch.machine_count as u32)
                .saturating_mul(4)
                .max(if hatches { 16 } else { 8 });
            metered_inputs.push(freshness::MeteredFeed {
                terminal: false,
                item: item.clone(),
                gate: belt.gate,
                readers: belt.readers.clone(),
                output_arm: None,
                limit,
                outlet,
            });
        }
    };
    let mut branch_summaries: Vec<BranchLayoutSummary> = Vec::new();
    let mut total_machines = 0usize;
    let mut total_beacons = 0usize;

    for (branch_idx, branch) in plan.branches.iter().enumerate() {
        let mut ports: Vec<ItemPort> = Vec::new();
        let mut lane_shares: Vec<LaneSharePort> = Vec::new();
        let mut fluid_pins: Vec<FluidPin> = Vec::new();
        let extra_y_min = channel_heights.get(&branch.index).copied().unwrap_or(0);
        let input_count = branch.item_inputs.len();
        let far_in_rate_per_m = branch
            .item_inputs
            .get(1)
            .map_or(0.0, |(_, r)| *r / branch.machine_count.max(1) as f64);
        let individual = plan.bus_opt.allocation == crate::bus_opt::Allocation::Individual;
        let direct = if individual {
            Some(
                many_inputs::Feeds::individual(branch)
                    .ok_or(LayoutError::InvalidProductionLines)?,
            )
        } else if packing != RowPacking::Spaced && branch.machine_count == 1 {
            many_inputs::Feeds::side_inputs(branch, fluid_ports, options)
        } else {
            None
        };
        let use_paired_feeds = direct.is_some() || input_count > 4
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
        let close_packed = packing != RowPacking::Spaced && pack_dry_rows(branch);
        let is_direct_drop = branch.is_direct_drop;
        let has_beacon = branch.beacon.is_some();
        let west_inputs_count = branch.item_inputs.len().min(2);
        let east_inputs_count = branch.item_inputs.len().saturating_sub(2).min(2);

        // A three/four-input column can free its outer west belt by putting
        // its first two ingredients on opposite sides of the inner belt.
        let center_input = matches!(packing,RowPacking::SharedCenter{min_height}
            if center_column_height(branch,fluid_ports,options).is_some_and(|h|h>=min_height));
        let compact_pair = !center_input && matches!(packing,RowPacking::AdjacentWithMixedBelts|RowPacking::SharedCenter{..})
            && !use_paired_feeds
            && can_share_west_belt(branch, belt_spec.items_per_sec);
        let lane_share_west =
            (compact_pair || has_beacon || long_arm.is_none()) && west_inputs_count >= 2;
        let west_belt_count = if let Some(feeds) = &direct {
            feeds.side_belts(Direction::West)
        } else if use_paired_feeds && has_beacon {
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

        // Both column types use the recipe's actual ports. Resolve them once
        // before choosing a double row or letting adjacent faces share taps.
        let fluid_bindings: Vec<(&str, Option<&FluidPortDef>, f64)> = branch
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
        let dr_ns_only = fluid_bindings.iter().all(|(_, p, _)| {
            p.is_some_and(|pd| matches!(pd.direction, Direction::North | Direction::South))
        });
        let dr_west_mirrorable = has_fluids
            && branch.can_mirror
            && fluid_bindings.len() <= 2
            && fluid_bindings.iter().all(|(_, p, _)| {
                p.is_some_and(|pd| pd.direction == Direction::West)
            });
        let dr_flush_side_pipe = dr_west_mirrorable
            && branch.item_inputs.is_empty()
            && fluid_bindings.len() == 1;
        let north_port_count = fluid_bindings
            .iter()
            .filter(|(_, p, _)| p.is_some_and(|pd| pd.direction == Direction::North))
            .count() as i32;
        let south_port_count = fluid_bindings
            .iter()
            .filter(|(_, p, _)| p.is_some_and(|pd| pd.direction == Direction::South))
            .count() as i32;

        let compact_wet = packing != RowPacking::Spaced
            && has_fluids
            && !has_beacon
            && !is_direct_drop
            && !use_paired_feeds
            && branch.machine_count > 1;
        let flush_side_ports = compact_wet
            && fluid_bindings.iter().all(|(_, p, _)| {
                p.is_some_and(|pd| matches!(pd.direction, Direction::East | Direction::West))
            });
        let shared_ports = if compact_wet && dr_ns_only {
            rows::Shared::check(
                branch.footprint,
                branch.can_mirror,
                fluid_bindings.iter().map(|(_, p, _)| *p),
            )
        } else {
            None
        };
        let is_spoil_buffer = branch.is_spoil_buffer;
        let furnace = fluid_ports
            .is_furnace(&branch.machine)
            .unwrap_or(is_direct_drop);
        let inventory = if furnace {
            INVENTORY_FURNACE_MODULES
        } else {
            INVENTORY_ASSEMBLING_MACHINE_MODULES
        };
        let machine_items = build_module_insert_plans(&branch.machine_modules, inventory);
        // Preserve ordinary furnace recipe annotations. A result chute
        // on an assembling machine still requires an explicit recipe.
        let explicit = !is_spoil_buffer && !(furnace && is_direct_drop);
        let recipe_opt = explicit.then(|| branch.recipe.clone());
        let recipe_quality = (explicit && !matches!(branch.recipe_quality.as_str(), "" | "normal"))
            .then(|| branch.recipe_quality.clone());
        let machine_quality = (!matches!(branch.machine_quality.as_str(), "" | "normal"))
            .then(|| branch.machine_quality.clone());
        let machine_gap = if close_packed || flush_side_ports {
            0
        } else if north_port_count > 0 && south_port_count > 0 {
            north_port_count + south_port_count + 1
        } else {
            (north_port_count + south_port_count).max(1)
        };
        let narrowed = policy.narrow.get(branch.index).copied().unwrap_or(false);
        let use_double_row = !use_paired_feeds
            && !narrowed
            && (input_count < 2 || long_arm.is_some())
            && !is_spoil_buffer
            && branch.machine_count >= options.double_row_threshold.max(2)
            && !has_beacon
            && (branch.item_inputs.len() <= 2 || center_input)
            && !starved_half(plan,branch)
            // A single sensor sums both sides. A slow short side can
            // otherwise close the return for the longer side as well.
            && (branch.machine_count.is_multiple_of(2) || !branch.item_outputs.iter()
                .any(|(k,_)|fluid_ports.spoils_without_item(k) && branch.item_inputs.iter().any(|(i,_)|i==k)))
            && !branch.item_outputs.is_empty()
            && (!has_fluids || ((dr_ns_only || dr_west_mirrorable) && fluid_bindings.len() <= 2));

        if use_double_row {
            prev_east_beacon = None;
            let num_item_outs = branch.item_outputs.len();
            let n_machines = branch.machine_count;
            let left_n = n_machines.div_ceil(2);
            let right_n = n_machines / 2;
            let machine_pitch = mh + machine_gap;
            let rows=rows::MachineRows::new(mh,machine_pitch,shared_ports);
            let branch_body_height = rows.body(left_n) + north_port_count + if rows.flipped(left_n.saturating_sub(1)){north_port_count}else{south_port_count};

            let dr_fluid_w = if has_fluids {
                (fluid_bindings.len() as i32) * 2 + 2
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
                let roi = co + 1 + i32::from(center_input);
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
            if center_input {
                let (item,rate)=&branch.item_inputs[2];
                ports.push(ItemPort{item, rate:-*rate,x:x_center_out+1});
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
            for (idx, (name, port, rate)) in fluid_bindings.iter().enumerate() {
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
            let dr_north_clearance = if north_port_count > 0 { north_port_count + 1 } else { 0 };
            let y_branch_top = y_entry_top + dr_north_clearance;
            let y_branch_bottom = y_branch_top + rows.body(left_n);
            let right_end = seg.x_right;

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
            let dr_out_rate = fluid_ports.arm_rate(dr_out_arm, options.tech_bonuses);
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
            let dr_in_rate = fluid_ports.arm_rate(dr_in_arm, options.tech_bonuses);
            let dr_needed_near = (dr_in0_per_m / dr_in_rate).ceil().max(1.0) as usize;
            let dr_la_rate = long_arm
                .map(|la| fluid_ports.arm_rate(la, options.tech_bonuses))
                .unwrap_or(3.0);
            let dr_needed_far = if west_inputs_count >= 2 {
                (dr_in1_per_m / dr_la_rate).ceil().max(1.0) as usize
            } else {
                0
            };

            // Avoid placing input inserters on rows occupied by West/East side fluid ports (e.g. EM-plant!).
            let dr_left_fluid_rows: Vec<i32> = fluid_bindings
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
            let dr_right_fluid_rows: Vec<i32> = fluid_bindings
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
                let my = y_branch_top + rows.offset(m_idx);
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
                    if is_direct_drop { Some(Direction::East) } else { has_fluids.then(|| rows.direction(m_idx)) },
                    |e| {
                        if rows.mirror(m_idx){e.mirror=Some(true);}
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
                if center_input {
                    grid.place_inserter(long_arm.ok_or(LayoutError::MissingInserter(2))?,x_left_out_ins,my+1,Direction::East)?;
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
                let my = y_branch_top + rows.offset(m_idx);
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
                    if is_direct_drop { Some(Direction::West) } else { has_fluids.then(|| rows.direction(m_idx)) },
                    |e| {
                        if dr_west_mirrorable || rows.mirror(m_idx) {e.mirror=Some(true);}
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
                if center_input {
                    grid.place_inserter(dr_in_arm,x_right_out_ins,my+1,Direction::West)?;
                    grid.place_inserter(long_arm.ok_or(LayoutError::MissingInserter(2))?,x_right_out_ins,my,Direction::East)?;
                } else if !is_direct_drop {
                    for dy in 0..dr_extra_out_arms {
                        if grid.is_free(x_right_out_ins, my + dy) {
                            grid.place_inserter(dr_out_arm, x_right_out_ins, my + dy, Direction::East)?;
                        }
                    }
                }
            }

            // Place outer input belts (starting directly at `y_entry_top = seg.y_bot + 1`!) + shared center output belt!
            if !branch.item_inputs.is_empty() {
                for x in [x_west_near, x_east_near] {
                    cleanup.column(&mut grid, &belt_spec, x, y_entry_top..y_branch_bottom, &branch.item_inputs[..1])?;
                }
                if west_inputs_count >= 2 {
                    for x in [x_west_far, x_east_far] {
                        cleanup.column(&mut grid, &belt_spec, x, y_entry_top..y_branch_bottom, &branch.item_inputs[1..2])?;
                    }
                }
            }
            if center_input {
                cleanup.column(&mut grid,&belt_spec,x_center_out+1,y_entry_top..y_branch_bottom,&branch.item_inputs[2..3])?;
            }
            let out_end = if is_direct_drop {
                y_branch_bottom
            } else {
                last_transfer(&grid, fluid_ports, x_center_out, y_entry_top..y_branch_bottom, false)
                    .map_or(y_branch_bottom, |y| y + 1)
            };
            for y in y_entry_top..out_end {
                grid.place_belt_spec(&belt_spec, x_center_out, y, Direction::North)?;
            }

            monitor_returns(&grid,&seg,branch,x_center_out,y_entry_top..y_branch_bottom,&mut metered_inputs);

            // Place fluid manifolds starting right at `y_entry_top`!
            for (f_col, xm, count_side, is_west_side, stagger, port_opt) in fluid_manifolds {
                let column=rows.column(
                    (xm,y_branch_top),mw,count_side,!is_west_side && dr_west_mirrorable,
                );
                column.connect(&mut grid,(f_col,y_entry_top),*port_opt,stagger,pipe_span,y_branch_bottom+south_port_count)?;
            }

            let (_, pole_h) = options.pole_size();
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
                let my = y_branch_top + rows.offset(m_idx);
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
                machine_rows: Some((y_branch_top, y_branch_bottom - 1)),
                is_double_row: true,
                used_free_routing: true,
            });
            cursor_x = right_end + 2;
            continue;
        }

        let mut west_fluid_count = 0i32;
        let mut has_east_side_fluid = false;
        for (_, p_opt, _) in &fluid_bindings {
            if let Some(p) = p_opt {
                match p.direction {
                    Direction::North | Direction::South => {},
                    Direction::West => west_fluid_count += 1,
                    Direction::East => has_east_side_fluid = true,
                }
            }
        }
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
        let row_arm = if direct.is_some() {
            None
        } else {
            many_inputs::woven_arm(branch, fluid_ports, options)
        };
        let machine_pitch = if use_paired_feeds && row_arm.is_some() {
            mh
        } else {
            geometry.map_or(mh + machine_gap, |g| g.machine_pitch)
        };
        let has_east_beacon = geometry.is_some_and(|g| g.dual_sided);
        let beacon_width = geometry.map_or(0, |g| g.beacon_size.0);

        let rows = rows::MachineRows::new(mh, machine_pitch, shared_ports);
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
        // Only the three-rail arrangement can turn both outer feeds
        // simultaneously. Keep the spaced layout as a routing fallback.
        let bus_merge = packing != RowPacking::Spaced
            && (5..=6).contains(&input_count)
            && mw >= 3
            && row_arm.is_some_and(|(_, reach)| reach == 2);
        let left_tap_margin = if individual {
            1
        } else if direct.is_some() {
            0
        } else if bus_merge {
            4
        } else if use_paired_feeds {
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

            let fluid_manifold_x = if let Some(feeds) = &direct {
                x_east_out_belt + feeds.side_belts(Direction::East) as i32 + 2
            } else if use_paired_feeds {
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

            let feeds = if let Some(feeds) = &direct {
                Some(feeds.shifted(x_machine))
            } else if use_paired_feeds {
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
                    fluid_ports.arm_rate(fast_arm, options.tech_bonuses),
                    bus_merge,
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
                if feeds.routed_heads {
                    lane_shares.extend(feeds.shared_inputs(branch));
                }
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
            let branch_body_height = top_clearance
                + rows.body(n_machines)
                + if rows.flipped(n_machines.saturating_sub(1)) {
                    north_port_count
                } else {
                    south_port_count
                };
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
            let id=port.record(seg.y_bot, &grid, belt_spec.items_per_sec, &mut mixed_belt_inputs)?;
            mixed_input_branches.insert(id,branch_idx);
        }
        let y_branch_top = shared_y_branch_top.unwrap_or(y_entry_top + top_clearance);
        let y_branch_bottom = y_branch_top + rows.body(n_machines);
        let x_branch_end = seg.x_right.max(branch_body_right);

        // 1. Place machines + inserters.
        let west_fluid_rows = transfer::west_pipes(branch, fluid_ports);
        let split_pickup = transfer::pickup(branch, fluid_ports, options).filter(|_| {
            !use_paired_feeds && !recovering && !router.feeds.buffers.contains_key(&branch.index)
        });
        let packed_poles = (has_beacon && machine_pitch == mh)
            .then(|| power::packed_pole_rows(n_machines, mh, options));

        for m_idx in 0..n_machines {
            let my = y_branch_top + rows.offset(m_idx);
            let machine_dir = if is_direct_drop {
                Some(Direction::East)
            } else {
                has_fluids.then(|| rows.direction(m_idx))
            };
            grid.place_rect(&branch.machine, x_machine, my, mw, mh, machine_dir, |e| {
                if rows.mirror(m_idx){e.mirror=Some(true);}
                e.recipe = recipe_opt.clone();
                e.recipe_quality = recipe_quality.clone();
                e.quality = machine_quality.clone();
                e.items = machine_items.clone();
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

            let in_belt_rate = fluid_ports.arm_rate(in_ins_name, options.tech_bonuses);
            let out_belt_rate = fluid_ports.arm_rate(out_ins_name, options.tech_bonuses);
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
            let reserve_pole_row = packed_poles.as_ref().and_then(|rows| rows[m_idx]);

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
                    let meter = if is_direct_drop && branch.item_inputs.len() == 1
                        && fluid_ports.spoil_result(&branch.item_inputs[0].0).is_some()
                        && plan.branches.iter().any(|b| !b.is_direct_drop && b.item_inputs.iter().any(|(k,_)| k == &branch.item_inputs[0].0))
                    {
                        fluid_ports.metering_arm(branch.item_inputs[0].1 / n_machines as f64)
                    } else { None };
                    grid.place_rect(meter.unwrap_or(in_ins_name), x_west_ins, my + r0, 1, 1, Some(Direction::West),
                        |e| e.override_stack_size = meter.map(|_| 1))?;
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
                    let la_rate = fluid_ports.arm_rate(la, options.tech_bonuses);
                    needed_west_near = (item0_per_m / in_belt_rate).ceil().max(1.0) as usize;
                    needed_west_far = (item1_per_m / la_rate).ceil().max(1.0) as usize;
                } else if lane_share_west {
                    // Two unfiltered arms can both be busy picking the
                    // dominant ingredient. If that lane alone needs more
                    // than one arm, keep a third pickup for the other lane.
                    // The other pickups stay flexible to cover bursts.
                    let major = &branch.item_inputs[0];
                    let minor = &branch.item_inputs[1];
                    let major_rate = major.1 / n_machines as f64;
                    let separate = major_rate > in_belt_rate && minor.1 > 0.
                        && minor.1 < major.1 && free_west_rows.len() >= 3;
                    if let Some(&r1) = free_west_rows.get(ri) {
                        if separate && fluid_ports.can_filter(in_ins_name) {
                            grid.place_filtered_inserter(in_ins_name, x_west_ins, my + r1, Direction::West, &minor.0)?;
                        } else {
                            grid.place_inserter(in_ins_name, x_west_ins, my + r1, Direction::West)?;
                        }
                        placed_west_near += 1;
                        ri += 1;
                    }
                    let combined = (west_sum_per_m / in_belt_rate).ceil() as usize;
                    needed_west_near = if separate {
                        combined.max((major_rate / in_belt_rate).ceil() as usize + 1)
                    } else {
                        combined.max(1)
                    };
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
                    // With a nearly full lane, a single swinging arm can
                    // miss the remaining gaps. A narrowed row loses the
                    // second unloading side. Give busy machines another
                    // independent pickup position or retain the wider row.
                    // The unloaded prototype cycle overstates the rate
                    // when a bulk hand must wait for gaps between stacks.
                    let busy_lane = out_sum_per_m >= 0.70 * out_belt_rate || narrowed
                        && out_sum_per_m * n_machines as f64 > 0.85 * crate::belt_lanes::lane_capacity(belt_spec.items_per_sec)
                        && out_sum_per_m > 0.5 * out_belt_rate;
                    let needed_out = ((out_sum_per_m / out_belt_rate).ceil() as usize)
                        .max(if busy_lane { 2 } else { 1 });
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
                    if narrowed && placed_out < needed_out {
                        return Err(LayoutError::MissingOutputPort(branch.recipe.clone()));
                    }
                }
            }

            if let Some(arm) = split_pickup {
                grid.place_inserter(arm, x_east_ins, my + 1, Direction::East)?;
            } else if !use_paired_feeds && has_east_far_belt {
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
                let la_rate = fluid_ports.arm_rate(la, options.tech_bonuses);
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
            let near_count = if lane_share_west { west_inputs_count } else { 1 };
            cleanup.column(&mut grid, &belt_spec, x_west_near_belt, y_entry_top..y_branch_bottom, &branch.item_inputs[..near_count])?;
            if west_inputs_count >= 2 && !lane_share_west {
                cleanup.column(&mut grid, &belt_spec, x_west_far_belt, y_entry_top..y_branch_bottom, &branch.item_inputs[1..2])?;
            }
        }
        if split_pickup.is_some() {
            transfer::place(
                &mut grid,
                &belt_spec,
                x_east_out_belt,
                y_entry_top,
                y_branch_bottom,
                (0..n_machines).map(|i| y_branch_top + rows.offset(i)),
            )?;
        } else if !branch.item_outputs.is_empty() {
            let out_end = if use_paired_feeds {
                y_branch_top
            } else if is_direct_drop {
                y_branch_bottom
            } else {
                last_transfer(
                    &grid,
                    fluid_ports,
                    x_east_out_belt,
                    y_entry_top..y_branch_bottom,
                    false,
                )
                .map_or(y_branch_bottom, |y| y + 1)
            };
            let buffer = if recovering {
                freshness::shared_input_buffer(plan, branch)
            } else {
                router.feeds.buffers.get(&branch.index).copied()
            };
            for y in y_entry_top..out_end {
                let id = grid.place_belt_spec(&belt_spec, x_east_out_belt, y, Direction::North)?;
                if let Some((key, limit)) = buffer
                    && let Some(e) = grid.entity_at(x_east_out_belt - 1, y)
                    && e.direction == Some(Direction::West.as_u8())
                    && fluid_ports.inserter_reach(&e.name) == Some(1)
                {
                    metered_inputs.push(freshness::MeteredFeed {
                        terminal: false,
                        item: key.to_owned(),
                        gate: e.entity_number,
                        readers: vec![id],
                        output_arm: Some(e.name.clone()),
                        limit,
                        outlet: None,
                    });
                }
            }
        }
        monitor_returns(
            &grid,
            &seg,
            branch,
            x_east_out_belt,
            y_entry_top..y_branch_bottom,
            &mut metered_inputs,
        );
        if split_pickup.is_none() && !use_paired_feeds && has_east_far_belt {
            if east_inputs_count >= 2 {
                // 1-tile West turn from `LaneSharePort` (`x_east_far_belt + 1`) into `x_east_far_belt`!
                grid.place_belt_spec(&belt_spec, x_east_far_belt + 1, y_entry_top, Direction::West)?;
            }
            cleanup.column(
                &mut grid,
                &belt_spec,
                x_east_far_belt,
                y_entry_top..y_branch_bottom,
                &branch.item_inputs[2..],
            )?;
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
                (fast_arm, fluid_ports.can_filter(fast_arm)),
                row_arm,
            )?;
            if !feeds.routed_heads {
                for port in feeds.shared_inputs(branch) {
                    let id=port.record(y_entry_top + 1, &grid, belt_spec.items_per_sec, &mut mixed_belt_inputs)?;
                    mixed_input_branches.insert(id,branch_idx);
                }
            }
        }

        // 5. Place fluid manifolds starting directly at `y_entry_top` + connect machine fluid ports!
        for (b_idx, port_opt, f_col) in fluid_manifolds {
            let column=rows.column((x_machine,y_branch_top),mw,n_machines,false);
            let entry = router.intakes.extend(&mut grid,branch_idx,&fluid_pins,
                (f_col,y_entry_top),y_branch_top-1-port_stagger[b_idx])?;
            column.connect(&mut grid,(f_col,entry),port_opt,port_stagger[b_idx],pipe_span,y_branch_bottom+south_port_count)?;
        }

        // 6. Place electric poles to guarantee 100% power coverage + 1 connected power grid!
        // NEVER place poles on inter-segment bus belt/fluid rows before `bus.finalize()`!
        let (_, pole_h) = options.pole_size();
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
            let my = y_branch_top + rows.offset(m_idx);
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
                let gap_y = my + packed_poles.as_ref().and_then(|rows| rows[m_idx])
                    .unwrap_or(mh - i32::from(machine_pitch == mh));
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
            machine_rows: Some((y_branch_top, y_branch_bottom - 1)),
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
    let (mut bus_item_lanes, bus_fluid_lanes) = bus.finalize(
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

    let unsorted_exports =
        cleanup.sort_exports(&mut grid, &belt_spec, plan, &mut bus_item_lanes)?;
    let cleanup_chests = grid
        .entities
        .iter()
        .filter(|e| e.name == "steel-chest")
        .count()
        .saturating_sub(
            plan.branches
                .iter()
                .filter(|b| b.is_spoil_buffer)
                .map(|b| b.machine_count)
                .sum(),
        );

    // 10. Horizontal Main Bus power backbone above `y = 0` (at `-ph` so 2x2 poles stay clear of row 0).
    let (_, pole_h) = options.pole_size();
    let mut bx = 0;
    while bx <= x_bus_end {
        grid.place_pole_if_free(&options.pole_name, bx, -pole_h);
        bx += ((options.pole_wire_reach - 1.5).floor() as i32).max(4);
    }

    let geom = crate::topology::Geometry::new(plan, options);
    for (x, y) in power::missing(
        &grid.entities,
        &grid.poles,
        &geom,
        fluid_ports,
        options,
        |(x, y)| grid.is_free(x, y),
    ) {
        grid.place_pole(&options.pole_name, x, y)?;
    }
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

    let icons = target_icons(plan);
    let label = format!("Metatorio Bus: {}", plan.name);
    let mut description = format!(
        "Auto-generated by metatorio-blueprint (Factorio 2.1) | {} branches, {} machines, {} packed bus rows",
        plan.branches.len(),
        total_machines,
        packed_item_rows + packed_fluid_rows
    );
    append_operation_notes(&mut description, plan, cleanup_chests);
    if !unsorted_exports.is_empty() {
        description.push_str(&format!(
            "\nFilter spoilage at the outlets for {}.",
            unsorted_exports.join(", ")
        ));
    }

    let mut blueprint = Blueprint::new(label.clone(), Some(description), icons);
    let total_entities = grid.entities.len();
    let total_poles = grid.poles.len();
    let total_wires = wires.len();
    blueprint.entities = grid.entities;
    blueprint.wires = wires;

    let report = LayoutReport {
        dense: false,
        line_bounds:Vec::new(), additional_machines:0,
        label,
        total_entities,
        total_machines,
        total_beacons,
        total_poles,
        total_wires,
        bus_item_lanes,
        mixed_belt_inputs,
        mixed_input_branches,
        circulating_inputs:Vec::new(),
        bus_fluid_lanes,
        branch_layouts: branch_summaries,
        compaction: None,
        routing_fallback: None,
        cleanup_chests,
        routing_probes: 0,
        reused_routing_probes: 0,
        height_splits: 0,
        narrowed_branches: policy.narrow.iter().filter(|&&single| single).count(),
        metered_inputs,
        paced_output: None,
        branch_clocks: Vec::new(),
        export_quota: None,
        bank_quotas: Vec::new(),
        fluid_controls: Vec::new(),
        work_clocks: Vec::new(),
        unmetered_inputs,
        unsorted_exports,
        bounding_box: (min_x, min_y, max_x, max_y),
    };

    Ok((blueprint, report))
}

fn append_operation_notes(description: &mut String, plan: &BusPlan, cleanup_chests: usize) {
    for component in &plan.cold_start_loops {
        if component.seeds.is_empty() {
            description.push_str(&format!(
                "\nPrime {} with {}",
                component.recipes.join(" / "),
                component.suggested_seed
            ));
        }
        for seed in &component.seeds {
            description.push_str(&format!(
                "\nStart {} [{}] with {} {} per {} ({} machines, {} slots)",
                seed.recipe,
                seed.recipe_quality,
                seed.per_machine,
                seed.item,
                seed.machine,
                seed.machines,
                if seed.fuel { "fuel" } else { "input" }
            ));
        }
    }
    if cleanup_chests > 0 {
        description.push_str(&format!(
            "\nEmpty {cleanup_chests} spoilage collection chests regularly."
        ));
    }
}

pub(crate) fn build_pole_mst_wires(poles: &[(u32, i32, i32)], max_reach: f64) -> Vec<[u32; 4]> {
    build_wire_forest(poles, max_reach, WIRE_CONNECTOR_POLE_COPPER)
}

// All connected entities here occupy a single tile. Rotating or translating
// the entire group preserves both the distance and the stable tie-break.
fn build_wire_forest(poles: &[(u32, i32, i32)], max_reach: f64, connector: u32) -> Vec<[u32; 4]> {
    power::forest(poles, max_reach, connector)
}

fn bridge_power_grid_components(grid: &mut GridBuilder, pole_name: &str, wire_reach: f64) {
    let size = grid.pole_size.unwrap_or_else(|| pole_footprint(pole_name));
    loop {
        let sites = power::bridge(&grid.poles, wire_reach, size, |(x, y)| {
            (0..size.0).all(|dx| (0..size.1).all(|dy| grid.is_free(x + dx, y + dy)))
        });
        if sites.is_empty() {
            break;
        }
        for (x, y) in sites {
            if grid.place_pole_if_free(pole_name, x, y).is_none() {
                return;
            }
        }
    }
}
