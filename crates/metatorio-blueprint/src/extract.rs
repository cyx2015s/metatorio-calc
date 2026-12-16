//! Extract bus-placeable recipe branches from a solved Metatorio `FactoryDocument`,
//! automatically converting terrain-dependent / non-bus mechanics into implicit
//! external bus inputs, splitting high-throughput branches across multiple belts,
//! and optimizing arbitrary branch ordering via per-segment cut-width minimization.

pub(crate) mod balance;
pub(crate) use balance::upstream_candidate;
pub use balance::{BandPressure, band_pressure};
pub(crate) mod cold_start;
pub(crate) mod fuel;
pub(crate) mod grouping;
mod height;
pub(crate) mod lines;
pub(crate) use height::{can_change_columns, height_candidate};
mod recycling;
pub use recycling::RecoveryInput;
pub(crate) mod renewal;
pub(crate) mod targets;
pub(crate) mod temperatures;

use std::collections::{BTreeMap, BTreeSet};

use metatorio_core::{Context, DualVar, GameState, IdWithQuality, Mechanic, NORMAL_QUALITY};
pub use metatorio_runtime::beacon_strategy::entity_footprint as entity_tile_footprint;
use metatorio_data::store::PrototypeStore;
use metatorio_runtime::beacon_strategy::{BeaconRow, ResolvedBeaconGeometry, effective_beacon_module_slots};
use metatorio_runtime::document::FactoryDocument;
use metatorio_runtime::solve::SolveStatus;
use serde::{Deserialize, Serialize};

use crate::bus_opt::{BusOptimizationReport, build_optimized_bus_tracks, optimize_branch_order};
use crate::fluid_ports::FluidPortRegistry;

/// A single crafting branch to be placed on one side of the Main Bus.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BranchSpec {
    pub index: usize,
    pub recipe: String,
    pub recipe_quality: String,
    pub machine: String,
    pub machine_quality: String,
    /// Exact LP solved continuous machine count.
    pub exact_machines: f64,
    /// Physical machines needed for this branch at its assigned rate.
    pub machine_count: usize,
    /// Machine footprint in tiles `(width, height)` from `PrototypeStore`.
    pub footprint: (i32, i32),
    /// True for direct-drop furnaces like `recycler` (no `recipe` field in BP, no output inserter).
    #[serde(default)]
    pub is_direct_drop: bool,
    /// True if the machine prototype supports horizontal mirroring (`use_mirroring == Some(true)`).
    #[serde(default)]
    pub can_mirror: bool,
    /// True for dedicated spoilage aging buffer (`steel-chest` bank with filtered output inserters).
    #[serde(default)]
    pub is_spoil_buffer: bool,
    /// Modules inserted into each machine: `(module_name, quality)`.
    pub machine_modules: Vec<(String, String)>,
    /// Optional beacon configuration (beacon prototype, quality, target beacons per machine, modules).
    pub beacon: Option<BranchBeaconSpec>,
    /// Solid item inputs: `(item_key, rate_per_sec)`.
    pub item_inputs: Vec<(String, f64)>,
    /// Solid item outputs: `(item_key, rate_per_sec)`.
    pub item_outputs: Vec<(String, f64)>,
    /// Catalyst items present in BOTH recipe ingredients & results (need both extract & re-insert inserters!).
    #[serde(default)]
    pub catalyst_items: Vec<String>,
    /// Fluid inputs: `(fluid_name, rate_per_sec)`.
    pub fluid_inputs: Vec<(String, f64)>,
    /// Fluid outputs: `(fluid_name, rate_per_sec)`.
    pub fluid_outputs: Vec<(String, f64)>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BranchBeaconSpec {
    pub beacon: String,
    pub quality: String,
    pub count_per_machine: usize,
    #[serde(default)]
    pub geometry: Option<ResolvedBeaconGeometry>,
    #[serde(default = "default_beacon_share")]
    pub share: f64,
    /// Modules per beacon (flattened to `<= beacon_slots`): `(module_name, quality)`.
    pub modules_per_beacon: Vec<(String, String)>,
}

fn default_beacon_share() -> f64 {
    1.0
}

/// Record of a terrain-dependent or non-bus mechanic converted into an implicit external input.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ConvertedTerrainMechanic {
    pub kind: String,
    pub description: String,
    pub amount: f64,
    pub converted_outputs: Vec<(String, f64)>,
    pub converted_inputs: Vec<(String, f64)>,
}

/// A one-time starting quantity for each machine running a particular recipe.
/// The steady-state LP and the ordinary bus inputs never include this stock.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ColdStartSeed {
    pub recipe: String,
    pub recipe_quality: String,
    pub machine: String,
    pub machine_quality: String,
    pub item: String,
    pub fuel: bool,
    pub per_machine: u32,
    pub machines: usize,
}

/// A feedback component lacking a startup path from the available imports.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ColdStartLoop {
    pub recipes: Vec<String>,
    pub loop_items: Vec<String>,
    pub loop_fluids: Vec<String>,
    pub suggested_seed: String,
    #[serde(default)]
    pub seeds: Vec<ColdStartSeed>,
}

/// Complete extracted Main Bus plan ready for physical layout.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BusPlan {
    pub name: String,
    /// Optimized branch ordering (arbitrary order allowed; supports coupled cycles!).
    pub branches: Vec<BranchSpec>,
    /// All solid items on the Main Bus with peak throughput (items/s).
    pub bus_items: Vec<(String, f64)>,
    /// All fluids on the Fluid Bus with peak throughput (fluid/s).
    pub bus_fluids: Vec<(String, f64)>,
    /// Feasible Celsius interval for each shared pipeline.
    #[serde(default)]
    pub fluid_temperatures: BTreeMap<String, [i32; 2]>,
    /// External item inputs fed into the West end of the Main Bus.
    pub external_items: Vec<(String, f64)>,
    /// External fluid inputs fed into the West end of the Fluid Bus.
    pub external_fluids: Vec<(String, f64)>,
    /// Target final outputs exported at the East end of the Main Bus.
    pub target_outputs: Vec<(String, f64)>,
    /// Non-strict-sink overflow solids. A zero nominal rate identifies a
    /// low-priority exit for stochastic co-products with no planned waste.
    pub overflow_items: Vec<(String, f64)>,
    /// Non-strict-sink overflow fluids exported at the East end of the Fluid Bus.
    pub overflow_fluids: Vec<(String, f64)>,
    /// External inputs required by converted terrain mechanics (e.g. seeds for agricultural towers,
    /// sulfuric-acid catalyst for uranium mining) exported out the East end of the Main Bus.
    pub terrain_demand_items: Vec<(String, f64)>,
    pub terrain_demand_fluids: Vec<(String, f64)>,
    /// Terrain-dependent / power mechanics automatically converted to implicit external bus inputs.
    pub converted_terrain_mechanics: Vec<ConvertedTerrainMechanic>,
    /// Detailed per-segment transfer demands, bidirectional tracks, and interval-packed bus rows.
    pub bus_opt: BusOptimizationReport,
    /// Strongly-connected feedback/catalyst/fuel loops requiring an initial player seed to cold-start.
    #[serde(default)]
    pub cold_start_loops: Vec<ColdStartLoop>,
}

