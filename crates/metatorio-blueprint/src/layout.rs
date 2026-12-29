//! Physical equipment, placement grid and verified factory boundary.
use std::collections::{HashMap, HashSet};

use serde::{Deserialize, Serialize};

use crate::schema::{BlueprintEntity, Direction, Icon, SignalId};
use crate::{Blueprint, FluidPortRegistry, extract::FactoryPlan};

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
}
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

/// Placement trials only control the individual-machine search. The
/// structured packers still run when this budget is zero. Physical limits
/// apply to all candidates including their supply network and power.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct SearchLimits {
    /// When set, even the number of transmitters seen by each receiver
    /// must match the LP. Otherwise search material-equivalent counts too.
    pub fixed_beacons: bool,
    pub placement_trials: usize,
    pub seed: u32,
    pub max_width: Option<u32>,
    pub max_height: Option<u32>,
    pub max_extra_machines: Option<usize>,
}
impl Default for SearchLimits {
    fn default() -> Self {
        Self {
            fixed_beacons: false,
            placement_trials: crate::dense::DEFAULT_PLACEMENT_TRIALS,
            seed: 0,
            max_width: None,
            max_height: None,
            max_extra_machines: None,
        }
    }
}
/// A perimeter selection for an independent group of ports. `Same`
/// searches all four edges and keeps this group on one of them.
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(
    Debug, Default, Copy, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema,
)]
#[serde(rename_all = "snake_case")]
pub enum InputSide {
    #[default]
    Any,
    Same,
    North,
    East,
    South,
    West,
}

impl InputSide {
    pub fn directions(self) -> &'static [Direction] {
        use Direction::*;
        match self {
            Self::Any => &[],
            Self::Same => &[North, East, South, West],
            Self::North => &[North],
            Self::East => &[East],
            Self::South => &[South],
            Self::West => &[West],
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LayoutOptions {
    pub belt_tier: BeltTier,
    /// Optional custom belt specification (overrides `belt_tier` speed & underground span).
    pub belt_spec: Option<BeltSpec>,
    /// Resolved by the catalog when entering the router. Carries pump
    /// orientation to geometry-only consumers without choosing equipment.
    #[serde(skip)]
    pub pump_name: Option<String>,
    pub inserter_name: String,
    /// One grade for machine, sorting and cleanup inserters. Hand
    /// capacity and stack height remain tied to the researched bonuses.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub inserter_quality: Option<crate::LogisticsQuality>,
    /// Supply and wire bonuses are added to the original pole prototype.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pole_quality: Option<crate::LogisticsQuality>,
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
    #[serde(default)]
    pub search: SearchLimits,
    #[serde(default)]
    pub input_side: InputSide,
    /// External solid outputs only. Fluid outlets retain their original orientation.
    #[serde(default)]
    pub output_side: InputSide,
    /// Selected net product keys (including quality), one decision per product.
    #[serde(default, skip_serializing_if = "std::collections::BTreeSet::is_empty")]
    pub boxed_outputs: std::collections::BTreeSet<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub roboport: Option<crate::RoboportSpec>,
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
    pub(crate) fn with_pipes<'a>(
        &'a self,
        pipes: &crate::PipeFamily,
    ) -> std::borrow::Cow<'a, Self> {
        if self.pump_name.as_deref() == pipes.pump_name() {
            return std::borrow::Cow::Borrowed(self);
        }
        let mut placed = self.clone();
        placed.pump_name = pipes.pump_name().map(str::to_owned);
        std::borrow::Cow::Owned(placed)
    }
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

    pub fn supply_distance(&self) -> f64 {
        self.base_supply_distance()
            + self
                .pole_quality
                .as_ref()
                .map_or(0., |q| q.supply_distance_bonus)
    }

