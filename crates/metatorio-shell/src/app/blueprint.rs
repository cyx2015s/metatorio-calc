//! Physical generation and reports shared by live and detached documents.
use super::{FactoryId, Host, ProjectId, factory_snapshot};
use metatorio_blueprint::schema::Direction;
use metatorio_runtime::{FactoryEnvironment, ProjectSnapshot, SolveSnapshot};
use serde::{Deserialize, Serialize};
use std::sync::Arc;

#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Clone, Serialize)]
pub struct BlueprintBeltOption {
    pub belt_name: String,
    pub underground_name: String,
    pub splitter_name: String,
    pub base_items_per_sec: f64,
    pub max_underground_gap: i32,
}

#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Clone, Serialize)]
pub struct BlueprintUndergroundOption {
    pub name: String,
    pub base_items_per_sec: f64,
    pub max_underground_gap: i32,
}

#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Clone, Serialize)]
pub struct BlueprintSplitterOption {
    pub name: String,
    pub base_items_per_sec: f64,
}

#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Clone, Serialize)]
pub struct BlueprintPoleOption {
    pub name: String,
    pub footprint_w: i32,
    pub footprint_h: i32,
    pub wire_reach: f64,
    pub supply_radius: f64,
}

#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Clone, Serialize)]
pub struct BlueprintInserterOption {
    pub name: String,
    pub reach: i32,
    pub bulk: bool,
    pub max_belt_stack_size: u32,
    pub hand_capacity: u32,
    pub estimated_items_per_sec: f64,
}

#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Clone, Serialize)]
pub struct BlueprintLogisticsQuality {
    pub name: String,
    pub inserter_speed_multiplier: f64,
    pub supply_distance_bonus: f64,
    pub wire_reach_bonus: f64,
    pub inserter_rates: std::collections::BTreeMap<String, f64>,
}

#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Clone, Serialize)]
pub struct BlueprintLogisticsCatalog {
    pub planners: Vec<metatorio_blueprint::PlannerInfo>,
    pub qualities: Vec<BlueprintLogisticsQuality>,
    pub belts: Vec<BlueprintBeltOption>,
    pub undergrounds: Vec<BlueprintUndergroundOption>,
    pub splitters: Vec<BlueprintSplitterOption>,
    pub poles: Vec<BlueprintPoleOption>,
    pub output_container: Option<String>,
    pub roboports: Vec<metatorio_blueprint::RoboportSpec>,
    pub inserters: Vec<BlueprintInserterOption>,
    pub max_achievable_belt_stack_size: u32,
    pub tech_max_belt_stack_size: u32,
    pub default_belt_name: Option<String>,
    pub default_pole_name: String,
    pub default_inserter_name: String,
    pub default_long_inserter_name: String,
    pub default_output_inserter_name: Option<String>,
    pub default_placement_trials: usize,
    pub default_layout_seed: u32,
}

#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Clone, Default, Deserialize, Serialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct BlueprintGenerateOptions {
    /// Omit for automatic selection. An explicit value is binding.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(skip)] // The game command selects the provider before reading these options.
    pub planner: Option<String>,
    pub manual_logistics: Option<bool>,
    pub output_side: Option<metatorio_blueprint::InputSide>,
    pub boxed_outputs: Option<Vec<metatorio_core::IdWithQuality>>,
    pub input_side: Option<metatorio_blueprint::InputSide>,
    pub roboport_name: Option<String>,
    pub belt_name: Option<String>,
    pub underground_name: Option<String>,
    pub splitter_name: Option<String>,
    pub stack_size: Option<u32>,
    pub pole_name: Option<String>,
    pub pole_quality: Option<String>,
    pub inserter_quality: Option<String>,
    pub inserter_name: Option<String>,
    pub long_inserter_name: Option<String>,
    pub output_inserter_name: Option<String>,
    pub fixed_beacons: Option<bool>,
    pub placement_trials: Option<usize>,
    pub layout_seed: Option<u32>,
    pub max_width: Option<u32>,
    pub max_height: Option<u32>,
    pub max_extra_machines: Option<usize>,
    /// Smooth a compatible terminal belt when random recycling feeds the factory.
    pub pace_recovery: Option<bool>,
    pub include_port_labels: Option<bool>,
    pub include_sandbox_io: Option<bool>,
}

#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Clone, Serialize)]
pub struct BlueprintResourceRef {
    pub kind: String,
    pub name: String,
    pub quality: Option<String>,
}

#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Clone, Serialize)]
pub struct BlueprintPortFlow {
    pub resource: BlueprintResourceRef,
    pub temperature: Option<[metatorio_core::Temperature; 2]>,
    pub rate: f64,
}

#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Clone, Serialize)]
pub struct BlueprintOutputChest {
    pub x: i32,
    pub y: i32,
    pub name: String,
    pub flow: BlueprintPortFlow,
}

#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Clone, Serialize)]
pub struct BlueprintConnection {
    pub x: i32,
    pub y: i32,
    pub side: BlueprintSide,
    pub output: bool,
    pub flow: BlueprintPortFlow,
}

#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Clone, Copy, Eq, PartialEq, Ord, PartialOrd, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum BlueprintSide {
    North,
    East,
    South,
    West,
}

impl From<Direction> for BlueprintSide {
    fn from(value: Direction) -> Self {
        match value {
            Direction::North => Self::North,
            Direction::East => Self::East,
            Direction::South => Self::South,
            Direction::West => Self::West,
        }
    }
}

#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Clone, Copy, Eq, PartialEq, Ord, PartialOrd, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum BlueprintEntityKind {
    Machine,
    Beacon,
    Belt,
    Tunnel,
    Splitter,
    Inserter,
    Pipe,
    Pump,
    Pole,
    Roboport,
    Circuit,
    Storage,
    Other,
}

