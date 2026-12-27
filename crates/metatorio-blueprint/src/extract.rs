//! Recover physical inputs, products, catalysts and external flows
//! from the solved document. Counts and allocations stay independent
//! of any particular placement or routing strategy.
mod absorption;
pub use absorption::Absorption;
pub(crate) mod capacity;
pub(crate) mod cold_start;
pub(crate) mod fuel;
mod recycling;
pub(crate) use recycling::RECOVERY_RESERVE;
pub use recycling::RecoveryInput;
pub(crate) mod renewal;
pub(crate) mod targets;
pub(crate) mod temperatures;

use std::collections::{BTreeMap, BTreeSet};

use metatorio_core::{Context, DualVar, GameState, IdWithQuality, Mechanic, NORMAL_QUALITY};
use metatorio_data::store::PrototypeStore;
use metatorio_runtime::analysis::{EquipmentDelta, SolvedLoads};
pub use metatorio_runtime::beacon_strategy::entity_footprint as entity_tile_footprint;
use metatorio_runtime::beacon_strategy::{
    BeaconRow, ResolvedBeaconGeometry, effective_beacon_module_slots,
};
use metatorio_runtime::document::FactoryDocument;
use metatorio_runtime::solve::SolveStatus;
use serde::{Deserialize, Serialize};

use crate::fluid_ports::FluidPortRegistry;

/// One independent input stream on a furnace with automatic recipe selection.
/// Rates are for the whole physical bank. Each mode has a separate LP origin.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FurnaceMode {
    pub source: usize,
    pub recipe: String,
    pub exact_machines: f64,
    pub input: (String, f64),
    pub outputs: Vec<(String, f64)>,
}

/// A physical group of machines working the same loadout. A shared
/// furnace retains all modes, including the representative recipe.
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
    /// Direct-drop sources use their east-facing size as the reference.
    pub footprint: (i32, i32),
    /// Direct-drop machines (e.g. a recycler) have no blueprint recipe. Their outlet
    /// may feed a belt, a controlled buffer or a hand over the blocked chute.
    #[serde(default)]
    pub is_direct_drop: bool,
    /// True if the machine prototype supports horizontal mirroring (`use_mirroring == Some(true)`).
    #[serde(default)]
    pub can_mirror: bool,
    /// True for dedicated spoilage aging buffer (`steel-chest` bank with filtered output inserters).
    #[serde(default)]
    pub is_spoil_buffer: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub furnace_modes: Vec<FurnaceMode>,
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

/// Record of an off-site mechanic converted into external material flows.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ConvertedTerrainMechanic {
    pub kind: String,
    pub description: String,
    pub amount: f64,
    pub converted_outputs: Vec<(String, f64)>,
    pub converted_inputs: Vec<(String, f64)>,
}

/// A one-time starting quantity for each machine running a particular recipe.
/// The steady-state LP and the ordinary inputs never include this stock.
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

/// A logistics inventory identified by blueprint entity number. Keep it
/// separate from the production branches, even on a crafting prototype.
/// The verifier reconstructs the incoming keys from physical contacts.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TransferInventory {
    pub footprint: (i32, i32),
    pub items: BTreeSet<String>,
}