    fn base_supply_distance(&self) -> f64 {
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
        self.belt_spec.clone().unwrap_or_else(|| {
            BeltSpec::from_tier(self.belt_tier).with_stack_size(self.belt_stack_size)
        })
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
        let mut opts = Self {
            pump_name: catalog.pipes.pump_name().map(str::to_owned),
            ..Self::default()
        };

        if let Some(pole) = pole_name
            .and_then(|n| catalog.pole_by_name(n))
            .or_else(|| catalog.default_pole())
        {
            opts.set_pole(pole);
        } else {
            opts.pole_name.clear();
        }

        let (eff_stack, stack_warn) = catalog.clamp_stack_size(requested_stack_size);
        if let Some(w) = stack_warn {
            warnings.push(w);
        }
        opts.belt_stack_size = eff_stack;
        opts.tech_bonuses = catalog.tech_bonuses;

        let belt_fam = belt_name
            .and_then(|n| catalog.belt_by_name(n))
            .or_else(|| catalog.best_belt());
        opts.belt_spec = belt_fam.map(|family| family.to_belt_spec(eff_stack));
        // A standalone fixture can opt into vanilla defaults. A catalog
        // never selects equipment by its name or invents a locked arm.
        opts.inserter_name = catalog
            .pick_inserter(1, 2.0, 1, None)
            .map(|i| i.name.clone())
            .unwrap_or_default();
        opts.long_inserter_name = catalog
            .pick_inserter(2, 1.0, 1, None)
            .map(|i| i.name.clone())
            .unwrap_or_default();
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
            pump_name: None,
            inserter_name: "fast-inserter".to_string(),
            inserter_quality: None,
            pole_quality: None,
            output_inserter_name: None,
            belt_stack_size: 1,
            tech_bonuses: crate::TechBonuses::default(),
            long_inserter_name: "long-handed-inserter".to_string(),
            pole_name: "medium-electric-pole".to_string(),
            pole_wire_reach: 9.0,
            pole_supply_radius: 3,
            pole_spec: None,
            input_side: InputSide::Any,
            boxed_outputs: Default::default(),
            output_side: InputSide::Any,
            roboport: None,
            search: Default::default(),
            pace_recovery: default_pacing(),
            include_port_labels: false,
            include_sandbox_io: false,
        }
    }
}

/// Material-balance witness in units of the LP's fully loaded machine.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BeaconAdjustment {
    pub recipe: String,
    pub planned_coverage: usize,
    pub required: f64,
    pub installed: f64,
    pub receivers: Vec<ReceiverLoad>,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ReceiverLoad {
    pub branch: usize,
    /// Index of this receiver among the branch's machines in blueprint order.
    #[serde(default)]
    pub ordinal: usize,
    pub coverage: usize,
    pub relative_capacity: f64,
    pub utilization: f64,
}

impl ReceiverLoad {
    /// Same physical receiver for live verification and the interactive map.
    /// A bank may contain several identical machines, including furnaces
    /// with no explicit recipe in the blueprint.
    pub fn entity<'a>(
        &self,
        blueprint: &'a crate::schema::Blueprint,
        branches: &[BranchLayoutSummary],
    ) -> Option<&'a crate::schema::BlueprintEntity> {
        let b = branches.get(self.branch)?;
        blueprint
            .entities
            .iter()
            .filter(|e| e.name == b.machine && b.contains_machine(e.position.x, e.position.y))
            .nth(self.ordinal)
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct LayoutReport {
    /// Extra machines relative to rounding each solved production unit once.
    #[serde(default)]
    pub additional_machines: usize,
    pub label: String,
    /// Sandbox equipment and signal labels are appended after the production
    /// footprint is fixed. Keep its extent verifiable after a codec round trip.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub production_entities: Option<usize>,
    #[serde(default)]
    pub total_roboports: usize,
    pub total_entities: usize,
    pub total_machines: usize,
    pub total_beacons: usize,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub beacon_adjustments: Vec<BeaconAdjustment>,
    pub total_poles: usize,
    pub total_wires: usize,
    /// Candidates that made it through routing and power.
    pub routed_candidates: usize,
    pub rejected_by_limits: usize,
    /// Entity IDs of isolated underground inputs used as pickup stops.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub underground_terminals: Vec<u32>,
    pub item_ports: Vec<ProductionPort>,
    /// Actual storage destinations, excluded from the external belt budget.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub output_chests: Vec<OutputChest>,
    pub fluid_ports: Vec<ProductionPort>,
    /// Intake positions on the original process network. Extending an
    /// external pipeline must not move a regulated pump or its reader.
    #[serde(default, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub fluid_intake_anchors: std::collections::BTreeMap<String, (i32, i32)>,
    pub branch_layouts: Vec<BranchLayoutSummary>,
    pub bounding_box: (i32, i32, i32, i32),
    /// Steel chests reserved for spoiled ingredients and spoiled fuel.
    #[serde(default)]
    pub cleanup_chests: usize,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub metered_inputs: Vec<freshness::MeteredFeed>,
    /// Pure imports whose physical reach and pickup controls must be
    /// checked again after placement. Ordinary and return lines omit it.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub segmented_inputs: Vec<String>,
    /// Dedicated feeds whose estimated residence time exceeds the
    /// recommended reserve. A warning, not a placement constraint.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub spoilage_risks: Vec<String>,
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
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub recovery_loops: Vec<RecoveryLoop>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub mixed_loops: Vec<MixedLoop>,
    /// At least one required gate or reader could not be placed for this item.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub unmetered_inputs: Vec<String>,
}
impl LayoutReport {
    pub(crate) fn fluid_anchor(&self, port: &ProductionPort) -> (i32, i32) {
        if !port.output
            && let Some(&tile) = self.fluid_intake_anchors.get(&port.resource)
        {
            return tile;
        }
        port.tile()
    }
}