/// Group identical entities. Large factories repeat the same belt tens of
/// thousands of times, so the only per-instance cost is a tile coordinate.
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Clone, Serialize)]
pub struct BlueprintGlyph {
    pub kind: BlueprintEntityKind,
    pub name: String,
    pub quality: Option<String>,
    pub recipe: Option<String>,
    pub width: i32,
    pub height: i32,
    pub direction: BlueprintSide,
    /// Effective reach in tiles, including any quality bonus.
    pub beacon_radius: Option<i32>,
    /// Top left corner, in the same coordinates as the physical port list.
    pub tiles: Vec<[i32; 2]>,
}

fn preview(
    result: &metatorio_blueprint::GeneratedBlueprint,
    options: &metatorio_blueprint::LayoutOptions,
    catalog: &metatorio_blueprint::LogisticsCatalog,
) -> Vec<BlueprintGlyph> {
    use BlueprintEntityKind::*;
    use std::collections::{BTreeMap, HashSet};
    let spec = options.effective_belt_spec();
    let pipes = &catalog.pipes;
    let mut kinds = BTreeMap::new();
    let mut radii = BTreeMap::new();
    for a in &result.plan.installations {
        let kind = if a.kind == metatorio_core::mechanic::MechanicKind::Spoil {
            Storage
        } else {
            Machine
        };
        for device in &a.devices {
            kinds.insert(device.entity.id.as_str(), kind);
        }
    }
    for branch in &result.plan.branches {
        kinds.insert(branch.machine.as_str(), Machine);
        if let Some(b) = &branch.beacon {
            kinds.insert(b.beacon.as_str(), Beacon);
            if let Some(g) = b.geometry {
                radii.insert((b.beacon.as_str(), b.quality.as_str()), g.radius);
            }
        }
    }
    let inserters: HashSet<_> = catalog.inserters.iter().map(|i| i.name.as_str()).collect();
    let classify = |name: &str| {
        if let Some(kind) = kinds.get(name) {
            *kind
        } else if name == spec.belt_name {
            Belt
        } else if name == spec.underground_name {
            Tunnel
        } else if name == spec.splitter_name {
            Splitter
        } else if name == options.pole_name {
            Pole
        } else if options.roboport.as_ref().is_some_and(|r| name == r.name) {
            Roboport
        } else if name == pipes.pipe_name
            || name == pipes.underground_pipe_name
            || matches!(name, "pipe" | "pipe-to-ground")
        {
            Pipe
        } else if name == pipes.pump_name || name == "pump" {
            Pump
        } else if inserters.contains(name)
            || name == options.inserter_name
            || name == options.long_inserter_name
            || options.output_inserter_name.as_deref() == Some(name)
        {
            Inserter
        } else if name.ends_with("-combinator") {
            Circuit
        } else if name.ends_with("-chest") {
            Storage
        } else {
            Other
        }
    };
    let outputs: std::collections::HashSet<_> = result
        .layout_report
        .output_chests
        .iter()
        .map(|d| d.entity)
        .collect();
    let mut groups = BTreeMap::new();
    for (e, (x, y, w, h)) in result.production_entities(options) {
        let direction = e
            .direction
            .and_then(Direction::from_u8)
            .unwrap_or(Direction::North);
        let storage = outputs.contains(&e.entity_number)
            || result
                .plan
                .transfer_inventories
                .contains_key(&e.entity_number);
        let key = (
            &e.name,
            &e.quality,
            &e.recipe,
            w,
            h,
            direction.as_u8(),
            storage,
        );
        groups
            .entry(key)
            .or_insert_with(|| BlueprintGlyph {
                kind: if storage { Storage } else { classify(&e.name) },
                beacon_radius: radii
                    .get(&(e.name.as_str(), e.quality.as_deref().unwrap_or("normal")))
                    .copied(),
                name: e.name.clone(),
                quality: e.quality.clone(),
                recipe: e.recipe.clone(),
                width: w,
                height: h,
                direction: direction.into(),
                tiles: Vec::new(),
            })
            .tiles
            .push([x, y]);
    }
    groups.into_values().collect()
}

#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Clone, Serialize)]
pub struct BlueprintBounds {
    pub min_x: i32,
    pub min_y: i32,
    pub max_x: i32,
    pub max_y: i32,
    pub width: i32,
    pub height: i32,
    pub area: i32,
}

impl BlueprintBounds {
    fn from_tuple((min_x, min_y, max_x, max_y): (i32, i32, i32, i32)) -> Self {
        let width = (max_x - min_x + 1).max(0);
        let height = (max_y - min_y + 1).max(0);
        Self {
            min_x,
            min_y,
            max_x,
            max_y,
            width,
            height,
            area: width * height,
        }
    }
}

#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Clone, Serialize)]
pub struct BlueprintColdStartSeed {
    pub recipe: String,
    pub recipe_quality: String,
    pub machine: String,
    pub machine_quality: String,
    pub resource: BlueprintResourceRef,
    pub fuel: bool,
    pub per_machine: u32,
    pub machines: usize,
}

#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Clone, Serialize)]
pub struct BlueprintColdStartLoop {
    pub recipes: Vec<String>,
    pub loop_items: Vec<BlueprintResourceRef>,
    pub loop_fluids: Vec<BlueprintResourceRef>,
    pub suggested_seed: BlueprintResourceRef,
    pub seeds: Vec<BlueprintColdStartSeed>,
}

#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Clone, Serialize)]
pub struct BlueprintPortSummary {
    pub external_items: Vec<BlueprintPortFlow>,
    pub external_fluids: Vec<BlueprintPortFlow>,
    pub target_outputs: Vec<BlueprintPortFlow>,
    pub overflow_items: Vec<BlueprintPortFlow>,
    pub overflow_fluids: Vec<BlueprintPortFlow>,
    pub terrain_demand_items: Vec<BlueprintPortFlow>,
    pub terrain_demand_fluids: Vec<BlueprintPortFlow>,
}