#[derive(Debug)]
pub enum ExtractError {
    NotSolved(String),
    TargetBalance(String),
    Mechanic(String),
    Fuel(String),
    Temperature(String),
    InvalidBeltSpeed,
    NoPlaceableBranches,
    UnsupportedBeacon(String),
}

impl std::fmt::Display for ExtractError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::UnsupportedBeacon(recipe) => write!(f, "cannot realize the solved beacon count, sharing or module loadout for recipe `{recipe}`"),
            Self::InvalidBeltSpeed => write!(f, "belt throughput must be finite and positive"),
            Self::TargetBalance(msg) | Self::Temperature(msg) | Self::Mechanic(msg) | Self::Fuel(msg) => f.write_str(msg),
            Self::NotSolved(msg) => write!(f, "factory is not solved: {msg}"),
            Self::NoPlaceableBranches => {
                write!(f, "solved factory contains no placeable recipe branches")
            }
        }
    }
}

impl std::error::Error for ExtractError {}

/// Canonical bus key for an item (includes quality suffix only when non-normal).
pub fn item_bus_key(id: &IdWithQuality) -> String {
    if id.quality.is_empty() || id.quality == NORMAL_QUALITY {
        id.id.clone()
    } else {
        format!("{}@{}", id.id, id.quality)
    }
}

fn mechanic_kind_label(m: &Mechanic) -> &'static str {
    match m {
        Mechanic::Recipe(_) => "recipe",
        Mechanic::Mining(_) => "mining",
        Mechanic::TileExtract(_) => "tile-extract",
        Mechanic::TileDispose(_) => "tile-dispose",
        Mechanic::Plant(_) => "plant",
        Mechanic::Solar(_) => "solar",
        Mechanic::Generator(_) => "generator",
        Mechanic::Boiler(_) => "boiler",
        Mechanic::Reactor(_) => "reactor",
        Mechanic::FusionReactor(_) => "fusion-reactor",
        Mechanic::FusionGenerator(_) => "fusion-generator",
        Mechanic::ItemFuel(_) => "item-fuel",
        Mechanic::FluidFuel(_) => "fluid-fuel",
        Mechanic::FluidHeat(_) => "fluid-heat",
        Mechanic::ItemLaunch(_) => "item-launch",
        Mechanic::Spoil(_) => "spoil",
        Mechanic::VirtualScience(_) => "virtual-science",
        _ => "other",
    }
}

// Keep the LP and every port on the same scale. For a non-divisible
// machine count use integer-sized groups where the largest still fits
// its belts. Equal fractional cuts can otherwise round up every column.
pub(crate) fn scaled_branch(b: &BranchSpec, share: f64, machine_count: usize) -> BranchSpec {
    let mut part = b.clone();
    part.machine_count = machine_count;
    part.exact_machines *= share;
    for (_, rate) in part
        .item_inputs
        .iter_mut()
        .chain(&mut part.item_outputs)
        .chain(&mut part.fluid_inputs)
        .chain(&mut part.fluid_outputs)
    {
        *rate *= share;
    }
    part
}

/// Split into whole columns when the fullest one fits both its input
/// and its output. On a long chain of taps, repeatedly rounding up a
/// fractional column can use all available supply before the last tap
/// even starts. Permit one more column if at least half the original
/// columns would otherwise each pay for an extra machine. Keep the
/// existing number of taps for fractional or padded loads. Their spare
/// throughput supports bursty refills, and spreading a partial machine
/// over an additional tap can change every upstream split.
fn whole_columns(machines: usize, exact: f64, minimum: usize, load: f64) -> Option<usize> {
    if machines < minimum || minimum == 0 {
        return None;
    }
    let fits = |n| machines.div_ceil(n) as f64 / machines as f64 * load <= 1. + 1e-9;
    if fits(minimum) {
        return Some(minimum);
    }
    let leftover = machines % minimum;
    if (machines as f64 - exact).abs() <= 1e-9
        && minimum >= 4
        && machines > minimum
        && leftover > 0
        && leftover <= minimum / 2
        && fits(minimum + 1)
    {
        Some(minimum + 1)
    } else {
        None
    }
}

#[test]
fn extra_column_can_avoid_cumulative_rounding() {
    // A row can serve 7.5 machines. A nominal 7 x 7.143 layout
    // rounds to 56; two sevens and six sixes use exactly 50.
    assert_eq!(whole_columns(50, 50., 7, 200. / 30.), Some(8));
    assert_eq!(whole_columns(25, 25., 4, 100. / 30.), Some(4));
    assert_eq!(whole_columns(16, 16., 7, 6.4), Some(8));
    assert_eq!(whole_columns(16, 15.3, 7, 6.4), None);
    assert_eq!(whole_columns(11, 10.2, 5, 4.08), None);
    assert_eq!(whole_columns(11, 10.2, 5, 3.5), Some(5));
    assert_eq!(whole_columns(6, 6., 7, 6.4), None);
    assert_eq!(whole_columns(6, 6., 4, 4.), None);
    assert_eq!(whole_columns(39, 39., 5, 5.), None);
}