/// Material balance and indivisible equipment for one installation.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct FactoryPlan {
    pub name: String,
    /// Rule projection used to derive the rates. Absent on original dumps
    /// and legacy plans. This does not identify a game save or a solve.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub profile_id: Option<metatorio_data::profile::ProfileId>,
    /// Obligations from the game state and solved document that cannot be
    /// recovered from geometry alone. Keep them through export and rechecks.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub unverified_production: Vec<String>,
    /// Optimized branch ordering (arbitrary order allowed; supports coupled cycles!).
    pub branches: Vec<BranchSpec>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub transfer_inventories: BTreeMap<u32, TransferInventory>,
    /// Feasible Celsius interval for each shared pipeline.
    #[serde(default)]
    pub fluid_temperatures: BTreeMap<String, [i32; 2]>,
    /// External item inputs.
    pub external_items: Vec<(String, f64)>,
    /// Fuel item rates (per second) resolved from imported watts, already
    /// included in the material balance. Empty for fully specified fuels.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub inferred_fuels: Vec<(String, f64)>,
    /// External fluid inputs.
    pub external_fluids: Vec<(String, f64)>,
    /// Target final outputs.
    pub target_outputs: Vec<(String, f64)>,
    /// Non-strict-sink overflow solids. A zero nominal rate identifies a
    /// low-priority exit for stochastic co-products with no planned waste.
    pub overflow_items: Vec<(String, f64)>,
    /// Non-strict-sink overflow fluids.
    pub overflow_fluids: Vec<(String, f64)>,
    /// External inputs required by converted terrain mechanics (e.g. seeds for agricultural towers,
    /// sulfuric-acid catalyst for uranium mining).
    pub terrain_demand_items: Vec<(String, f64)>,
    pub terrain_demand_fluids: Vec<(String, f64)>,
    /// Terrain-dependent / power mechanics automatically converted to implicit external inputs.
    pub converted_terrain_mechanics: Vec<ConvertedTerrainMechanic>,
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
            Self::UnsupportedBeacon(recipe) => write!(
                f,
                "cannot realize the solved beacon count, sharing or module loadout for recipe `{recipe}`"
            ),
            Self::InvalidBeltSpeed => write!(f, "belt throughput must be finite and positive"),
            Self::TargetBalance(msg)
            | Self::Temperature(msg)
            | Self::Mechanic(msg)
            | Self::Fuel(msg) => f.write_str(msg),
            Self::NotSolved(msg) => write!(f, "factory is not solved: {msg}"),
            Self::NoPlaceableBranches => {
                write!(f, "solved factory contains no placeable recipe branches")
            }
        }
    }
}

impl std::error::Error for ExtractError {}