#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Clone, Serialize)]
pub struct BlueprintVerificationDetail {
    pub passed: bool,
    pub power_grid_components: usize,
    pub max_pipe_extent: i32,
    pub pipeline_limit: i32,
    pub pipeline_extent_exceeded: Option<String>,
    pub roundtrip_ok: bool,
    pub tile_collisions: Vec<String>,
    pub site_errors: Vec<String>,
    pub unpowered_entities: Vec<String>,
    pub invalid_wires: Vec<String>,
    pub invalid_inserters: Vec<String>,
    pub unpaired_undergrounds: Vec<String>,
    pub item_transport_errors: Vec<String>,
    pub fluid_transport_errors: Vec<String>,
    pub uncovered_beacons: Vec<String>,
    pub beacon_count_mismatches: Vec<String>,
}

#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Clone, Serialize)]
pub struct BlueprintEffectiveOptions {
    pub output_side: metatorio_blueprint::InputSide,
    pub boxed_outputs: Vec<metatorio_core::IdWithQuality>,
    pub input_side: metatorio_blueprint::InputSide,
    pub roboport: Option<metatorio_blueprint::RoboportSpec>,
    pub belt_name: String,
    pub underground_name: String,
    pub splitter_name: String,
    pub belt_items_per_sec: f64,
    pub stack_size: u32,
    pub pole_name: String,
    pub pole_quality: Option<String>,
    pub inserter_quality: Option<String>,
    pub inserter_name: String,
    pub long_inserter_name: String,
    pub output_inserter_name: Option<String>,
    pub manual_logistics: bool,
    pub fixed_beacons: bool,
    pub placement_trials: usize,
    pub layout_seed: u32,
    pub max_width: Option<u32>,
    pub max_height: Option<u32>,
    pub max_extra_machines: Option<usize>,
    pub pace_recovery: bool,
    pub include_port_labels: bool,
    pub include_sandbox_io: bool,
}

#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Clone, Serialize)]
pub struct BlueprintReceiverLoad {
    pub center: Option<(f64, f64)>,
    pub coverage: usize,
    pub relative_capacity: f64,
    pub utilization: f64,
}

#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Clone, Serialize)]
pub struct BlueprintBeaconAdjustment {
    pub recipe: String,
    pub planned_coverage: usize,
    pub required: f64,
    pub installed: f64,
    pub receivers: Vec<BlueprintReceiverLoad>,
}

#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Clone, Serialize)]
pub struct BlueprintExportResult {
    /// Occupied tiles of installed production machines, excluding logistics.
    pub machine_area: usize,
    pub production_bounds: BlueprintBounds,
    pub production_entities: usize,
    pub production_poles: usize,
    pub production_wires: usize,
    pub glyphs: Vec<BlueprintGlyph>,
    pub output_chests: Vec<BlueprintOutputChest>,
    pub connections: Vec<BlueprintConnection>,
    pub minimum_belts: usize,
    pub actual_belts: usize,
    pub routed_candidates: usize,
    pub rejected_by_limits: usize,
    pub additional_machines: usize,
    pub blueprint_string: String,
    pub label: String,
    pub total_entities: usize,
    pub total_machines: usize,
    pub total_beacons: usize,
    pub total_roboports: usize,
    pub beacon_adjustments: Vec<BlueprintBeaconAdjustment>,
    pub total_poles: usize,
    pub total_wires: usize,
    pub bounding_box: BlueprintBounds,
    pub cold_start_loops: Vec<BlueprintColdStartLoop>,
    pub planner: metatorio_blueprint::PlannerInfo,
    pub boundary: metatorio_blueprint::ProductionBoundary,
    pub effects: metatorio_blueprint::LayoutEffects,
    pub offsite: Vec<metatorio_blueprint::BlueprintActivity>,
    pub installations: Vec<metatorio_blueprint::BlueprintActivity>,
    pub circuits: Vec<metatorio_blueprint::FluidCircuit>,
    pub ports: BlueprintPortSummary,
    pub verification: BlueprintVerificationDetail,
    pub effective_options: BlueprintEffectiveOptions,
    pub verification_passed: bool,
    pub covers_all_activities: bool,
    pub assumptions: Vec<String>,
    pub verification_summary: String,
    pub warnings: Vec<String>,
}

fn parse_blueprint_resource(raw: &str, force_fluid: bool) -> BlueprintResourceRef {
    if force_fluid {
        let clean = raw.strip_prefix("fluid:").unwrap_or(raw);
        return BlueprintResourceRef {
            kind: "fluid".to_string(),
            name: clean.to_string(),
            quality: None,
        };
    }
    if let Some(fluid_name) = raw.strip_prefix("fluid:") {
        return BlueprintResourceRef {
            kind: "fluid".to_string(),
            name: fluid_name.to_string(),
            quality: None,
        };
    }
    let clean = raw.strip_prefix("item:").unwrap_or(raw);
    if let Some((name, quality)) = clean.split_once('@') {
        BlueprintResourceRef {
            kind: "item".to_string(),
            name: name.to_string(),
            quality: (!quality.is_empty() && quality != metatorio_core::NORMAL_QUALITY)
                .then(|| quality.to_string()),
        }
    } else {
        BlueprintResourceRef {
            kind: "item".to_string(),
            name: clean.to_string(),
            quality: None,
        }
    }
}

fn logistics(
    snapshot: &ProjectSnapshot,
    settings: &FactoryEnvironment,
    mut fluid_ports: metatorio_blueprint::FluidPortRegistry,
    manual: bool,
) -> (
    metatorio_blueprint::FluidPortRegistry,
    metatorio_blueprint::LogisticsCatalog,
) {
    let catalog = metatorio_blueprint::LogisticsCatalog::for_settings(
        snapshot,
        settings,
        &mut fluid_ports,
        manual,
    );
    (fluid_ports, catalog)
}