/// A monitored recirculating belt. Material flows on the branches are
/// gross rates, while the external pins carry only net replenishment.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MixedLoop {
    pub makers: Vec<MixedMaker>,
    pub receiver: usize,
    pub tiles: Vec<u32>,
    pub feeds: Vec<MixedFeed>,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MixedMaker {
    pub branch: usize,
    pub release: MixedFeed,
    pub product_belt: u32,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MixedFeed {
    pub item: String,
    pub gate: u32,
    pub limit: u32,
}
impl MixedLoop {
    pub(crate) fn stamped(&self, first: usize, offset: u32) -> Self {
        let mut m = self.clone();
        for a in &mut m.makers {
            a.branch += first;
            a.product_belt += offset;
            a.release.gate += offset;
        }
        m.receiver += first;
        for t in &mut m.tiles {
            *t += offset;
        }
        for f in &mut m.feeds {
            f.gate += offset;
        }
        m
    }
    pub(crate) fn owns(&self, branch: usize) -> bool {
        self.makers.iter().any(|a| a.branch == branch)
    }
    pub(crate) fn net_input(&self, plan: &FactoryPlan, item: &str) -> Option<f64> {
        let mut rate = 0.;
        for a in &self.makers {
            if let Some((_, r)) = plan
                .branches
                .get(a.branch)?
                .item_inputs
                .iter()
                .find(|(k, _)| k == item)
            {
                rate += r;
            }
        }
        if let Some((_, r)) = plan
            .branches
            .get(self.receiver)?
            .item_outputs
            .iter()
            .find(|(k, _)| k == item)
        {
            rate -= r;
        }
        (rate > 0.).then_some(rate)
    }
}

/// Physical IDs for a low-priority, inventory-limited disposal route.
/// Its units are auxiliary machines. No LP production is attributed to them.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RecoveryLoop {
    pub item: String,
    pub feed: u32,
    pub units: [u32; 2],
    pub bins: [u32; 2],
    pub hands: [u32; 2],
}

/// An internal delivery sink. The entity number is bound to a physical
/// container and survives rigid turns, like the reader of a quota gate.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct OutputChest {
    pub resource: String,
    pub rate: f64,
    pub entity: u32,
}