/// Canonical material key for an item (includes quality suffix only when non-normal).
pub fn item_key(id: &IdWithQuality) -> String {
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

/// Check the document before choosing a layout engine. A sparse solution
/// omits idle rows, and a failed packing strategy can trigger a fallback.
pub(crate) fn check_profile_recipes(
    factory: &FactoryDocument,
    store: &PrototypeStore,
    ports: &FluidPortRegistry,
) -> Result<(), ExtractError> {
    ports
        .check_profile(Some(store))
        .map_err(ExtractError::Mechanic)?;
    metatorio_runtime::validate::check_profile_factory(store, factory)
        .map_err(|error| ExtractError::Mechanic(error.to_string()))
}

/// Return the solved production rows before physical partitioning. This
/// is also useful when the router cannot make a complete blueprint.
pub fn production_plan(
    factory: &FactoryDocument,
    status: &SolveStatus,
    store: &PrototypeStore,
    proto_meta: &FluidPortRegistry,
    game: &GameState,
    options: &crate::LayoutOptions,
) -> Result<FactoryPlan, ExtractError> {
    check_profile_recipes(factory, store, proto_meta)?;
    let mut plan = unsplit_plan(factory, status, store, proto_meta, game, options)?.plan;
    plan.record_heating(game, store, None);
    let loads = SolvedLoads::new(factory, status, Context::new(store, game));
    if let Err(reason) = plan.check_loads(&loads, &[]) {
        plan.unverified_production.push(reason);
    }
    Ok(plan)
}

pub(crate) struct Extracted {
    pub plan: FactoryPlan,
    /// Products with a proven internal outlet for stochastic excursions.
    pub standby: BTreeMap<String, usize>,
    pub raw: Vec<BranchSpec>,
    pub curves: Vec<Option<capacity::Curve>>,
    pub exposures: std::sync::Arc<[Option<capacity::Exposure>]>,
}

/// Preserve unsplit rows until the physical search chooses its own
/// grouping, order and material connections.
pub(crate) fn unsplit_plan(
    factory: &FactoryDocument,
    status: &SolveStatus,
    store: &PrototypeStore,
    proto_meta: &FluidPortRegistry,
    game: &GameState,
    options: &crate::LayoutOptions,
) -> Result<Extracted, ExtractError> {
    let belt_speed = options.effective_belt_spec().items_per_sec;
    let SolveStatus::Solved {
        mechanics,
        flows: balances,
        ..
    } = status
    else {
        return Err(ExtractError::NotSolved(format!("{status:?}")));
    };

    if !belt_speed.is_finite() || belt_speed <= 0.0 {
        return Err(ExtractError::InvalidBeltSpeed);
    }
    let ctx = Context::new(store, game);
    let PhysicalRows {
        rows: active,
        inferred_fuels,
    } = physical_rows(factory, mechanics, balances, &ctx, proto_meta)?;

    let mut temperatures = temperatures::Temperatures::default();
    let mut raw_branches: Vec<BranchSpec> = Vec::new();
    let mut curves = BTreeMap::new();
    let mut exposures = BTreeMap::new();
    // Only borrow a loadout that is already used by a solved column.
    let nearby = active.iter().find_map(|row| match row.mechanic {
        Mechanic::Recipe(r) => r
            .module_config
            .placed_beacons(store, &r.machine.id)
            .next()
            .cloned(),
        _ => None,
    });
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
                        let key = item_key(id);
                        if total_rate < 0.0 {
                            if let Some((_, ex)) = item_inputs.iter_mut().find(|(k, _)| k == &key) {
                                *ex += -total_rate;
                            } else {
                                item_inputs.push((key, -total_rate));
                            }
                        } else if let Some((_, ex)) =
                            item_outputs.iter_mut().find(|(k, _)| k == &key)
                        {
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
                let footprint = if is_direct_drop {
                    (raw_fp.1, raw_fp.0)
                } else {
                    raw_fp
                };
                let machine_count = (sol.amount - 1e-9).ceil().max(1.0) as usize;
                let machine_modules: Vec<(String, String)> = rm
                    .module_config
                    .placed_modules(store, &rm.machine.id)
                    .iter()
                    .map(|m| (m.id.clone(), m.quality.clone()))
                    .collect();

                let mut towers = rm.module_config.placed_beacons(store, &rm.machine.id);
                let local = towers.next();
                let beacon = if let Some(bc) = local {
                    let unsupported = || ExtractError::UnsupportedBeacon(rm.recipe.id.clone());
                    if towers.next().is_some() {
                        return Err(unsupported());
                    }
                    let recipe = store
                        .get(metatorio_data::store::PrototypeGroup::Recipe, &rm.recipe.id)
                        .and_then(|r| r.component::<metatorio_data::RecipeComponent>());
                    let geometry = BeaconRow::for_recipe(store, &rm.machine.id, &bc.beacon, recipe)
                        .for_config(bc.count, bc.share)
                        .ok_or_else(unsupported)?;
                    let slots = effective_beacon_module_slots(store, &bc.beacon);
                    let mut modules_per_beacon = Vec::new();
                    for (module, count) in &bc.modules {
                        let per_tower = count / bc.count;
                        if count % bc.count != 0 || per_tower > slots - modules_per_beacon.len() {
                            return Err(unsupported());
                        }
                        modules_per_beacon.extend(std::iter::repeat_n(
                            (module.id.clone(), module.quality.clone()),
                            per_tower,
                        ));
                    }
                    Some(BranchBeaconSpec {
                        beacon: bc.beacon.id.clone(),
                        quality: bc.beacon.quality.clone(),
                        count_per_machine: bc.count,
                        share: bc.share,
                        geometry: Some(geometry),
                        modules_per_beacon,
                    })
                } else {
                    None
                };

                if !options.search.fixed_beacons
                    && let Some(field) = local.or(nearby.as_ref())
                    && let Some(mut profile) = capacity::Exposure::new(rm, &flows, &ctx, field)
                {
                    if let Some(max) =
                        proto_meta.receiver_limit_for(&rm.machine.id, &field.beacon.id)
                    {
                        profile.limit_receivers(max);
                    }
                    // With one receiver and a single transmitter there is
                    // no smaller powered footprint to trade a machine for.
                    // Keep the sparse cover's full placement budget.
                    if beacon.is_some() && (field.count > 1 || machine_count > 1) {
                        curves.insert(raw_branches.len(), profile.curve());
                    }
                    exposures.insert(raw_branches.len(), profile);
                }
                item_inputs.sort_by(|a, b| b.1.total_cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
                raw_branches.push(BranchSpec {
                    index: raw_branches.len(),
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
                    furnace_modes: vec![],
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
                    index: raw_branches.len(),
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
                    furnace_modes: vec![],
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
                // - Outputs (ore/fruit/water) -> implicit external inputs
                // - Inputs (mining fluid catalyst like sulfuric-acid, seeds for agricultural towers) ->
                //   external demand exports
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

    raw_branches.sort_by(|a, b| a.recipe.cmp(&b.recipe).then(a.machine.cmp(&b.machine)));
    let mut raw_sup: BTreeMap<String, f64> = BTreeMap::new();
    let mut raw_dem: BTreeMap<String, f64> = BTreeMap::new();
    for b in &raw_branches {
        for (k, r) in &b.item_outputs {
            *raw_sup.entry(k.clone()).or_default() += *r;
        }
        for (k, r) in &b.item_inputs {
            *raw_dem.entry(k.clone()).or_default() += *r;
        }
    }
    let ext_names: Vec<String> = raw_dem
        .iter()
        .filter(|(k, d)| **d > raw_sup.get(*k).copied().unwrap_or(0.0) + 1e-6)
        .map(|(k, _)| k.clone())
        .collect();
    let mut units = raw_branches.clone();
    renewal::reserve(&mut units, &raw_dem, proto_meta);
    let variable = recycling::variable_products(&units, proto_meta);
    if !factory.strict_sink {
        recycling::reserve(&mut units, &variable, &ext_names, belt_speed);
    }

    // Aggregate external inputs and final target outputs before optimizing branch order.
    let mut item_supply: BTreeMap<String, f64> = BTreeMap::new();
    let mut item_demand: BTreeMap<String, f64> = BTreeMap::new();
    let mut fluid_supply: BTreeMap<String, f64> = BTreeMap::new();
    let mut fluid_demand: BTreeMap<String, f64> = BTreeMap::new();

    for b in &units {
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
                &item_key(id),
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
        } else {
            *item_demand.entry(key.clone()).or_default() += amount;
            *target_items_map.entry(key.clone()).or_default() += amount;
        }
    }

    let mut external_items_map: BTreeMap<String, f64> = BTreeMap::new();
    let mut overflow_items_map: BTreeMap<String, f64> = BTreeMap::new();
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
    }

    let mut external_fluids_map: BTreeMap<String, f64> = BTreeMap::new();
    let mut overflow_fluids_map: BTreeMap<String, f64> = BTreeMap::new();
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
    }

    let fluid_temperatures = temperatures.finish(factory, balances, &external_fluids_map)?;
    let best_order = recycling::upstream_first(&units, (0..units.len()).collect());
    // Carry the solved-row identity through both sorts. Two identical
    // recipes may have different modules, quality or productivity.
    let exposures = best_order
        .iter()
        .map(|&i| exposures.remove(&units[i].index))
        .collect();
    let curves = best_order
        .iter()
        .map(|&i| curves.remove(&units[i].index))
        .collect();
    let branches: Vec<BranchSpec> = best_order
        .into_iter()
        .enumerate()
        .map(|(new_idx, orig_idx)| {
            let mut b = units[orig_idx].clone();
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
    let mut cold_start_loops =
        detect_cold_start_loops(&branches, &external_items_map, &external_fluids_map);
    for component in &mut cold_start_loops {
        cold_start::plan_seeds(component, &branches, store);
    }

    let plan = FactoryPlan {
        name: factory.name.clone(),
        profile_id: store.profile_id(),
        unverified_production: vec![],
        branches,
        transfer_inventories: BTreeMap::new(),
        fluid_temperatures,
        external_items: external_items_map.into_iter().collect(),
        inferred_fuels,
        external_fluids: external_fluids_map.into_iter().collect(),
        target_outputs,
        overflow_items: overflow_items_map.into_iter().collect(),
        overflow_fluids: overflow_fluids_map.into_iter().collect(),
        terrain_demand_items: terrain_demand_items_map.into_iter().collect(),
        terrain_demand_fluids: terrain_demand_fluids_map.into_iter().collect(),
        converted_terrain_mechanics: converted_terrain,
        cold_start_loops,
    };
    let mut standby = BTreeMap::new();
    if factory.strict_sink && plan.cold_start_loops.is_empty() && !plan.item_cycles().is_empty() {
        for b in &plan.branches {
            if !b.is_direct_drop || b.item_outputs.len() < 2 {
                continue;
            }
            for (k, _) in &b.item_outputs {
                if plan.target_outputs.iter().chain(&plan.external_items).chain(&plan.terrain_demand_items).any(|(key,_)|key==k)
                || plan.branches.iter().any(|other|other.is_direct_drop&&matches!((other.item_inputs.as_slice(),other.item_outputs.as_slice()), ([(x,r)],[(y,q)]) if x==k&&x==y&&r>q)){
                    continue;
                }
                if proto_meta.can_reclaim(b, k, |name| {
                    game.recipe_productivity.get(name).copied().unwrap_or(0.)
                }) {
                    standby.entry(k.clone()).or_insert(b.index);
                }
            }
        }
    }
    Ok(Extracted {
        plan,
        standby,
        raw: raw_branches,
        curves,
        exposures,
    })
}

impl FactoryPlan {
    pub(crate) fn check_loads(
        &self,
        loads: &SolvedLoads<'_>,
        changes: &[EquipmentDelta],
    ) -> Result<(), String> {
        let mut rates = None;
        loads.check(changes, |flow| {
            let rates = rates.get_or_insert_with(|| {
                let mut inputs = BTreeMap::new();
                for (kind, ports) in [
                    ("item", &self.external_items),
                    ("fluid", &self.external_fluids),
                ] {
                    for (name, rate) in ports {
                        inputs.insert((kind, name.as_str()), (*rate, 0.));
                    }
                }
                // Off-site outputs enter through the same physical ports,
                // but are already counted in the LP's activity columns.
                for (key, rate) in self
                    .converted_terrain_mechanics
                    .iter()
                    .flat_map(|m| &m.converted_outputs)
                {
                    if let Some(parts) = key.split_once(':') {
                        inputs.entry(parts).or_default().1 += rate;
                    }
                }
                inputs
            });
            let pair = match flow {
                DualVar::Item(id) => rates.get(&("item", item_key(id).as_str())).copied(),
                DualVar::Fluid { name, .. } => rates.get(&("fluid", name.as_str())).copied(),
                _ => return None,
            };
            Some(pair.map_or(0., |(inlet, produced)| inlet - produced))
        })
    }

    /// Only the selected blueprint knows the actual logistics and beacon
    /// inventory. An unplaced plan can already identify heated receivers.
    pub(crate) fn record_heating(
        &mut self,
        game: &GameState,
        store: &PrototypeStore,
        blueprint: Option<&crate::Blueprint>,
    ) {
        if !game.entities_require_heating {
            return;
        }
        let heated = |name: &str| {
            store
                .entity(name)
                .and_then(|p| p.component::<metatorio_data::EntityComponent>())
                .is_some_and(|e| e.heating_energy().amount > 0.)
        };
        let needed = if let Some(bp) = blueprint {
            bp.entities.iter().any(|e| heated(&e.name))
        } else {
            self.branches.iter().any(|b| {
                heated(&b.machine) || b.beacon.as_ref().is_some_and(|bc| heated(&bc.beacon))
            })
        };
        if needed {
            self.unverified_production
                .push("当前表面的设备需要防冻供暖，蓝图未布置或验证供暖热网。".into());
        }
    }

    /// Strongly connected groups of physical item flows. Unlike cold-start
    /// loops, a return belt is still necessary if another producer can prime
    /// the cycle. Pipe networks have no inherent direction. Indices refer to
    /// unsplit branches and keep all quality and fuel alternatives distinct.
    pub fn item_cycles(&self) -> Vec<Vec<usize>> {
        let mut consumers = BTreeMap::<&str, Vec<usize>>::new();
        for (i, b) in self.branches.iter().enumerate() {
            for (key, _) in &b.item_inputs {
                consumers.entry(key).or_default().push(i);
            }
        }
        let adj: Vec<Vec<usize>> = self
            .branches
            .iter()
            .map(|b| {
                b.item_outputs
                    .iter()
                    .flat_map(|(key, _)| consumers.get(key.as_str()).into_iter().flatten().copied())
                    .collect()
            })
            .collect();
        let mut cycles = components(&adj);
        cycles.retain(|c| c.len() > 1 || adj[c[0]].contains(&c[0]));
        for c in &mut cycles {
            c.sort_unstable();
        }
        cycles.sort_by_key(|c| (std::cmp::Reverse(c.len()), c[0]));
        cycles
    }
}

fn components(adj: &[Vec<usize>]) -> Vec<Vec<usize>> {
    let n = adj.len();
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
        adj,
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

    t.sccs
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
        let idx = *recipe_idx
            .entry((&b.recipe, &b.recipe_quality, &b.machine, &b.machine_quality))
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
            let shares_item = rec_out_items[u]
                .iter()
                .any(|it| rec_in_items[v].contains(it));
            let shares_fluid = rec_out_fluids[u]
                .iter()
                .any(|fl| rec_in_fluids[v].contains(fl));
            if shares_item || shares_fluid {
                if u == v {
                    self_loop[u] = true;
                } else {
                    adj[u].push(v);
                }
            }
        }
    }

    let mut loops = Vec::new();
    for mut comp in components(&adj) {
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

pub(crate) struct PhysicalRows<'a> {
    pub rows: Vec<fuel::ActiveRow<'a>>,
    pub inferred_fuels: Vec<(String, f64)>,
}

// Empty and normal serialize as the default. Any other grade is a
// concrete request in the blueprint, including one formerly supplied
// by a mod. A dangling quality progression link is insufficient.
pub(crate) fn check_quality(store: &PrototypeStore, grade: &str) -> Result<(), String> {
    if !grade.is_empty()
        && grade != NORMAL_QUALITY
        && store
            .get(metatorio_data::store::PrototypeGroup::Quality, grade)
            .is_none()
    {
        return Err(format!("当前游戏数据中找不到蓝图所需的品质 {grade}"));
    }
    Ok(())
}

// A legacy row can retain references to a missing mod. Expansion omits
// those effects, but the game cannot fulfill a blueprint request by that ID.
pub(crate) fn check_module_requests<'a>(
    store: &PrototypeStore,
    beacon: Option<(&str, &str)>,
    modules: impl Iterator<Item = (&'a str, &'a str)>,
) -> Result<(), String> {
    if let Some((name, grade)) = beacon {
        check_quality(store, grade)?;
        if store
            .entity(name)
            .and_then(|r| r.component::<metatorio_data::BeaconComponent>())
            .is_none()
        {
            return Err(format!("当前游戏数据中找不到蓝图所需的插件塔 {name}"));
        }
    }
    for (name, grade) in modules {
        check_quality(store, grade)?;
        if store
            .item(name)
            .and_then(|r| r.component::<metatorio_data::ModuleComponent>())
            .is_none()
        {
            return Err(format!("当前游戏数据中找不到蓝图所需的插件 {name}"));
        }
    }
    Ok(())
}

/// Reconstruct gross recipe ports and allocate actual item fuel before
/// choosing an engine. Net LP flows alone erase catalyst circulation.
pub(crate) fn physical_rows<'a>(
    factory: &'a FactoryDocument,
    mechanics: &'a [metatorio_runtime::solve::MechanicSolution],
    balances: &[metatorio_runtime::solve::FlowBalance],
    ctx: &Context<'_>,
    ports: &FluidPortRegistry,
) -> Result<PhysicalRows<'a>, ExtractError> {
    let replay = mechanics.iter().any(|row| row.fuel_draws.is_some());
    let mut entry_by_id = BTreeMap::new();
    for entry in factory.mechanics.iter().filter(|e| e.enabled) {
        if entry_by_id.insert(entry.id, &entry.mechanic).is_some() && replay {
            return Err(ExtractError::Fuel(format!(
                "已启用的机制 #{} 重复，无法回放燃料分配",
                entry.id.0
            )));
        }
    }

    // Expand only solved, active rows once. The solver's fuel conversion columns
    // are virtual, so restore the actual solid inputs and spent items here.
    let mut active = Vec::new();
    let mut solved = BTreeSet::new();
    for sol in mechanics {
        // A tiny number of high-energy items may still supply significant
        // watts. Preserve both ends of a solved fuel allocation.
        let keep = replay
            && sol.amount > 0.
            && (sol.fuel_draws.is_some()
                || matches!(entry_by_id.get(&sol.mechanic), Some(Mechanic::ItemFuel(_))));
        if sol.is_virtual || (!keep && sol.amount.abs() <= 1e-9) {
            if sol.fuel_draws.as_ref().is_some_and(|v| !v.is_empty()) {
                return Err(ExtractError::Fuel(format!(
                    "机制 #{} 没有实际用量，不能分配燃料",
                    sol.mechanic.0
                )));
            }
            continue;
        }
        if replay && !solved.insert(sol.mechanic) {
            return Err(ExtractError::Fuel(format!(
                "已求解的机制 #{} 重复，无法回放燃料分配",
                sol.mechanic.0
            )));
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
        if let Mechanic::Recipe(rm) = mechanic {
            let config = &rm.module_config;
            let store = ctx.prototype;
            check_quality(store, &rm.machine.quality).map_err(ExtractError::Mechanic)?;
            check_quality(store, &rm.recipe.quality).map_err(ExtractError::Mechanic)?;
            check_module_requests(
                store,
                None,
                config
                    .placed_modules(store, &rm.machine.id)
                    .iter()
                    .map(|m| (m.id.as_str(), m.quality.as_str())),
            )
            .map_err(ExtractError::Mechanic)?;
            for tower in config.placed_beacons(store, &rm.machine.id) {
                check_module_requests(
                    store,
                    Some((&tower.beacon.id, &tower.beacon.quality)),
                    tower
                        .modules
                        .iter()
                        .filter(|(_, n)| *n > 0)
                        .map(|(m, _)| (m.id.as_str(), m.quality.as_str())),
                )
                .map_err(ExtractError::Mechanic)?;
            }
            fuel::check_recipe(rm, ctx)?;
            ports
                .check_energy(rm, ctx.prototype)
                .map_err(ExtractError::Fuel)?;
        }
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
    fuel::restore_fluid_inputs(&mut active, ports, ctx)?;
    let inferred_fuels = fuel::assign(&mut active, factory, balances, ctx)?;
    Ok(PhysicalRows {
        rows: active,
        inferred_fuels,
    })
}