/// 查询当前工程与科技树下可用于蓝图生成的传送带、电线杆、机械臂与堆叠上限目录。
pub async fn get_blueprint_logistics_catalog(
    host: &Arc<dyn Host>,
    project: ProjectId,
    factory: FactoryId,
    manual: Option<bool>,
) -> Result<BlueprintLogisticsCatalog, String> {
    let state = host.state();
    let task = super::flow::flow_task(state, project, factory).await?;
    let worker = host.clone();
    let menu = move |settings: FactoryEnvironment, snapshot: &ProjectSnapshot| {
        let planners = super::blueprint_plugins::available(&snapshot.games)?;
        let ports = super::catalog::blueprint_ports(
            worker.state(),
            &snapshot.resolved_context_id,
            &snapshot.store,
        )?;
        let (fluid_ports, catalog) =
            logistics(snapshot, &settings, ports, manual.unwrap_or_default());
        let max_stack = catalog.max_achievable_belt_stack_size();
        let (default_opts, _) =
            metatorio_blueprint::LayoutOptions::from_catalog(&catalog, None, 1, None);
        let default_output_inserter_name = if max_stack > 1 {
            catalog
                .pick_inserter(1, 10.0, max_stack, None)
                .map(|ins| ins.name.clone())
        } else {
            None
        };

        Ok(BlueprintLogisticsCatalog {
            planners: planners.iter().map(|p| p.as_ref().into()).collect(),
            output_container: fluid_ports.output_container().map(str::to_owned),
            roboports: catalog.roboports.clone(),
            qualities: catalog
                .qualities
                .iter()
                .map(|q| BlueprintLogisticsQuality {
                    name: q.name.clone(),
                    inserter_speed_multiplier: q.inserter_speed_multiplier,
                    supply_distance_bonus: q.supply_distance_bonus,
                    wire_reach_bonus: q.wire_reach_bonus,
                    inserter_rates: catalog
                        .inserters
                        .iter()
                        .map(|arm| (arm.name.clone(), arm.estimated_rate_at(q)))
                        .collect(),
                })
                .collect(),
            belts: catalog
                .belts
                .iter()
                .map(|b| BlueprintBeltOption {
                    belt_name: b.belt_name.clone(),
                    underground_name: b.underground_name.clone(),
                    splitter_name: b.splitter_name.clone(),
                    base_items_per_sec: b.transport_items_per_sec,
                    max_underground_gap: b.max_underground_gap,
                })
                .collect(),
            undergrounds: catalog
                .undergrounds
                .iter()
                .map(|p| BlueprintUndergroundOption {
                    name: p.name.clone(),
                    base_items_per_sec: p.base_items_per_sec,
                    max_underground_gap: p.max_underground_gap,
                })
                .collect(),
            splitters: catalog
                .splitters
                .iter()
                .map(|p| BlueprintSplitterOption {
                    name: p.name.clone(),
                    base_items_per_sec: p.base_items_per_sec,
                })
                .collect(),
            poles: catalog
                .poles
                .iter()
                .map(|p| BlueprintPoleOption {
                    name: p.name.clone(),
                    footprint_w: p.footprint.0,
                    footprint_h: p.footprint.1,
                    wire_reach: p.wire_reach,
                    supply_radius: p.supply_radius,
                })
                .collect(),
            inserters: catalog
                .inserters
                .iter()
                .map(|i| BlueprintInserterOption {
                    name: i.name.clone(),
                    reach: i.reach,
                    bulk: i.bulk,
                    max_belt_stack_size: i.max_belt_stack_size,
                    hand_capacity: i.hand_capacity,
                    estimated_items_per_sec: i.estimated_items_per_sec,
                })
                .collect(),
            max_achievable_belt_stack_size: max_stack,
            tech_max_belt_stack_size: catalog.tech_bonuses.max_belt_stack_size(),
            default_belt_name: catalog.best_belt().map(|b| b.belt_name.clone()),
            default_pole_name: default_opts.pole_name,
            default_inserter_name: default_opts.inserter_name,
            default_long_inserter_name: default_opts.long_inserter_name,
            default_output_inserter_name,
            default_placement_trials: default_opts.search.placement_trials,
            default_layout_seed: default_opts.search.seed,
        })
    };
    super::flow::preview(
        state,
        task,
        |scope| {
            scope
                .factory_environment()
                .cloned()
                .ok_or_else(|| "工厂不存在".into())
        },
        menu,
    )
    .await?
}

/// 为指定普通工厂生成 Factorio 2.1 蓝图字符串与结构化报告。
pub async fn generate_factory_blueprint(
    host: &Arc<dyn Host>,
    project: ProjectId,
    factory: FactoryId,
    opts: BlueprintGenerateOptions,
) -> Result<BlueprintExportResult, String> {
    let snapshot = factory_snapshot(host.state(), project, factory).await?;
    let planners = super::blueprint_plugins::available(&snapshot.games)?;
    let selected = super::blueprint_plugins::choose(&snapshot.games, opts.planner.as_deref())?;
    let worker = host.clone();

    tokio::task::spawn_blocking(move || {
        let ports = super::catalog::blueprint_ports(
            worker.state(),
            &snapshot.resolved_context_id,
            &snapshot.store,
        )?;
        opts.generate(snapshot, ports, |demand, options| {
            metatorio_blueprint::build_with_planners(
                demand,
                options,
                &planners,
                selected.as_deref(),
            )
        })
    })
    .await
    .map_err(|e| format!("蓝图生成线程异常: {e}"))?
}