/// Split any branch whose single-belt item input or total item output exceeds `belt_speed`
/// into `k` parallel sub-branches so every sub-branch fits within 1 belt of throughput.
pub(crate) fn split_high_throughput_branches(
    branches: Vec<BranchSpec>,
    external_items: &[String],
    proto_meta: &FluidPortRegistry,
    belt_speed: f64,
    options: &crate::LayoutOptions,
) -> Vec<BranchSpec> {
    let ext_set: std::collections::HashSet<&str> = external_items.iter().map(String::as_str).collect();
    const Z_SIGMA: f64 = 3.0; // 99.87% non-stall quantile
    const WINDOW_SEC: f64 = 2.0; // 2-second belt smoothing window
    let mut out = Vec::new();
    for mut b in branches {
        // P1 #2: Account for actual physical per-input belt capacity:
        // - Beaconed branches with >=2 inputs share ONE West belt (2 half-lanes -> 0.5 * belt_speed each).
        // - Branches with >=4 inputs share ONE East far belt for inputs 2 & 3 (0.5 * belt_speed each).
        let lacks_long = proto_meta.arm(2, &options.long_inserter_name).is_none();
        let use_paired_feeds = b.item_inputs.len() > 4 || (b.item_inputs.len() >= 3 && lacks_long);
        let extended = crate::layout::many_inputs::woven_arm(&b, proto_meta, options);
        let singleton = use_paired_feeds && extended.is_none();
        let parallel_short = use_paired_feeds && !singleton
            && crate::layout::many_inputs::parallel_short(&b);
        if use_paired_feeds {
            // Inputs arrive in descending order. The first two share
            // the high-capacity short pickup. Give the slowest of the
            // three remaining items to the busier long arm. Do this
            // before rating the arms and keep this order for routing.
            if parallel_short && b.item_inputs.len()==5 &&
                b.item_inputs[3].1>b.item_inputs[4].1 {
                b.item_inputs.swap(3,4);
            }
            let short = proto_meta
                .arm(1, "bulk-inserter")
                .or_else(|| proto_meta.arm(1, &options.inserter_name));
            for (i, pair) in b.item_inputs.chunks(2).enumerate() {
                let arm = if !singleton && i > 0 {
                    extended.map(|(name, _)| name)
                } else {
                    short
                };
                if let Some(arm) = arm {
                    let rate: f64 = pair.iter().map(|(_, rate)| rate).sum();
                    let pickups = if i == 0 && parallel_short { 2.0 } else { 1.0 };
                    let capacity = pickups * proto_meta.arm_rate(arm, options.tech_bonuses);
                    b.machine_count = b.machine_count.max((rate / capacity).ceil() as usize);
                }
            }
            if let Some(name) = short {
                let rate: f64 = b.item_outputs.iter().map(|(_, rate)| rate).sum();
                b.machine_count = b
                    .machine_count
                    .max((rate / proto_meta.arm_rate(name, options.tech_bonuses)).ceil() as usize);
            }
        }
        let lane_share_west = (b.beacon.is_some() || lacks_long) && b.item_inputs.len() >= 2;
        let lane_share_east = b.item_inputs.len() >= 4;
        let input_load = b
            .item_inputs
            .iter()
            .enumerate()
            .map(|(idx, (item, r))| {
                let is_internal = !ext_set.contains(item.as_str());
                let eff_cap = if is_internal
                    || use_paired_feeds
                    || (lane_share_west && idx < 2)
                    || (lane_share_east && (2..4).contains(&idx))
                {
                    crate::belt_lanes::lane_capacity(belt_speed)
                } else {
                    belt_speed
                };
                // On a shared feed the two lanes cannot compensate for each
                // other. Reserve space for pickup gaps and batch refills.
                let fill = if parallel_short && idx < 2 { 0.85 } else { 1.0 };
                *r / (fill * eff_cap)
            })
            .fold(0.0, f64::max);
        let single = crate::layout::many_inputs::needs_own_column(&b, proto_meta, options);
        let in_splits = (input_load.ceil() as usize)
            .max(if single { b.machine_count } else { 1 });
        let sum_out: f64 = b.item_outputs.iter().map(|(_, r)| *r).sum();

        // Exact mu + z * sigma <= belt_speed check using prototype per-craft variance!
        // All inserters in a single machine column unload onto the same belt lane.
        // A direct-drop chute can also concentrate output on one lane.
        // Direct-drop machines (e.g. recycler) drop 1-high unstacked items onto one belt lane,
        // even when `belt_stack_size > 1` (unlike stack-inserter outputs).
        let output_capacity = if b.is_direct_drop {
            crate::belt_lanes::lane_capacity(belt_speed / options.belt_stack_size.max(1) as f64)
        } else {
            crate::belt_lanes::lane_capacity(belt_speed)
        };
        // A perishable self-feeding stream competes with its own return
        // branch during cold start. Leave half of the output lane for it.
        let perishable_loop = b.item_outputs.iter().any(|(k,_)| {
            proto_meta.spoil_result(k).is_some() && b.item_inputs.iter().any(|(input,_)|input == k)
        });
        let output_capacity = if perishable_loop { output_capacity * 0.5 } else { output_capacity };
        let mut out_splits = (sum_out / output_capacity - 1e-9).ceil().max(1.0) as usize;
        if let Some(stats) = proto_meta.recipe_output_stats(&b.recipe)
            && stats.mean_per_craft > 1e-9
            && stats.var_per_craft > 1e-9
        {
            let crafts_per_sec = sum_out / stats.mean_per_craft;
            while out_splits < b.machine_count.max(1) {
                let k = out_splits as f64;
                let sub_mean = sum_out / k;
                let sub_crafts = crafts_per_sec / k;
                let sub_sigma = ((sub_crafts * stats.var_per_craft) / WINDOW_SEC).sqrt();
                if sub_mean + Z_SIGMA * sub_sigma <= output_capacity {
                    break;
                }
                out_splits += 1;
            }
        }

        let splits = in_splits
            .max(out_splits)
            .max(if singleton { b.machine_count } else { 1 })
            .max(1);
        if splits == 1 {
            out.push(b);
            continue;
        }
        let deterministic=!use_paired_feeds && !b.is_direct_drop && b.catalyst_items.is_empty()
            && proto_meta.recipe_output_stats(&b.recipe).is_none_or(|s| s.var_per_craft <= 1e-9)
            && !b.item_inputs.iter().chain(&b.item_outputs)
                .any(|(key, _)| proto_meta.spoil_ticks(key).is_some());
        let whole=if deterministic{
            whole_columns(b.machine_count,b.exact_machines,splits,input_load.max(sum_out/output_capacity))
        }else{None};
        let splits=whole.unwrap_or(splits);
        let proportional=whole.is_some() && !b.machine_count.is_multiple_of(splits);
        for index in 0..splits {
            let (share, count) = if proportional {
                let n = b.machine_count / splits + usize::from(index < b.machine_count % splits);
                (n as f64 / b.machine_count as f64, n)
            } else {
                let share = 1. / splits as f64;
                let mut count = (b.exact_machines * share - 1e-9).ceil().max(1.) as usize;
                if use_paired_feeds {
                    count = count.max(b.machine_count.div_ceil(splits));
                }
                (share, count)
            };
            out.push(scaled_branch(&b, share, count));
        }
    }
    for b in &mut out {
        crate::layout::transfer::size_row(b, proto_meta, options);
    }
    out
}