/// One physical connection on a clean blueprint. The side faces out
/// of the installation regardless of the direction of the material.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ProductionPort {
    pub resource: String,
    pub x: i32,
    pub y: i32,
    pub side: Direction,
    pub output: bool,
    /// A zero-rate outlet drains occasional surplus.
    pub rate: f64,
}
impl ProductionPort {
    pub fn tile(&self) -> (i32, i32) {
        (self.x, self.y)
    }
    pub fn travel(&self) -> Direction {
        if self.output {
            self.side
        } else {
            self.side.opposite()
        }
    }
    pub fn relief(&self) -> bool {
        self.output && self.rate == 0.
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
    /// overlap in X and face the same direction in a compact layout.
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

pub(crate) mod duty;
pub(crate) mod fluid_control;
mod intakes;
pub(crate) mod mixed;
pub(crate) mod power;
pub use fluid_control::FluidControl;
#[path = "freshness.rs"]
pub(crate) mod freshness;
pub(crate) mod pace;
pub(crate) mod quota;
pub(crate) mod sorting;
pub use pace::PacedOutput;
pub use quota::ExportQuota;

#[derive(Debug)]
pub enum LayoutError {
    TileCollision {
        tile: (i32, i32),
        existing_entity: u32,
        new_entity_name: String,
    },
    OccupiedSplitterOutlet {
        x: i32,
        y: i32,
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
            Self::OccupiedSplitterOutlet { x, y } => {
                write!(f, "splitter outlet at ({x}, {y}) is reserved")
            }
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
    pub(crate) fn new() -> Self {
        Self {
            next_id: 1,
            entities: Vec::new(),
            occupied: HashMap::new(),
            unused_outlets: HashSet::new(),
            poles: Vec::new(),
            pole_size: None,
        }
    }

    /// Reverse the working coordinate frame while packing the far side of
    /// shared belt routes. Entity ids and wire endpoints stay unchanged.
    /// The reflection of tile y is (axis - y), hence the extra unit for
    /// entity centres. Executed before pipes and power are routed.
    pub(crate) fn reflect_rows(&mut self, axis: i32) {
        self.reflect(axis, false)
    }

    pub(crate) fn reflect_columns(&mut self, axis: i32) {
        self.reflect(axis, true)
    }

    fn reflect(&mut self, axis: i32, horizontal: bool) {
        debug_assert!(self.poles.is_empty());
        let flip = |(x, y)| {
            if horizontal {
                (axis - x, y)
            } else {
                (x, axis - y)
            }
        };
        self.occupied = std::mem::take(&mut self.occupied)
            .into_iter()
            .map(|(p, id)| (flip(p), id))
            .collect();
        self.unused_outlets = std::mem::take(&mut self.unused_outlets)
            .into_iter()
            .map(flip)
            .collect();
        for e in &mut self.entities {
            let (coord, face, back) = if horizontal {
                (&mut e.position.x, Direction::East, Direction::West)
            } else {
                (&mut e.position.y, Direction::North, Direction::South)
            };
            *coord = f64::from(axis + 1) - *coord;
            if let Some(d) = e.direction.as_mut() {
                if *d == face.as_u8() {
                    *d = back.as_u8();
                } else if *d == back.as_u8() {
                    *d = face.as_u8();
                }
            }
            for s in [&mut e.input_priority, &mut e.output_priority]
                .into_iter()
                .flatten()
            {
                *s = match s.as_str() {
                    "left" => "right".into(),
                    "right" => "left".into(),
                    _ => continue,
                };
            }
        }
    }

    /// Remove redundant devices from an unwired cell before it is stamped.
    /// Return the new id (zero for omitted entities) for each old id.
    pub(crate) fn retain_unwired(
        &mut self,
        mut keep: impl FnMut(&BlueprintEntity) -> bool,
    ) -> Vec<u32> {
        debug_assert!(self.poles.is_empty());
        let mut map = vec![0; self.next_id as usize];
        self.next_id = 1;
        self.entities.retain_mut(|e| {
            if !keep(e) {
                return false;
            }
            map[e.entity_number as usize] = self.next_id;
            e.entity_number = self.next_id;
            self.next_id += 1;
            true
        });
        self.occupied.retain(|_, id| {
            *id = map[*id as usize];
            *id != 0
        });
        map
    }

    /// Stamp a disjoint production group before pipes, power and wires.
    /// All entity references in the group are offset by the same amount.
    pub(crate) fn stamp(&mut self, group: &Self, dx: i32, dy: i32) -> Result<u32, LayoutError> {
        debug_assert!(group.poles.is_empty());
        let offset = self.next_id - 1;
        for (&(x, y), &i) in &group.occupied {
            let tile = (x + dx, y + dy);
            if let Some(&existing_entity) = self.occupied.get(&tile) {
                return Err(LayoutError::TileCollision {
                    tile,
                    existing_entity,
                    new_entity_name: group.entities[i as usize - 1].name.clone(),
                });
            }
            if self.unused_outlets.contains(&tile) {
                return Err(LayoutError::OccupiedSplitterOutlet {
                    x: tile.0,
                    y: tile.1,
                });
            }
        }
        for &(x, y) in &group.unused_outlets {
            if self.occupied.contains_key(&(x + dx, y + dy)) {
                return Err(LayoutError::OccupiedSplitterOutlet {
                    x: x + dx,
                    y: y + dy,
                });
            }
        }
        self.entities
            .extend(group.entities.iter().cloned().map(|mut e| {
                e.entity_number += offset;
                e.position.x += dx as f64;
                e.position.y += dy as f64;
                e
            }));
        self.occupied.extend(
            group
                .occupied
                .iter()
                .map(|(&(x, y), &i)| ((x + dx, y + dy), i + offset)),
        );
        self.unused_outlets
            .extend(group.unused_outlets.iter().map(|&(x, y)| (x + dx, y + dy)));
        self.next_id += group.next_id - 1;
        Ok(offset)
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

    pub(crate) fn release_outlet(&mut self, x: i32, y: i32) {
        self.unused_outlets.remove(&(x, y));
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
            id,
            name,
            tx as f64 + w as f64 / 2.0,
            ty as f64 + h as f64 / 2.0,
        );
        entity.direction = direction.map(Direction::as_u8);
        configure(&mut entity);
        self.entities.push(entity);
        Ok(id)
    }

    pub(crate) fn place_belt_spec(
        &mut self,
        spec: &BeltSpec,
        tx: i32,
        ty: i32,
        dir: Direction,
    ) -> Result<u32, LayoutError> {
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

    pub(crate) fn place_pipe(&mut self, name: &str, tx: i32, ty: i32) -> Result<u32, LayoutError> {
        self.place_rect(name, tx, ty, 1, 1, None, |_| {})
    }

    pub(crate) fn place_pipe_to_ground(
        &mut self,
        name: &str,
        tx: i32,
        ty: i32,
        dir: Direction,
    ) -> Result<u32, LayoutError> {
        self.place_rect(name, tx, ty, 1, 1, Some(dir), |_| {})
    }

    pub(crate) fn place_pump(
        &mut self,
        name: &str,
        tx: i32,
        ty: i32,
        dir: Direction,
    ) -> Result<u32, LayoutError> {
        let (w, h) = match dir {
            Direction::East | Direction::West => (2, 1),
            Direction::North | Direction::South => (1, 2),
        };
        self.place_rect(name, tx, ty, w, h, Some(dir), |_| {})
    }

    fn place_pole(&mut self, name: &str, tx: i32, ty: i32) -> Result<u32, LayoutError> {
        let (pw, ph) = self.pole_size.unwrap_or_else(|| pole_footprint(name));
        let id = self.place_rect(name, tx, ty, pw, ph, None, |_| {})?;
        self.poles.push((id, tx, ty));
        Ok(id)
    }
}
pub(crate) fn pole_footprint(name: &str) -> (i32, i32) {
    match name {
        "substation" | "big-electric-pole" => (2, 2),
        _ => (1, 1),
    }
}

pub(crate) fn parse_item_signal(item_key: &str) -> SignalId {
    let (name, quality) = crate::extract::item_parts(item_key);
    SignalId {
        signal_type: Some("item".to_string()),
        name: name.to_owned(),
        quality: (!quality.is_empty() && quality != metatorio_core::NORMAL_QUALITY)
            .then(|| quality.to_owned()),
    }
}
pub(crate) fn target_icons(plan: &FactoryPlan) -> Vec<Icon> {
    plan.target_outputs
        .iter()
        .take(4)
        .enumerate()
        .map(|(i, (name, _))| {
            let signal = match name.strip_prefix("fluid:") {
                Some(fluid) => SignalId {
                    signal_type: Some("fluid".to_string()),
                    name: fluid.to_owned(),
                    quality: None,
                },
                None => parse_item_signal(name),
            };
            Icon {
                index: (i + 1) as u32,
                signal,
            }
        })
        .collect()
}
mod ports;
// All connected entities here occupy a single tile. Rotating or translating
// the entire group preserves both the distance and the stable tie-break.
fn build_wire_forest(poles: &[(u32, i32, i32)], max_reach: f64, connector: u32) -> Vec<[u32; 4]> {
    power::forest(poles, max_reach, connector)
}