impl BlueprintGenerateOptions {
    pub(super) fn generate(
        self,
        snapshot: SolveSnapshot,
        ports: metatorio_blueprint::FluidPortRegistry,
        build: impl FnOnce(
            &metatorio_blueprint::ProductionDemand<'_>,
            &metatorio_blueprint::LayoutOptions,
        ) -> Result<metatorio_blueprint::GeneratedBlueprint, String>,
    ) -> Result<BlueprintExportResult, String> {
        let opts = self;
        let manual = opts.manual_logistics.unwrap_or_default();
        let (fluid_ports, catalog) =
            logistics(&snapshot, &snapshot.frame().environment, ports, manual);

        let (solve_res, game) = snapshot
            .solve_with_environment()
            .map_err(|e| format!("工厂求解失败，无法生成蓝图: {e}"))?;
        if !matches!(
            solve_res.status,
            metatorio_runtime::SolveStatus::Solved { .. }
        ) {
            return Err("当前工厂未处于已求解状态，请先完成求解或自动规划。".to_string());
        }

        let belt_proto_name: Option<&str> = match opts.belt_name.as_deref() {
            None | Some("") | Some("auto") => None,
            Some("yellow") => Some("transport-belt"),
            Some("red") => Some("fast-transport-belt"),
            Some("blue") => Some("express-transport-belt"),
            Some("turbo") => Some("turbo-transport-belt"),
            Some(custom) => Some(custom),
        };
        let pole_proto_name: Option<&str> = match opts.pole_name.as_deref() {
            None | Some("") | Some("auto") => None,
            Some(custom) => Some(custom),
        };
        let requested_stack = opts.stack_size.unwrap_or(1).max(1);
        let (mut options, mut catalog_warnings) = metatorio_blueprint::LayoutOptions::from_catalog(
            &catalog,
            belt_proto_name,
            requested_stack,
            pole_proto_name,
        );
        options.output_side = opts.output_side.unwrap_or_default();
        let boxed_outputs = opts.boxed_outputs.unwrap_or_default();
        options.boxed_outputs = boxed_outputs
            .iter()
            .map(metatorio_blueprint::extract::item_key)
            .collect();
        options.input_side = opts.input_side.unwrap_or_default();
        options.roboport = match opts.roboport_name.as_deref() {
            None | Some("") => None,
            Some(name) => Some(
                catalog
                    .roboports
                    .iter()
                    .find(|r| r.name == name)
                    .cloned()
                    .ok_or_else(|| {
                        format!("当前没有可用的机器人指令平台「{name}」。请检查里程碑或手动指定物流设备。")
                    })?,
            ),
        };
        // A power array or stock bank does not require a belt family.
        // Validate explicit choices now and actual equipment after layout.
        let underground = opts
            .underground_name
            .as_deref()
            .filter(|s| !s.is_empty() && *s != "auto");
        let splitter = opts
            .splitter_name
            .as_deref()
            .filter(|s| !s.is_empty() && *s != "auto");
        if !catalog.belts.is_empty()
            || belt_proto_name.is_some()
            || underground.is_some()
            || splitter.is_some()
        {
            catalog.apply_belt_parts(&mut options, underground, splitter)?;
        }

        if let Some(req_belt) = belt_proto_name
            && catalog.belt_by_name(req_belt).is_none()
        {
            catalog_warnings.push(format!(
                "请求的传送带「{req_belt}」当前未解锁或不存在，已自动回退为「{}」",
                options.effective_belt_spec().belt_name
            ));
        }
        if let Some(req_pole) = pole_proto_name
            && catalog.pole_by_name(req_pole).is_none()
        {
            catalog_warnings.push(format!(
                "请求的电线杆「{req_pole}」当前未解锁或不存在，已自动回退为「{}」",
                options.pole_name
            ));
        }

        if let Some(name) = opts
            .inserter_name
            .as_deref()
            .filter(|s| !s.is_empty() && *s != "auto")
        {
            if catalog
                .inserters
                .iter()
                .any(|i| i.name == name && i.reach == 1)
            {
                options.inserter_name = name.to_string();
            } else {
                catalog_warnings.push(format!(
                    "请求的短机械臂「{name}」不可用（需 1 格供电直臂），已保持默认「{}」",
                    options.inserter_name
                ));
            }
        }
        if let Some(name) = opts
            .long_inserter_name
            .as_deref()
            .filter(|s| !s.is_empty() && *s != "auto")
        {
            if catalog
                .inserters
                .iter()
                .any(|i| i.name == name && i.reach == 2)
            {
                options.long_inserter_name = name.to_string();
            } else {
                catalog_warnings.push(format!(
                    "请求的长机械臂「{name}」不可用（需 2 格供电直臂），已保持默认「{}」",
                    options.long_inserter_name
                ));
            }
        }
        if let Some(name) = opts
            .output_inserter_name
            .as_deref()
            .filter(|s| !s.is_empty() && *s != "auto")
        {
            if name == "none" {
                catalog_warnings.extend(options.set_output_inserter(None));
            } else if let Some(ins) = catalog
                .inserters
                .iter()
                .find(|i| i.name == name && i.reach == 1)
            {
                catalog_warnings.extend(options.set_output_inserter(Some(ins)));
            } else {
                catalog_warnings.push(format!(
                    "请求的输出机械臂「{name}」不可用（需 1 格供电直臂），已保持自动选择"
                ));
            }
        }

        options.set_logistics_qualities(
            &catalog,
            opts.inserter_quality.as_deref(),
            opts.pole_quality.as_deref(),
        )?;

        if opts.max_width == Some(0) || opts.max_height == Some(0) {
            return Err("场地宽高必须大于 0，留空表示不限制。".into());
        }
        options.search = metatorio_blueprint::SearchLimits {
            fixed_beacons: opts.fixed_beacons.unwrap_or(options.search.fixed_beacons),
            placement_trials: opts
                .placement_trials
                .unwrap_or(options.search.placement_trials),
            seed: opts.layout_seed.unwrap_or(options.search.seed),
            max_width: opts.max_width,
            max_height: opts.max_height,
            max_extra_machines: opts.max_extra_machines,
        };
        options.pace_recovery = opts.pace_recovery.unwrap_or(options.pace_recovery);
        options.include_port_labels = opts.include_port_labels.unwrap_or(false);
        options.include_sandbox_io = opts.include_sandbox_io.unwrap_or(false);

        let demand = metatorio_blueprint::ProductionDemand::from_snapshot(
            &snapshot,
            &solve_res,
            &fluid_ports,
            &game,
        )
        .map_err(|e| format!("无法还原蓝图生产需求。{e}"))?;
        let generated = build(&demand, &options).map_err(|e| format!("蓝图生成失败。{e}"))?;
        catalog.check_logistics(&generated, &options)?;
        let glyphs = preview(&generated, &options, &catalog);
        let v = &generated.verification;
        let verification_summary = format!(
            "碰撞={} / 断电={} / 电网连通分量={} / 接线异常={} / 机械臂异常={} / 地下带异常={} / 物品运输异常={} / 流体运输异常={} / 信标覆盖异常={}",
            v.tile_collisions.len(),
            v.unpowered_entities.len(),
            v.power_grid_components,
            v.invalid_wires.len(),
            v.invalid_inserters.len(),
            v.unpaired_undergrounds.len(),
            v.item_transport_errors.len(),
            v.fluid_transport_errors.len(),
            v.uncovered_beacons.len() + v.beacon_count_mismatches.len(),
        );
        let mut warnings = catalog_warnings;
        warnings.extend(v.unverified.iter().cloned());
        warnings.extend(generated.effects.unverified.iter().cloned());
        let port_labels = options.include_port_labels && generated.plan.installations.is_empty();
        if options.include_port_labels && !port_labels {
            warnings.push("独立设备区不放置接驳标注组合器，接入要求请查看边界与设备清单。".into());
        }
        for (item, rate) in &generated.plan.inferred_fuels {
            warnings.push(format!(
                "工程中有未指定物品的燃料需求。蓝图按 {item} 每秒 {rate:.6} 个安排进料。要改用其他燃料，请在机器上指定后重新求解。"
            ));
        }
        let budget = metatorio_blueprint::boundary::measure(
            &generated.plan,
            &generated.layout_report,
            &options,
        );
        if manual {
            warnings.push("物流设备按原型目录手动选取。请确认这些设备在目标表面可用，堆叠与抓取容量仍按工程科技计算。".into());
        }
        if !generated.plan.transfer_inventories.is_empty()
            && let Some(note) = &generated.blueprint.description
        {
            for line in note.lines() {
                if !warnings.iter().any(|w| w == line) {
                    warnings.push(line.to_owned());
                }
            }
        }
        let controls = |arms: bool| {
            generated
                .layout_report
                .metered_inputs
                .iter()
                .filter(|m| m.output_arm.is_some() == arms)
                .map(|m| format!("{} < {}", m.item, m.limit))
                .collect::<std::collections::BTreeSet<_>>()
                .into_iter()
                .collect::<Vec<_>>()
                .join("、")
        };
        let perishable = controls(false);
        if !perishable.is_empty() {
            warnings.push(format!(
                "蓝图用红线控制易腐物品的进料量（{perishable}）。请保留接线和读数传送带，停产前清空虫卵。"
            ));
        }
        let outlets = generated
            .layout_report
            .metered_inputs
            .iter()
            .filter_map(|m| {
                m.outlet
                    .as_ref()
                    .map(|o| format!("{} < {}", m.item, o.limit))
            })
            .collect::<std::collections::BTreeSet<_>>()
            .into_iter()
            .collect::<Vec<_>>()
            .join("、");
        if !outlets.is_empty() {
            warnings.push(format!(
                "循环产物的出料机械臂会根据分流器下游的库存启停（{outlets}）。请让这组红线和回流带的红线保持独立。"
            ));
        }
        let fluid_controls = generated
            .layout_report
            .fluid_controls
            .iter()
            .map(|c| {
                format!(
                    "{} {} {}",
                    c.fluid,
                    if c.reserve_input { ">" } else { "<" },
                    c.limit
                )
            })
            .collect::<std::collections::BTreeSet<_>>()
            .into_iter()
            .collect::<Vec<_>>()
            .join("、");
        if !fluid_controls.is_empty() {
            warnings.push(format!(
                "部分流体配方按管网存量启停（{fluid_controls}），为其他配方保留原料。请保留机器与相邻管道之间的红线。"
            ));
        }
        let gaps = &generated.verification.arm_rate_gaps;
        if let Some(gap) = gaps.iter().min_by(|x, y| {
            (x.estimated_per_sec / x.required_per_sec)
                .total_cmp(&(y.estimated_per_sec / y.required_per_sec))
        }) {
            warnings.push(format!(
                "有 {} 处机械臂的估算运力低于需求。{} 分支的 {} 需要{} {:.2} 件/秒，{} 台机械臂合计估算 {:.2} 件/秒，建议实测出货。",
                gaps.len(), gap.recipe, gap.items.join("、"),
                if gap.output { "送出" } else { "送入" }, gap.required_per_sec,
                gap.arms, gap.estimated_per_sec
            ));
        }
        for feed in generated.plan.recovery_inputs(&fluid_ports) {
            warnings.push(format!(
                "{} 的求解用量为 {:.3} 件/秒，已安装的回收机满载时理论上可消耗 {:.3} 件/秒。回收产物有随机波动，按均值供料时可能短时缺料。",
                feed.item, feed.planned_per_sec, feed.installed_per_sec
            ));
        }
        if let Some(pacing) = &generated.layout_report.paced_output {
            warnings.push(format!(
                "为缓冲随机回收的产量波动，{} 出口按目标 {:.4} 件/秒放行（每 {} 刻开启 {} 刻）。请为两个算术运算器供电并保留红线。需要送出全部余量时，可关闭回收产线定速。",
                pacing.item,pacing.rate_per_sec,pacing.cycle_ticks,pacing.open_ticks
            ));
        }
        let intermediate = controls(true);
        if !intermediate.is_empty() {
            warnings.push(format!(
                "为给下游留出共用的原料，出料机械臂按带上库存启停（{intermediate}）。请保留红线和读数传送带。"
            ));
        }
        if generated.layout_report.additional_machines > 0 {
            warnings.push(format!(
                "为分配物流和生产负载，布局比逐项取整多安装 {} 台机器。",
                generated.layout_report.additional_machines
            ));
        }
        if !generated.layout_report.unmetered_inputs.is_empty() {
            warnings.push(format!(
                "以下物品未能自动限流，请控制供给。若包含虫卵，请留意孵化风险。{}",
                generated.layout_report.unmetered_inputs.join("、")
            ));
        }
        if !generated.plan.cold_start_loops.is_empty() && generated.layout_report.cleanup_chests > 0
        {
            warnings.push(
                "回供链存在长时间运行后失速和孵化的风险。请监测库存并及时移走变质物。".into(),
            );
        }
        if generated.layout_report.cleanup_chests > 0 {
            warnings.push(format!(
                "有 {} 个钢箱收集腐烂物。请定期清空或接出处理，装满后可能堵塞产线。",
                generated.layout_report.cleanup_chests
            ));
        }
        if !generated.plan.overflow_items.is_empty() || !generated.plan.overflow_fluids.is_empty() {
            warnings.push(format!(
                "含溢流出口：{} 种物品、{} 种流体",
                generated.plan.overflow_items.len(),
                generated.plan.overflow_fluids.len()
            ));
        }
        if generated
            .plan
            .overflow_items
            .iter()
            .any(|(_, rate)| *rate == 0.0)
        {
            warnings.push("随机副产物优先供给产线。请接通按需溢流口，防止余料堵塞回收机。端口速率按求解均值显示，额外设备追补缺料时可能短时超出。".into());
        }
        if !generated.plan.offsite.is_empty() {
            warnings.push(format!(
                "此蓝图只覆盖部分生产。另有 {} 项场外负载需要独立实现，请核对其供需。",
                generated.plan.offsite.len()
            ));
        }

        let port_flow = |raw: &str, rate, force_fluid| {
            let resource = parse_blueprint_resource(raw, force_fluid);
            let temperature = if resource.kind == "fluid" {
                generated
                    .plan
                    .fluid_temperatures
                    .get(&resource.name)
                    .copied()
            } else {
                None
            };
            BlueprintPortFlow {
                resource,
                temperature,
                rate,
            }
        };
        let map_port_flows =
            |entries: &[(String, f64)], force_fluid: bool| -> Vec<BlueprintPortFlow> {
                entries
                    .iter()
                    .map(|(raw, rate)| port_flow(raw, *rate, force_fluid))
                    .collect()
            };
        let layout = &generated.layout_report;
        let mut connections: Vec<_> = layout
            .item_ports
            .iter()
            .map(|port| (false, port))
            .chain(layout.fluid_ports.iter().map(|port| (true, port)))
            .map(|(fluid, port)| BlueprintConnection {
                x: port.x,
                y: port.y,
                side: port.side.into(),
                output: port.output,
                flow: port_flow(&port.resource, port.rate, fluid),
            })
            .collect();
        for circuit in &generated.plan.circuits {
            let Some(face) = &circuit.access else {
                continue;
            };
            let metatorio_core::DualVar::Fluid { name, temperature } = &circuit.flow else {
                return Err("独立流体回路的流类型不正确。".into());
            };
            let dir = Direction::from_u8(face.direction).ok_or("无效的管口朝向")?;
            let (dx, dy) = dir.delta();
            // The preview marks the edge of the entity. The neighbouring
            // tile for a user-supplied pipe is retained in circuit.access.
            connections.push(BlueprintConnection {
                x: face.tile.0 - dx,
                y: face.tile.1 - dy,
                side: dir.into(),
                output: circuit.rate > 0.,
                flow: BlueprintPortFlow {
                    resource: BlueprintResourceRef {
                        kind: "fluid".into(),
                        name: name.clone(),
                        quality: None,
                    },
                    temperature: Some(*temperature),
                    rate: circuit.rate.abs(),
                },
            });
        }
        let mut output_chests = Vec::with_capacity(layout.output_chests.len());
        if !layout.output_chests.is_empty() {
            let sites: std::collections::HashMap<_, _> = generated
                .production_entities(&options)
                .map(|(e, (x, y, _, _))| (e.entity_number, (x, y, &e.name)))
                .collect();
            for d in &layout.output_chests {
                let &(x, y, name) = sites.get(&d.entity).ok_or("成品箱缺少蓝图实体")?;
                output_chests.push(BlueprintOutputChest {
                    x,
                    y,
                    name: name.clone(),
                    flow: port_flow(&d.resource, d.rate, false),
                });
            }
        }
        let effective_spec = options.effective_belt_spec();
        let effective_options = BlueprintEffectiveOptions {
            output_side: options.output_side,
            boxed_outputs,
            input_side: options.input_side,
            roboport: options.roboport.clone(),
            belt_name: effective_spec.belt_name.clone(),
            underground_name: effective_spec.underground_name.clone(),
            splitter_name: effective_spec.splitter_name.clone(),
            belt_items_per_sec: effective_spec.items_per_sec,
            stack_size: options.belt_stack_size,
            pole_name: options.pole_name.clone(),
            pole_quality: options.pole_quality.as_ref().map(|q| q.name.clone()),
            inserter_quality: options.inserter_quality.as_ref().map(|q| q.name.clone()),
            inserter_name: options.inserter_name.clone(),
            long_inserter_name: options.long_inserter_name.clone(),
            output_inserter_name: options.output_inserter_name.clone(),
            manual_logistics: manual,
            fixed_beacons: options.search.fixed_beacons,
            placement_trials: options.search.placement_trials,
            layout_seed: options.search.seed,
            max_width: options.search.max_width,
            max_height: options.search.max_height,
            max_extra_machines: options.search.max_extra_machines,
            pace_recovery: options.pace_recovery,
            include_port_labels: port_labels,
            include_sandbox_io: options.include_sandbox_io,
        };

        Ok(BlueprintExportResult {
            covers_all_activities: generated.covers_all_activities(),
            assumptions: vec![
                "按求解的平均速率交接，外购和场外生产需要另行落实。".into(),
                "静态校验不能保证冷启动、逐周期调度、存量波动和脚本运行时的实测产量。".into(),
            ],
            machine_area: generated
                .plan
                .branches
                .iter()
                .map(|branch| {
                    let (w, h) = branch.footprint;
                    branch.machine_count * w as usize * h as usize
                })
                .chain(
                    generated
                        .plan
                        .installations
                        .iter()
                        .flat_map(|a| &a.devices)
                        .map(|d| {
                            let (w, h) = d.footprint.unwrap_or_default();
                            d.placements.len() * w as usize * h as usize
                        }),
                )
                .sum(),
            output_chests,
            glyphs,
            connections,
            production_bounds: BlueprintBounds::from_tuple(generated.production.bounds),
            production_entities: generated.production.entities,
            production_poles: generated.production.poles,
            production_wires: generated.production.wires,
            minimum_belts: budget.minimum_belts,
            actual_belts: budget.actual_belts,
            routed_candidates: layout.routed_candidates,
            rejected_by_limits: layout.rejected_by_limits,
            additional_machines: generated.layout_report.additional_machines,
            blueprint_string: generated.blueprint_string,
            label: generated.layout_report.label,
            total_entities: generated.layout_report.total_entities,
            total_machines: generated.layout_report.total_machines,
            total_beacons: generated.layout_report.total_beacons,
            total_roboports: generated.layout_report.total_roboports,
            beacon_adjustments: generated
                .layout_report
                .beacon_adjustments
                .iter()
                .map(|row| BlueprintBeaconAdjustment {
                    recipe: row.recipe.clone(),
                    planned_coverage: row.planned_coverage,
                    required: row.required,
                    installed: row.installed,
                    receivers: row
                        .receivers
                        .iter()
                        .map(|r| BlueprintReceiverLoad {
                            center: r
                                .entity(
                                    &generated.blueprint,
                                    &generated.layout_report.branch_layouts,
                                )
                                .map(|machine| (machine.position.x, machine.position.y)),
                            coverage: r.coverage,
                            relative_capacity: r.relative_capacity,
                            utilization: r.utilization,
                        })
                        .collect(),
                })
                .collect(),
            total_poles: generated.layout_report.total_poles,
            total_wires: generated.layout_report.total_wires,
            bounding_box: BlueprintBounds::from_tuple(generated.layout_report.bounding_box),
            cold_start_loops: generated
                .plan
                .cold_start_loops
                .iter()
                .map(|l| BlueprintColdStartLoop {
                    recipes: l.recipes.clone(),
                    loop_items: l
                        .loop_items
                        .iter()
                        .map(|r| parse_blueprint_resource(r, false))
                        .collect(),
                    loop_fluids: l
                        .loop_fluids
                        .iter()
                        .map(|r| parse_blueprint_resource(r, true))
                        .collect(),
                    suggested_seed: parse_blueprint_resource(&l.suggested_seed, false),
                    seeds: l
                        .seeds
                        .iter()
                        .map(|seed| BlueprintColdStartSeed {
                            recipe: seed.recipe.clone(),
                            recipe_quality: seed.recipe_quality.clone(),
                            machine: seed.machine.clone(),
                            machine_quality: seed.machine_quality.clone(),
                            resource: parse_blueprint_resource(&seed.item, false),
                            fuel: seed.fuel,
                            per_machine: seed.per_machine,
                            machines: seed.machines,
                        })
                        .collect(),
                })
                .collect(),
            ports: BlueprintPortSummary {
                external_items: map_port_flows(&generated.plan.external_items, false),
                external_fluids: map_port_flows(&generated.plan.external_fluids, true),
                target_outputs: map_port_flows(&generated.plan.target_outputs, false),
                overflow_items: map_port_flows(&generated.plan.overflow_items, false),
                overflow_fluids: map_port_flows(&generated.plan.overflow_fluids, true),
                terrain_demand_items: map_port_flows(&generated.plan.terrain_demand_items, false),
                terrain_demand_fluids: map_port_flows(&generated.plan.terrain_demand_fluids, true),
            },
            verification: BlueprintVerificationDetail {
                passed: v.passed,
                power_grid_components: v.power_grid_components,
                max_pipe_extent: v.max_pipe_extent,
                pipeline_limit: fluid_ports.pipeline_extent(),
                pipeline_extent_exceeded: v.pipeline_extent_exceeded.clone(),
                roundtrip_ok: v.roundtrip_ok,
                tile_collisions: v.tile_collisions.clone(),
                site_errors: v.site_errors.clone(),
                unpowered_entities: v.unpowered_entities.clone(),
                invalid_wires: v.invalid_wires.clone(),
                invalid_inserters: v.invalid_inserters.clone(),
                unpaired_undergrounds: v.unpaired_undergrounds.clone(),
                item_transport_errors: v.item_transport_errors.clone(),
                fluid_transport_errors: v.fluid_transport_errors.clone(),
                uncovered_beacons: v.uncovered_beacons.clone(),
                beacon_count_mismatches: v.beacon_count_mismatches.clone(),
            },
            verification_passed: v.passed && generated.effects.unverified.is_empty(),
            planner: generated.planner,
            boundary: generated.boundary,
            effects: generated.effects,
            offsite: generated.plan.offsite,
            installations: generated.plan.installations,
            circuits: generated.plan.circuits,
            effective_options,
            verification_summary,
            warnings,
        })
    }
}