/// Extract an optimized `BusPlan` from a solved `FactoryDocument`.
pub fn extract_bus_plan(
    factory: &FactoryDocument,
    status: &SolveStatus,
    store: &PrototypeStore,
    proto_meta: &FluidPortRegistry,
    game: &GameState,
    belt_speed: f64,
) -> Result<BusPlan, ExtractError> {
    extract_with_options(
        factory,
        status,
        store,
        proto_meta,
        game,
        belt_speed,
        &crate::LayoutOptions::default(),
    ).map(|extracted|extracted.plan)
}

/// Retain the unsplit production columns for product attribution. Two
/// parallel rows of the same recipe would otherwise be indistinguishable.
pub(crate) struct Extracted {
    pub plan: BusPlan,
    pub raw: Vec<BranchSpec>,
}

pub(crate) fn extract_with_options(
    factory: &FactoryDocument,
    status: &SolveStatus,
    store: &PrototypeStore,
    proto_meta: &FluidPortRegistry,
    game: &GameState,
    belt_speed: f64,
    options: &crate::LayoutOptions,
) -> Result<Extracted, ExtractError> {
    extract_with_branch_ranks(factory, status, store, proto_meta, game, belt_speed, options, None)
}

pub(crate) fn extract_with_branch_ranks(
    factory: &FactoryDocument,
    status: &SolveStatus,
    store: &PrototypeStore,
    proto_meta: &FluidPortRegistry,
    game: &GameState,
    belt_speed: f64,
    options: &crate::LayoutOptions,
    ranks: Option<&std::collections::HashMap<metatorio_runtime::id::MechanicId, usize>>,
) -> Result<Extracted, ExtractError> {
    project(factory, status, store, proto_meta, game, belt_speed, options, Projection::Bus(ranks))
}

/// Keep terrain conversion, fuel, byproduct relief and the solved boundary
/// common to both engines. Cell synthesis chooses its own grouping, order
/// and physical port allocation, without planning any bus tracks.
pub(crate) fn unsplit_plan(
    factory: &FactoryDocument,
    status: &SolveStatus,
    store: &PrototypeStore,
    proto_meta: &FluidPortRegistry,
    game: &GameState,
    options: &crate::LayoutOptions,
) -> Result<Extracted, ExtractError> {
    project(factory, status, store, proto_meta, game, options.effective_belt_spec().items_per_sec,
        options, Projection::Cells)
}

enum Projection<'a> {
    Cells,
    Bus(Option<&'a std::collections::HashMap<metatorio_runtime::id::MechanicId, usize>>),
}

fn project(
    factory: &FactoryDocument,
    status: &SolveStatus,
    store: &PrototypeStore,
    proto_meta: &FluidPortRegistry,
    game: &GameState,
    belt_speed: f64,
    options: &crate::LayoutOptions,
    projection: Projection<'_>,
) -> Result<Extracted, ExtractError> {
    let cells = matches!(projection, Projection::Cells);
    let ranks = match projection {
        Projection::Cells => None,
        Projection::Bus(ranks) => ranks,
    };
    let SolveStatus::Solved {
        mechanics,
        flows: balances,
        ..
    } = status
    else {
        return Err(ExtractError::NotSolved(format!("{status:?}")));
    };

    if !belt_speed.is_finite() || belt_speed <= 0.0 { return Err(ExtractError::InvalidBeltSpeed); }
    let ctx = Context::new(store, game);
    let active = physical_rows(factory, mechanics, &ctx)?;

    let mut temperatures = temperatures::Temperatures::default();
    let mut raw_branches: Vec<BranchSpec> = Vec::new();
    let mut converted_terrain: Vec<ConvertedTerrainMechanic> = Vec::new();
    let mut implicit_external_items: BTreeMap<String, f64> = BTreeMap::new();
    let mut implicit_external_fluids: BTreeMap<String, f64> = BTreeMap::new();
    let mut terrain_demand_items_map: BTreeMap<String, f64> = BTreeMap::new();
    let mut terrain_demand_fluids_map: BTreeMap<String, f64> = BTreeMap::new();

    for fuel::ActiveRow {
        sol,
        mechanic,
        flows,
    } in active
    {
        let branch_rank = ranks.and_then(|ranks| ranks.get(&sol.mechanic)).copied();
        let mut item_inputs = Vec::new();
        let mut item_outputs = Vec::new();
        let mut fluid_inputs = Vec::new();
        let mut fluid_outputs = Vec::new();

        for flow in &flows {
            for (dual, &rate_per_machine) in flow {
                let total_rate = rate_per_machine * sol.amount;
                if total_rate.abs() <= 1e-12 {
                    continue;
                }
                match dual {
                    DualVar::Item(id) => {
                        let key = item_bus_key(id);
                        if total_rate < 0.0 {
                            if let Some((_, ex)) = item_inputs.iter_mut().find(|(k, _)| k == &key) {
                                *ex += -total_rate;
                            } else {
                                item_inputs.push((key, -total_rate));
                            }
                        } else if let Some((_, ex)) = item_outputs.iter_mut().find(|(k, _)| k == &key) {
                            *ex += total_rate;
                        } else {
                            item_outputs.push((key, total_rate));
                        }
                    }
                    DualVar::Fluid { name, temperature } => {
                        temperatures.require(name, *temperature)?;
                        if total_rate < 0.0 {
                            fluid_inputs.push((name.clone(), -total_rate));
                        } else {
                            fluid_outputs.push((name.clone(), total_rate));
                        }
                    }
                    _ => {}
                }
            }
        }

        match mechanic {
            Mechanic::Recipe(rm) => {
                let is_direct_drop = crate::catalog::is_direct_drop_machine(store, &rm.machine.id);
                let can_mirror = crate::catalog::can_mirror_machine(store, &rm.machine.id);
                let raw_fp = entity_tile_footprint(store, &rm.machine.id);
                // Recycler faces East (4), rotating its 2x4 North footprint to 4x2 so its chute drops East!
                let footprint = if is_direct_drop { (raw_fp.1, raw_fp.0) } else { raw_fp };
                let machine_count = (sol.amount - 1e-9).ceil().max(1.0) as usize;
                let machine_modules: Vec<(String, String)> = rm
                    .module_config
                    .modules
                    .iter()
                    .map(|m| (m.id.clone(), m.quality.clone()))
                    .collect();

                let mut towers = rm.module_config.beacons.iter().filter(|b| b.count > 0);
                let beacon = if let Some(bc) = towers.next() {
                    let unsupported = || ExtractError::UnsupportedBeacon(rm.recipe.id.clone());
                    if towers.next().is_some() {
                        return Err(unsupported());
                    }
                    let recipe = store.get(metatorio_data::store::PrototypeGroup::Recipe, &rm.recipe.id)
                        .and_then(|r| r.component::<metatorio_data::RecipeComponent>());
                    let geometry = BeaconRow::for_recipe(store, &rm.machine.id, &bc.beacon, recipe)
                        .for_config(bc.count, bc.share).ok_or_else(unsupported)?;
                    let slots = effective_beacon_module_slots(store, &bc.beacon);
                    let mut modules_per_beacon = Vec::new();
                    for (module, count) in &bc.modules {
                        let per_tower = count / bc.count;
                        if count % bc.count != 0 || per_tower > slots - modules_per_beacon.len() {
                            return Err(unsupported());
                        }
                        modules_per_beacon.extend(std::iter::repeat_n(
                            (module.id.clone(), module.quality.clone()), per_tower));
                    }
                    Some(BranchBeaconSpec {
                        beacon: bc.beacon.id.clone(),
                        quality: bc.beacon.quality.clone(),
                        count_per_machine: bc.count,
                        share: bc.share,
                        geometry: Some(geometry),
                        modules_per_beacon,
                    })
                } else { None };

                item_inputs.sort_by(|a, b| b.1.total_cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
                raw_branches.push(BranchSpec {
                    index: branch_rank.unwrap_or(usize::MAX),
                    recipe: rm.recipe.id.clone(),
                    recipe_quality: rm.recipe.quality.clone(),
                    machine: rm.machine.id.clone(),
                    machine_quality: rm.machine.quality.clone(),
                    exact_machines: sol.amount,
                    machine_count,
                    footprint,
                    is_direct_drop,
                    can_mirror,
                    is_spoil_buffer: false,
                    machine_modules,
                    beacon,
                    item_inputs,
                    item_outputs,
                    catalyst_items: proto_meta.recipe_catalysts(&rm.recipe.id).to_vec(),
                    fluid_inputs,
                    fluid_outputs,
                });
            }
            Mechanic::ItemFuel(_) => {
                // Already resolved directly into each burner/biochamber branch's solid fuel input belt!
            }
            Mechanic::Spoil(sp) => {
                // Dedicated physical Spoilage Aging Buffer (`steel-chest` bank with filtered output inserters)!
                let base_name = sp.item.id.as_str();
                let spoil_sec = proto_meta.spoil_ticks(base_name).unwrap_or(18_000) as f64 / 60.0;
                let rate = item_inputs.first().map(|(_, r)| *r).unwrap_or(sol.amount);
                // 48-slot steel chest * 50 items/slot = 2400 capacity; keep >= 2 chests for smooth buffering.
                let chests = ((rate * spoil_sec) / 2400.0).ceil().max(2.0) as usize;
                raw_branches.push(BranchSpec {
                    index: branch_rank.unwrap_or(usize::MAX),
                    recipe: format!("spoil-buffer:{}", sp.item.id),
                    recipe_quality: sp.item.quality.clone(),
                    machine: "steel-chest".to_string(),
                    machine_quality: "normal".to_string(),
                    exact_machines: chests as f64,
                    machine_count: chests,
                    footprint: (1, 1),
                    is_direct_drop: false,
                    can_mirror: false,
                    is_spoil_buffer: true,
                    machine_modules: Vec::new(),
                    beacon: None,
                    item_inputs,
                    item_outputs,
                    catalyst_items: Vec::new(),
                    fluid_inputs: Vec::new(),
                    fluid_outputs: Vec::new(),
                });
            }
            other => {
                // Bidirectional terrain mechanic conversion:
                // - Outputs (ore/fruit/water) -> implicit external inputs entering West of Main Bus
                // - Inputs (mining fluid catalyst like sulfuric-acid, seeds for agricultural towers) ->
                //   external demand exports exiting East of Main Bus for the player to hook up!
                let mut conv_outputs = Vec::new();
                let mut conv_inputs = Vec::new();
                for (k, r) in &item_outputs {
                    *implicit_external_items.entry(k.clone()).or_insert(0.0) += *r;
                    conv_outputs.push((format!("item:{k}"), *r));
                }
                for (k, r) in &fluid_outputs {
                    *implicit_external_fluids.entry(k.clone()).or_insert(0.0) += *r;
                    conv_outputs.push((format!("fluid:{k}"), *r));
                }
                for (k, r) in &item_inputs {
                    *terrain_demand_items_map.entry(k.clone()).or_insert(0.0) += *r;
                    conv_inputs.push((format!("item:{k}"), *r));
                }
                for (k, r) in &fluid_inputs {
                    *terrain_demand_fluids_map.entry(k.clone()).or_insert(0.0) += *r;
                    conv_inputs.push((format!("fluid:{k}"), *r));
                }
                converted_terrain.push(ConvertedTerrainMechanic {
                    kind: mechanic_kind_label(other).to_string(),
                    description: format!("{other:?}"),
                    amount: sol.amount,
                    converted_outputs: conv_outputs,
                    converted_inputs: conv_inputs,
                });
            }
        }
    }

    if raw_branches.is_empty() {
        return Err(ExtractError::NoPlaceableBranches);
    }

    // Split high-throughput branches (> 1 belt) into parallel sub-branches!
    raw_branches.sort_by(|a, b| a.recipe.cmp(&b.recipe).then(a.machine.cmp(&b.machine)));
    let mut raw_sup: BTreeMap<String, f64> = BTreeMap::new();
    let mut raw_dem: BTreeMap<String, f64> = BTreeMap::new();
    for b in &raw_branches {
        for (k, r) in &b.item_outputs { *raw_sup.entry(k.clone()).or_default() += *r; }
        for (k, r) in &b.item_inputs { *raw_dem.entry(k.clone()).or_default() += *r; }
    }
    let ext_names: Vec<String> = raw_dem
        .iter()
        .filter(|(k, d)| **d > raw_sup.get(*k).copied().unwrap_or(0.0) + 1e-6)
        .map(|(k, _)| k.clone())
        .collect();
    let mut split_branches = if cells {
        raw_branches.clone()
    } else {
        split_high_throughput_branches(
            raw_branches.clone(),
            &ext_names,
            proto_meta,
            belt_speed,
            options,
        )
    };
    renewal::reserve(&mut split_branches, &raw_dem, proto_meta);
    let variable = recycling::variable_products(&split_branches, proto_meta);
    if !factory.strict_sink {
        recycling::reserve(
            &mut split_branches,
            &variable,
            &ext_names,
            belt_speed,
            options,
            cells,
        );
    }

    // Aggregate external inputs and final target outputs before optimizing branch order.
    let mut item_supply: BTreeMap<String, f64> = BTreeMap::new();
    let mut item_demand: BTreeMap<String, f64> = BTreeMap::new();
    let mut fluid_supply: BTreeMap<String, f64> = BTreeMap::new();
    let mut fluid_demand: BTreeMap<String, f64> = BTreeMap::new();

    for b in &split_branches {
        for (k, r) in &b.item_inputs {
            *item_demand.entry(k.clone()).or_insert(0.0) += *r;
        }
        for (k, r) in &b.item_outputs {
            *item_supply.entry(k.clone()).or_insert(0.0) += *r;
        }
        for (k, r) in &b.fluid_inputs {
            *fluid_demand.entry(k.clone()).or_insert(0.0) += *r;
        }
        for (k, r) in &b.fluid_outputs {
            *fluid_supply.entry(k.clone()).or_insert(0.0) += *r;
        }
    }

    let mut target_items_map: BTreeMap<String, f64> = terrain_demand_items_map.clone();
    let mut target_fluids_map: BTreeMap<String, f64> = terrain_demand_fluids_map.clone();
    for (k, r) in &terrain_demand_items_map {
        *item_demand.entry(k.clone()).or_insert(0.0) += *r;
    }
    for (k, r) in &terrain_demand_fluids_map {
        *fluid_demand.entry(k.clone()).or_insert(0.0) += *r;
    }
    let target_outputs = targets::exports(factory, balances, &mut temperatures, |flow| {
        let net = |k: &str,
                   supply: &BTreeMap<String, f64>,
                   implicit: &BTreeMap<String, f64>,
                   demand: &BTreeMap<String, f64>| {
            supply.get(k).copied().unwrap_or_default()
                + implicit.get(k).copied().unwrap_or_default()
                - demand.get(k).copied().unwrap_or_default()
        };
        match flow {
            DualVar::Item(id) => Some(net(
                &item_bus_key(id),
                &item_supply,
                &implicit_external_items,
                &item_demand,
            )),
            DualVar::Fluid { name, .. } => Some(net(
                name,
                &fluid_supply,
                &implicit_external_fluids,
                &fluid_demand,
            )),
            _ => None,
        }
    })?;
    for (key, amount) in &target_outputs {
        if let Some(name) = key.strip_prefix("fluid:") {
            *fluid_demand.entry(name.to_owned()).or_default() += amount;
            *target_fluids_map.entry(name.to_owned()).or_default() += amount;
        } else {
            *item_demand.entry(key.clone()).or_default() += amount;
            *target_items_map.entry(key.clone()).or_default() += amount;
        }
    }

    let mut external_items_map: BTreeMap<String, f64> = BTreeMap::new();
    let mut overflow_items_map: BTreeMap<String, f64> = BTreeMap::new();
    let mut bus_items: Vec<(String, f64)> = Vec::new();
    let all_items: BTreeSet<String> = item_supply
        .keys()
        .chain(item_demand.keys())
        .chain(implicit_external_items.keys())
        .cloned()
        .collect();
    for item in &all_items {
        let sup = item_supply.get(item).copied().unwrap_or(0.0);
        let dem = item_demand.get(item).copied().unwrap_or(0.0);
        let ext = (dem - sup)
            .max(0.0)
            .max(implicit_external_items.get(item).copied().unwrap_or(0.0));
        if ext > 1e-6 {
            external_items_map.insert(item.clone(), ext);
        }
        let surplus = (sup + ext) - dem;
        if !factory.strict_sink && surplus > 1e-5 {
            overflow_items_map.insert(item.clone(), surplus);
        }
        let peak = (sup + ext).max(dem);
        if peak > 1e-9 {
            bus_items.push((item.clone(), peak));
        }
    }

    let mut external_fluids_map: BTreeMap<String, f64> = BTreeMap::new();
    let mut overflow_fluids_map: BTreeMap<String, f64> = BTreeMap::new();
    let mut bus_fluids: Vec<(String, f64)> = Vec::new();
    let all_fluids: BTreeSet<String> = fluid_supply
        .keys()
        .chain(fluid_demand.keys())
        .chain(implicit_external_fluids.keys())
        .cloned()
        .collect();
    for fluid in &all_fluids {
        let sup = fluid_supply.get(fluid).copied().unwrap_or(0.0);
        let dem = fluid_demand.get(fluid).copied().unwrap_or(0.0);
        let ext = (dem - sup)
            .max(0.0)
            .max(implicit_external_fluids.get(fluid).copied().unwrap_or(0.0));
        if ext > 1e-6 {
            external_fluids_map.insert(fluid.clone(), ext);
        }
        let surplus = (sup + ext) - dem;
        if !factory.strict_sink && surplus > 1e-5 {
            overflow_fluids_map.insert(fluid.clone(), surplus);
        }
        let peak = (sup + ext).max(dem);
        if peak > 1e-9 {
            bus_fluids.push((fluid.clone(), peak));
        }
    }

    let fluid_temperatures = temperatures.finish(factory, balances, &external_fluids_map)?;

    // Include overflow exits in East-end demand for cut-width optimization!
    let mut east_exit_items = target_items_map.clone();
    for (k, v) in &overflow_items_map {
        *east_exit_items.entry(k.clone()).or_insert(0.0) += *v;
    }

    let (best_order, initial_cost, optimized_cost) = if cells {
        ((0..split_branches.len()).collect(), 0., 0.)
    } else if ranks.is_some() {
        let mut order: Vec<_> = (0..split_branches.len()).collect();
        order.sort_by_key(|&i| split_branches[i].index);
        crate::bus_opt::improve_branch_order(
            &split_branches, &external_items_map, &east_exit_items, proto_meta, belt_speed, order,
        )
    } else {
        optimize_branch_order(
            &split_branches, &external_items_map, &east_exit_items, proto_meta, belt_speed,
        )
    };

    let (best_order, optimized_cost) = if cells {
        (recycling::upstream_first(&split_branches, best_order), optimized_cost)
    } else if variable.is_empty() {
        (best_order, optimized_cost)
    } else {
        let mut order = recycling::upstream_first(&split_branches, best_order);
        recycling::shorten_buffers(&split_branches, &mut order);
        let cost = crate::bus_opt::evaluate_order_cost(
            &split_branches,
            &order,
            &external_items_map,
            &east_exit_items,
            proto_meta,
            belt_speed,
        );
        (order, cost)
    };
    let branches: Vec<BranchSpec> = best_order
        .into_iter()
        .enumerate()
        .map(|(new_idx, orig_idx)| {
            let mut b = split_branches[orig_idx].clone();
            b.index = new_idx;
            b
        })
        .collect();

    if !factory.strict_sink {
        recycling::add_relief(
            &branches,
            variable,
            &external_items_map,
            &target_items_map,
            &mut overflow_items_map,
        );
    }
    let bus_opt = if cells {
        BusOptimizationReport::default()
    } else {
        build_optimized_bus_tracks(
            &branches,
            &external_items_map,
            &target_items_map,
            &overflow_items_map,
            &external_fluids_map,
            &target_fluids_map,
            &overflow_fluids_map,
            belt_speed,
            initial_cost,
            optimized_cost,
        )
    };

    let mut cold_start_loops =
        detect_cold_start_loops(&branches, &external_items_map, &external_fluids_map);
    for component in &mut cold_start_loops {
        cold_start::plan_seeds(component, &branches, store);
    }

    let mut plan=BusPlan {
        name: factory.name.clone(),
        branches,
        bus_items,
        bus_fluids,
        fluid_temperatures,
        external_items: external_items_map.into_iter().collect(),
        external_fluids: external_fluids_map.into_iter().collect(),
        target_outputs,
        overflow_items: overflow_items_map.into_iter().collect(),
        overflow_fluids: overflow_fluids_map.into_iter().collect(),
        terrain_demand_items: terrain_demand_items_map.into_iter().collect(),
        terrain_demand_fluids: terrain_demand_fluids_map.into_iter().collect(),
        converted_terrain_mechanics: converted_terrain,
        bus_opt,
        cold_start_loops,
    };
    if !cells {
        balance::reserve_tight(&mut plan, proto_meta, belt_speed);
    }
    Ok(Extracted {
        plan,
        raw: raw_branches,
    })
}

/// Detect strongly-connected recipe/resource feedback loops (self-loops like Kovarex or Pentapod Egg,
/// or multi-recipe loops like Gleba `bioflux <-> nutrients-from-bioflux`) via Tarjan's SCC algorithm.
/// Resources already supplied externally (`external > 0`) do not require a cold-start seed.
pub fn detect_cold_start_loops(
    branches: &[BranchSpec],
    external_items: &BTreeMap<String, f64>,
    external_fluids: &BTreeMap<String, f64>,
) -> Vec<ColdStartLoop> {
    // Merge split rows, keeping distinct quality chains and machine fuels
    // independent. Otherwise a free starter in one can hide a second loop.
    let mut recipe_list: Vec<String> = Vec::new();
    let mut recipe_idx = BTreeMap::new();
    let mut rec_in_items: Vec<BTreeSet<String>> = Vec::new();
    let mut rec_out_items: Vec<BTreeSet<String>> = Vec::new();
    let mut rec_in_fluids: Vec<BTreeSet<String>> = Vec::new();
    let mut rec_out_fluids: Vec<BTreeSet<String>> = Vec::new();

    for b in branches {
        if b.is_spoil_buffer {
            continue;
        }
        let idx = *recipe_idx.entry((&b.recipe, &b.recipe_quality, &b.machine, &b.machine_quality))
            .or_insert_with(|| {
            let i = recipe_list.len();
            recipe_list.push(b.recipe.clone());
            rec_in_items.push(BTreeSet::new());
            rec_out_items.push(BTreeSet::new());
            rec_in_fluids.push(BTreeSet::new());
            rec_out_fluids.push(BTreeSet::new());
            i
        });
        for (k, r) in &b.item_inputs {
            if *r > 1e-9 && external_items.get(k).copied().unwrap_or(0.0) <= 1e-9 {
                rec_in_items[idx].insert(k.clone());
            }
        }
        for (k, r) in &b.item_outputs {
            if *r > 1e-9 {
                rec_out_items[idx].insert(k.clone());
            }
        }
        for (k, r) in &b.fluid_inputs {
            if *r > 1e-9 && external_fluids.get(k).copied().unwrap_or(0.0) <= 1e-9 {
                rec_in_fluids[idx].insert(k.clone());
            }
        }
        for (k, r) in &b.fluid_outputs {
            if *r > 1e-9 {
                rec_out_fluids[idx].insert(k.clone());
            }
        }
    }

    // Cycles supplied by an independent producer can bootstrap themselves.
    // Compute reachability using AND across all inputs, OR across producers.
    let mut available_items = BTreeSet::new();
    let mut available_fluids = BTreeSet::new();
    let n = recipe_list.len();
    let mut can_start = vec![false; n];
    loop {
        let mut changed = false;
        for i in 0..n {
            if !can_start[i]
                && rec_in_items[i].is_subset(&available_items)
                && rec_in_fluids[i].is_subset(&available_fluids)
            {
                can_start[i] = true;
                available_items.extend(rec_out_items[i].iter().cloned());
                available_fluids.extend(rec_out_fluids[i].iter().cloned());
                changed = true;
            }
        }
        if !changed {
            break;
        }
    }
    for inputs in &mut rec_in_items {
        inputs.retain(|k| !available_items.contains(k));
    }
    for inputs in &mut rec_in_fluids {
        inputs.retain(|k| !available_fluids.contains(k));
    }
    let mut adj: Vec<Vec<usize>> = vec![Vec::new(); n];
    let mut self_loop = vec![false; n];
    for u in 0..n {
        for v in 0..n {
            let shares_item = rec_out_items[u].iter().any(|it| rec_in_items[v].contains(it));
            let shares_fluid = rec_out_fluids[u].iter().any(|fl| rec_in_fluids[v].contains(fl));
            if shares_item || shares_fluid {
                if u == v {
                    self_loop[u] = true;
                } else {
                    adj[u].push(v);
                }
            }
        }
    }

    // Standard iterative/recursive Tarjan SCC.
    struct Tarjan<'a> {
        adj: &'a [Vec<usize>],
        index: usize,
        indices: Vec<Option<usize>>,
        lowlink: Vec<usize>,
        on_stack: Vec<bool>,
        stack: Vec<usize>,
        sccs: Vec<Vec<usize>>,
    }
    impl<'a> Tarjan<'a> {
        fn dfs(&mut self, v: usize) {
            self.indices[v] = Some(self.index);
            self.lowlink[v] = self.index;
            self.index += 1;
            self.stack.push(v);
            self.on_stack[v] = true;
            for &w in &self.adj[v] {
                if self.indices[w].is_none() {
                    self.dfs(w);
                    self.lowlink[v] = self.lowlink[v].min(self.lowlink[w]);
                } else if self.on_stack[w] {
                    self.lowlink[v] = self.lowlink[v].min(self.indices[w].unwrap());
                }
            }
            if self.lowlink[v] == self.indices[v].unwrap() {
                let mut comp = Vec::new();
                while let Some(w) = self.stack.pop() {
                    self.on_stack[w] = false;
                    comp.push(w);
                    if w == v {
                        break;
                    }
                }
                self.sccs.push(comp);
            }
        }
    }

    let mut t = Tarjan {
        adj: &adj,
        index: 0,
        indices: vec![None; n],
        lowlink: vec![0; n],
        on_stack: vec![false; n],
        stack: Vec::new(),
        sccs: Vec::new(),
    };
    for v in 0..n {
        if t.indices[v].is_none() {
            t.dfs(v);
        }
    }

    let mut loops = Vec::new();
    for mut comp in t.sccs {
        if comp.len() < 2 && !(comp.len() == 1 && self_loop[comp[0]]) {
            continue;
        }
        comp.sort_unstable();
        let mut loop_items = BTreeSet::new();
        let mut loop_fluids = BTreeSet::new();
        for &u in &comp {
            for &v in &comp {
                for it in &rec_out_items[u] {
                    if rec_in_items[v].contains(it) {
                        loop_items.insert(it.clone());
                    }
                }
                for fl in &rec_out_fluids[u] {
                    if rec_in_fluids[v].contains(fl) {
                        loop_fluids.insert(fl.clone());
                    }
                }
            }
        }
        let loop_items: Vec<String> = loop_items.into_iter().collect();
        let loop_fluids: Vec<String> = loop_fluids.into_iter().collect();
        let suggested_seed = loop_items
            .first()
            .cloned()
            .or_else(|| loop_fluids.first().map(|f| format!("fluid:{f}")))
            .unwrap_or_default();
        let mut recipes: Vec<String> = comp.iter().map(|&i| recipe_list[i].clone()).collect();
        recipes.sort();
        recipes.dedup();
        loops.push(ColdStartLoop {
            recipes,
            loop_items,
            loop_fluids,
            suggested_seed,
            seeds: Vec::new(),
        });
    }
    loops.sort_by(|a, b| a.suggested_seed.cmp(&b.suggested_seed));
    loops
}

/// Reconstruct gross recipe ports and allocate actual item fuel before
/// choosing an engine. Net LP flows alone erase catalyst circulation.
pub(crate) fn physical_rows<'a>(
    factory: &'a FactoryDocument,
    mechanics: &'a [metatorio_runtime::solve::MechanicSolution],
    ctx: &Context<'_>,
) -> Result<Vec<fuel::ActiveRow<'a>>, ExtractError> {
    let entry_by_id: BTreeMap<_, _> = factory
        .mechanics
        .iter()
        .filter(|entry| entry.enabled)
        .map(|entry| (entry.id, &entry.mechanic))
        .collect();

    // Expand only solved, active rows once. The solver's fuel conversion columns
    // are virtual, so restore the actual solid inputs and spent items here.
    let mut active = Vec::new();
    for sol in mechanics {
        if sol.is_virtual || sol.amount.abs() <= 1e-9 {
            continue;
        }
        if !sol.amount.is_finite() || sol.amount < 0.0 {
            return Err(ExtractError::Mechanic(format!(
                "invalid machine quantity for {:?}",
                sol.mechanic
            )));
        }
        let &mechanic = entry_by_id.get(&sol.mechanic).ok_or_else(|| {
            ExtractError::Mechanic(format!("missing solved mechanic {:?}", sol.mechanic))
        })?;
        let flows = match mechanic {
            Mechanic::Recipe(rm) => metatorio_core::expand::recipe_port_flows(rm, ctx)
                .map(|(inputs, products)| vec![inputs, products])
                .ok_or_else(|| {
                    ExtractError::Mechanic(format!(
                        "cannot expand recipe {} on {}",
                        rm.recipe.id, rm.machine.id
                    ))
                })?,
            _ => metatorio_core::expand::expand([((), mechanic)], ctx)
                .variables
                .into_iter()
                .map(|v| v.flow)
                .collect(),
        };
        if flows.is_empty()
            || flows
                .iter()
                .flat_map(|flow| flow.values())
                .any(|r| !r.is_finite())
        {
            return Err(ExtractError::Mechanic(format!(
                "invalid expansion for {:?}",
                sol.mechanic
            )));
        }
        active.push(fuel::ActiveRow {
            sol,
            mechanic,
            flows,
        });
    }
    fuel::assign(&mut active)?;

    Ok(active)
}
