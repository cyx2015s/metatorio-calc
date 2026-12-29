//! Recover physical inputs, products, catalysts and external flows
//! from the solved frame. Counts and allocations stay independent
//! of any particular placement or routing strategy.
mod absorption;
pub use absorption::Absorption;
pub(crate) mod capacity;
pub(crate) mod cold_start;
pub(crate) mod fuel;
pub(crate) mod handoff;
mod recycling;
pub(crate) use recycling::RECOVERY_RESERVE;
pub use recycling::RecoveryInput;
pub(crate) mod renewal;
pub(crate) mod temperatures;

use std::collections::{BTreeMap, BTreeSet};

#[cfg(test)]
use metatorio_core::GameState;
use metatorio_core::{Context, DualVar, IdWithQuality, ModuleConfig, NORMAL_QUALITY, Temperature};
use metatorio_data::store::PrototypeStore;
use metatorio_runtime::analysis::{EquipmentDelta, SolvedLoads};
use metatorio_runtime::beacon_strategy::{
    BeaconRow, ResolvedBeaconGeometry, effective_beacon_module_slots,
};
use metatorio_runtime::solve::FactoryFrame;
#[cfg(test)]
use metatorio_runtime::solve::SolveStatus;
use serde::{Deserialize, Serialize};

use crate::{ProductionDemand, fluid_ports::FluidPortRegistry};

/// One independent input stream on a furnace with automatic recipe selection.
/// Rates are for the whole physical bank. Each mode has a separate LP origin.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FurnaceMode {
    /// Solver identity, independent of the sort order during packing.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub activity: Option<metatorio_runtime::MechanicId>,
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
    /// The physical slice retains its solved source through cuts, sorting
    /// and retuning. Shared furnaces have one source per mode instead.
    /// Older, standalone layout fixtures may have no attributed origin.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub activity: Option<metatorio_runtime::MechanicId>,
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
    pub fluid_temperatures: BTreeMap<String, [Temperature; 2]>,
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
    /// Scheduled deliveries from this block to off-site production or a
    /// disposal contract. Excludes trades entirely outside the block.
    pub terrain_demand_items: Vec<(String, f64)>,
    pub terrain_demand_fluids: Vec<(String, f64)>,
    /// Unplaced activities required beyond this block. Their signed ports
    /// retain the original identities, including non-transported obligations.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub offsite: Vec<crate::BlueprintActivity>,
    /// Independently placed equipment with its solved activity and load.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub installations: Vec<crate::BlueprintActivity>,
    /// Connected fluid boxes of independent equipment. Distinct circuits
    /// can carry the same fluid at different temperatures.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub circuits: Vec<crate::FluidCircuit>,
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

/// Inverse of item_key inside the compact router, after handoff::check_names.
/// Never apply this to a fluid name or to an arbitrary prototype identifier.
pub(crate) fn item_parts(key: &str) -> (&str, &str) {
    key.split_once('@').unwrap_or((key, NORMAL_QUALITY))
}

// Keep the LP and every port on the same scale. For a non-divisible
// machine count use integer-sized groups where the largest still fits
// its belts. Equal fractional cuts can otherwise round up every column.
pub(crate) fn scaled_branch(b: &BranchSpec, share: f64, machine_count: usize) -> BranchSpec {
    let mut part = b.clone();
    part.machine_count = machine_count;
    part.exact_machines *= share;
    for mode in &mut part.furnace_modes {
        mode.exact_machines *= share;
        mode.input.1 *= share;
        for (_, rate) in &mut mode.outputs {
            *rate *= share;
        }
    }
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

/// Check the frame before choosing a layout engine. A sparse solution
/// omits idle rows, and a failed packing strategy can trigger a fallback.
pub(crate) fn check_profile_recipes(
    factory: &FactoryFrame,
    store: &PrototypeStore,
    ports: &FluidPortRegistry,
) -> Result<(), ExtractError> {
    ports
        .check_profile(Some(store))
        .map_err(ExtractError::Mechanic)?;
    metatorio_runtime::validate::check_profile_factory(store, factory)
        .map_err(|error| ExtractError::Mechanic(error.to_string()))
}

/// Hand-written status fixtures do not carry trade and transfer witnesses.
#[cfg(test)]
pub(crate) fn production_plan(
    factory: &FactoryFrame,
    status: &SolveStatus,
    store: &PrototypeStore,
    proto_meta: &FluidPortRegistry,
    game: &GameState,
    options: &crate::LayoutOptions,
) -> Result<FactoryPlan, ExtractError> {
    ProductionDemand::extract(factory, status, store, proto_meta, game)?.production_plan(options)
}

impl ProductionDemand<'_> {
    /// Recover the physical rows once, keeping the same witnesses and
    /// boundaries if layout search is requested afterwards.
    pub fn production_plan(
        &self,
        options: &crate::LayoutOptions,
    ) -> Result<FactoryPlan, ExtractError> {
        let material = self.activities().any(|row| row.mechanic.recipe.is_some());
        let selected =
            self.automatic_fluid_fuels(|row| !material || row.mechanic.recipe.is_some())?;
        let demand = selected.as_ref().unwrap_or(self);
        let mut plan = if material {
            demand.material_plan(options)?
        } else {
            demand.equipment_plan(demand.registry.output_container())?
        };
        plan.record_utilities(demand, None);
        let loads = SolvedLoads::new(demand.factory, demand.status, demand.context());
        if let Err(reason) = plan.check_loads(demand, &loads, &[]) {
            plan.unverified_production.push(reason);
        }
        Ok(plan)
    }
}

pub(crate) struct Extracted {
    pub plan: FactoryPlan,
    /// Products with a proven internal outlet for stochastic excursions.
    pub standby: BTreeMap<String, usize>,
    pub curves: Vec<Option<capacity::Curve>>,
    pub exposures: std::sync::Arc<[Option<capacity::Exposure>]>,
}

#[cfg(test)]
pub(crate) fn unsplit_plan(
    factory: &FactoryFrame,
    status: &SolveStatus,
    store: &PrototypeStore,
    proto_meta: &FluidPortRegistry,
    game: &GameState,
    options: &crate::LayoutOptions,
) -> Result<Extracted, ExtractError> {
    let demand = ProductionDemand::extract(factory, status, store, proto_meta, game)?;
    material_plan(&demand, options)
}

/// Reference count for the dense router before any spare capacity.
/// Use the same tolerance when reporting added machines.
pub(crate) fn material_minimum(duty: f64) -> usize {
    (duty - 1e-9).ceil().max(1.) as usize
}

/// One homogeneous physical loadout for an unchanged receiver. Multiple
/// heterogeneous towers need a different realization certificate.
pub(crate) fn recipe_beacon<'a>(
    recipe: &IdWithQuality,
    machine: &IdWithQuality,
    modules: &'a ModuleConfig,
    store: &PrototypeStore,
) -> Result<Option<(&'a metatorio_core::BeaconConfig, BranchBeaconSpec)>, ExtractError> {
    let mut towers = modules.placed_beacons(store, &machine.id);
    let Some(bc) = towers.next() else {
        return Ok(None);
    };
    let unsupported = || ExtractError::UnsupportedBeacon(recipe.id.clone());
    if towers.next().is_some() {
        return Err(unsupported());
    }
    let record = store
        .get(metatorio_data::store::PrototypeGroup::Recipe, &recipe.id)
        .and_then(|r| r.component::<metatorio_data::RecipeComponent>());
    let geometry = BeaconRow::for_recipe(store, &machine.id, &bc.beacon, record)
        .ok_or_else(|| {
            ExtractError::Mechanic(format!(
                "无法确认设备「{}」与信标「{}」的布置尺寸，请检查原型占地与信标范围",
                machine.id, bc.beacon.id
            ))
        })?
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
    Ok(Some((
        bc,
        BranchBeaconSpec {
            beacon: bc.beacon.id.clone(),
            quality: bc.beacon.quality.clone(),
            count_per_machine: bc.count,
            share: bc.share,
            geometry: Some(geometry),
            modules_per_beacon,
        },
    )))
}

/// Preserve unsplit rows until the physical search chooses its own
/// grouping, order and material connections.
pub(crate) fn material_plan(
    demand: &ProductionDemand<'_>,
    options: &crate::LayoutOptions,
) -> Result<Extracted, ExtractError> {
    let factory = demand.factory;
    let store = demand.store;
    let proto_meta = demand.registry;
    let game = demand.game;
    handoff::check_names(demand)?;
    let belt_speed = options.effective_belt_spec().items_per_sec;
    if !belt_speed.is_finite() || belt_speed <= 0.0 {
        return Err(ExtractError::InvalidBeltSpeed);
    }
    let ctx = demand.context();
    let mut units: Vec<BranchSpec> = Vec::new();
    let mut curves = BTreeMap::new();
    let mut exposures = BTreeMap::new();
    // Only borrow a loadout that is already used by a solved column.
    let nearby = demand.activities().find_map(|row| {
        let fields = row.mechanic;
        fields.recipe?;
        fields
            .modules?
            .placed_beacons(store, &fields.machine?.id)
            .next()
    });
    let mut offsite = Vec::new();
    let mut onsite = Vec::new();
    for row in demand.activities() {
        let sol = row.sol;
        let Some(recipe) = row.mechanic.recipe else {
            offsite.push(crate::BlueprintActivity::from_row(row, demand)?);
            continue;
        };
        let (Some(machine), Some(modules)) = (row.mechanic.machine, row.mechanic.modules) else {
            return Err(ExtractError::Mechanic(format!(
                "机制 #{} 缺少生产设备或插件配置",
                sol.mechanic.0
            )));
        };
        if sol.amount >= usize::MAX as f64 {
            return Err(ExtractError::Mechanic(format!(
                "机制 #{} 的机器数超出可表示范围",
                sol.mechanic.0
            )));
        }
        // The material router indexes pipes by name and direction. Its
        // limits must not reject the demand for a different planner.
        row.require_single_fluid_fuel()?;
        for (flow, rate) in &row.flows.fuel {
            if *rate < 0.
                && let DualVar::Fluid { name, .. } = flow
            {
                proto_meta
                    .check_energy(&machine.id, &recipe.id, name, store)
                    .map_err(ExtractError::Fuel)?;
            }
        }
        onsite.push(sol.mechanic);
        let mut item_inputs = Vec::new();
        let mut item_outputs = Vec::new();
        let mut fluid_inputs = Vec::new();
        let mut fluid_outputs = Vec::new();

        for (dual, total_rate) in row.ports() {
            match dual {
                DualVar::Item(id) => {
                    let key = item_key(id);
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
                DualVar::Fluid { name, .. } => {
                    if total_rate < 0.0 {
                        fluid_inputs.push((name.clone(), -total_rate));
                    } else {
                        fluid_outputs.push((name.clone(), total_rate));
                    }
                }
                DualVar::FluidFuel { .. } | DualVar::FluidHeat { .. } if total_rate < 0. => {
                    return Err(ExtractError::Fuel(format!(
                        "机制 #{} 的实际流体燃料或温度尚未确定，无法布置物料入口。",
                        sol.mechanic.0
                    )));
                }
                _ => {}
            }
        }

        proto_meta
            .check_recipe_storages(&recipe.id, &fluid_inputs, &fluid_outputs)
            .map_err(ExtractError::Mechanic)?;
        let is_direct_drop = crate::catalog::is_direct_drop_machine(store, &machine.id);
        let can_mirror = crate::catalog::can_mirror_machine(store, &machine.id);
        let raw_fp =
            crate::catalog::entity_footprint_from_store(store, &machine.id).ok_or_else(|| {
                ExtractError::Mechanic(format!(
                    "设备「{}」缺少有效占地或尺寸超出布局范围",
                    machine.id
                ))
            })?;
        // Direct-drop devices face east. Their north-oriented footprint rotates with them.
        let footprint = if is_direct_drop {
            (raw_fp.1, raw_fp.0)
        } else {
            raw_fp
        };
        let machine_count = material_minimum(sol.amount);
        let machine_modules: Vec<(String, String)> = modules
            .placed_modules(store, &machine.id)
            .iter()
            .map(|m| (m.id.clone(), m.quality.clone()))
            .collect();

        let (local, beacon) = recipe_beacon(recipe, machine, modules, store)?.unzip();

        if !options.search.fixed_beacons
            && row.flows.fuel.is_empty()
            && let Some(field) = local.or(nearby)
            && let Some(mut profile) =
                capacity::Exposure::new(row.mechanic, &row.flows.working, &ctx, field)
        {
            if let Some(max) = proto_meta.receiver_limit_for(&machine.id, &field.beacon.id) {
                profile.limit_receivers(max);
            }
            // With one receiver and a single transmitter there is
            // no smaller powered footprint to trade a machine for.
            // Keep the sparse cover's full placement budget.
            if beacon.is_some() && (field.count > 1 || machine_count > 1) {
                curves.insert(units.len(), profile.curve());
            }
            exposures.insert(units.len(), profile);
        }
        item_inputs.sort_by(|a, b| b.1.total_cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
        units.push(BranchSpec {
            activity: Some(sol.mechanic),
            index: units.len(),
            recipe: recipe.id.clone(),
            recipe_quality: recipe.quality.clone(),
            machine: machine.id.clone(),
            machine_quality: machine.quality.clone(),
            exact_machines: sol.amount,
            machine_count,
            footprint,
            is_direct_drop,
            can_mirror,
            furnace_modes: vec![],
            machine_modules,
            beacon,
            item_inputs,
            item_outputs,
            catalyst_items: proto_meta.recipe_catalysts(&recipe.id).to_vec(),
            fluid_inputs,
            fluid_outputs,
        });
    }

    if units.is_empty() {
        return Err(ExtractError::NoPlaceableBranches);
    }

    let cut = demand.boundary(onsite)?;
    let routing = handoff::Routing::project(demand, &cut)?;
    let mut raw_dem: BTreeMap<String, f64> = BTreeMap::new();
    for b in &units {
        for (k, r) in &b.item_inputs {
            *raw_dem.entry(k.clone()).or_default() += *r;
        }
    }
    renewal::reserve(&mut units, &raw_dem, proto_meta);
    let variable = recycling::variable_products(&units, proto_meta);
    if !factory.strict_sink {
        let ext_names = routing.items.incoming.keys().cloned().collect::<Vec<_>>();
        recycling::reserve(&mut units, &variable, &ext_names, belt_speed);
    }

    let target_outputs = routing.targets;
    let external_items_map = routing.items.incoming;
    let terrain_demand_items_map = routing.items.outgoing;
    let mut overflow_items_map = routing.items.overflow;
    let external_fluids_map = routing.fluids.incoming;
    let terrain_demand_fluids_map = routing.fluids.outgoing;
    let overflow_fluids_map = routing.fluids.overflow;
    let fluid_temperatures = routing.temperatures;
    let mut target_items_map = terrain_demand_items_map.clone();
    for (k, rate) in &target_outputs {
        if !k.starts_with("fluid:") {
            *target_items_map.entry(k.clone()).or_default() += rate;
        }
    }
    let best_order = recycling::upstream_first(&units, (0..units.len()).collect());
    // Stable solve order breaks ties. Move each branch exactly once,
    // keeping its own curve and exposure even for repeated recipe names.
    let exposures = best_order.iter().map(|&i| exposures.remove(&i)).collect();
    let curves = best_order.iter().map(|&i| curves.remove(&i)).collect();
    let mut units: Vec<_> = units.into_iter().map(Some).collect();
    let branches: Vec<BranchSpec> = best_order
        .into_iter()
        .enumerate()
        .map(|(new_idx, orig_idx)| {
            let mut b = units[orig_idx].take().expect("order is a permutation");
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
        name: demand.label().to_owned(),
        profile_id: store.profile_id(),
        unverified_production: routing.notes,
        branches,
        transfer_inventories: BTreeMap::new(),
        fluid_temperatures,
        external_items: external_items_map.into_iter().collect(),
        inferred_fuels: demand.inferred_fuels.clone(),
        external_fluids: external_fluids_map.into_iter().collect(),
        target_outputs,
        overflow_items: overflow_items_map.into_iter().collect(),
        overflow_fluids: overflow_fluids_map.into_iter().collect(),
        terrain_demand_items: terrain_demand_items_map.into_iter().collect(),
        terrain_demand_fluids: terrain_demand_fluids_map.into_iter().collect(),
        offsite,
        installations: vec![],
        circuits: vec![],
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
        curves,
        exposures,
    })
}

impl FactoryPlan {
    pub(crate) fn check_loads(
        &self,
        demand: &ProductionDemand<'_>,
        loads: &SolvedLoads<'_>,
        changes: &[EquipmentDelta],
    ) -> Result<(), String> {
        let mut rates = None;
        loads.check(changes, |flow| {
            let key = |flow: &DualVar| match flow {
                DualVar::Item(id) => Some(("item", item_key(id))),
                DualVar::Fluid { name, .. } => Some(("fluid", name.clone())),
                _ => None,
            };
            let rates = rates.get_or_insert_with(|| {
                // Physical supply for the entire scope, before any credit
                // for a negative target (handled by SolvedLoads). A shipment
                // through the site cancels its corresponding obligation.
                let mut inputs = BTreeMap::<_, metatorio_solver::CompensatedSum>::new();
                for (flow, goal) in demand.goals() {
                    if goal > 0.
                        && let Some(k) = key(flow)
                    {
                        inputs.entry(k).or_default().add(goal);
                    }
                }
                for (k, rate) in &self.target_outputs {
                    let material = k
                        .strip_prefix("fluid:")
                        .map_or(("item", k.clone()), |name| ("fluid", name.to_owned()));
                    inputs.entry(material).or_default().add(-rate);
                }
                for (kind, incoming, outgoing) in [
                    ("item", &self.external_items, &self.terrain_demand_items),
                    ("fluid", &self.external_fluids, &self.terrain_demand_fluids),
                ] {
                    for (name, rate) in incoming {
                        inputs.entry((kind, name.clone())).or_default().add(*rate);
                    }
                    for (name, rate) in outgoing {
                        inputs.entry((kind, name.clone())).or_default().add(-rate);
                    }
                }
                // Independent installations (no outsourced logistics) carry
                // their gross inputs/outputs directly, without a recipe adapter.
                for port in self
                    .offsite
                    .iter()
                    .chain(&self.installations)
                    .flat_map(|m| &m.ports)
                {
                    if let Some(key) = key(&port.flow) {
                        inputs.entry(key).or_default().add(-port.rate);
                    }
                }
                inputs
            });
            Some(rates.get(&key(flow)?).map_or(0., |s| s.value().max(0.)))
        })
    }

    /// Only the selected blueprint knows the actual logistics and beacon
    /// inventory. An unplaced plan can already identify heated receivers.
    pub(crate) fn record_utilities(
        &mut self,
        demand: &ProductionDemand<'_>,
        blueprint: Option<&crate::Blueprint>,
    ) {
        if let Some((_, goal)) = demand
            .goals()
            .find(|(key, rate)| matches!(key, DualVar::Electricity) && *rate > 0.)
        {
            // A bill for purchased watts is not installed generating
            // capacity. An isolated generation site reports its own
            // delivery. A material-only site supplies no electricity.
            let mut watts = metatorio_solver::CompensatedSum::default();
            for p in self.installations.iter().flat_map(|a| &a.ports) {
                if p.flow == DualVar::Electricity {
                    watts.add(p.rate);
                }
            }
            let delivered = watts.value().max(0.);
            let gap = goal - delivered;
            if gap > goal * 1e-8 {
                self.unverified_production.push(format!(
                    "电力目标 {goal} W，此区净交付 {delivered:.3} W，另需场外发电或外供 {gap:.3} W。"
                ));
            }
        }
        if let Some(watts) = demand.unplaced_heat {
            self.unverified_production.push(format!(
                "求解与设备的流体热量相差 {watts:+} W。蓝图尚未实现虚拟降温及显热转移，须另行核对实际供液温度与热量去向。"
            ));
        }
        let store = demand.store;
        if !demand.game.entities_require_heating {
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
            }) || self
                .installations
                .iter()
                .flat_map(|a| &a.devices)
                .any(|d| heated(&d.entity.id))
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
    pub rows: Vec<crate::ProductionRow<'a>>,
    pub inferred_fuels: Vec<(String, f64)>,
    pub fuel_assignments: Vec<crate::FuelAssignment>,
    pub fluid_groups: Vec<crate::FluidFuelGroup>,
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

/// Reconstruct gross recipe ports before assigning physical fuel. At
/// this point even the abstract heat ports still match the LP exactly.
pub(crate) fn expanded_rows<'a>(
    factory: &'a FactoryFrame,
    mechanics: &'a [metatorio_runtime::solve::MechanicSolution],
    ctx: &Context<'_>,
) -> Result<Vec<crate::ProductionRow<'a>>, ExtractError> {
    // Resolve identities like the LP and its workload audit. Walk the
    // solution, not the lookup table, to preserve attribution order.
    let entry_by_id = factory
        .enabled_by_id()
        .map_err(|error| ExtractError::Fuel(error.to_string()))?;

    // The solution lists real rows. Restore material fuel inputs and
    // spent items without creating equipment for transfer edges.
    let mut active = Vec::new();
    let mut solved = BTreeSet::new();
    for sol in mechanics {
        // No positive duty threshold: a tiny fraction of a high-power
        // device or a high-energy fuel may carry a material obligation.
        if sol.amount == 0. {
            if sol.fuel_draws.as_ref().is_some_and(|v| !v.is_empty()) {
                return Err(ExtractError::Fuel(format!(
                    "机制 #{} 没有实际用量，不能分配燃料",
                    sol.mechanic.0
                )));
            }
            continue;
        }
        if !solved.insert(sol.mechanic) {
            return Err(ExtractError::Fuel(format!(
                "已求解的机制 #{} 重复，无法确定对应的物理负载",
                sol.mechanic.0
            )));
        }
        if !sol.amount.is_finite() || sol.amount < 0.0 {
            return Err(ExtractError::Mechanic(format!(
                "invalid machine quantity for {:?}",
                sol.mechanic
            )));
        }
        let mechanic = entry_by_id
            .get(&sol.mechanic)
            .ok_or_else(|| {
                ExtractError::Mechanic(format!("missing solved mechanic {:?}", sol.mechanic))
            })?
            .components();
        if let (Some(recipe), Some(machine), Some(config)) =
            (mechanic.recipe, mechanic.machine, mechanic.modules)
        {
            let store = ctx.prototype;
            check_quality(store, &machine.quality).map_err(ExtractError::Mechanic)?;
            check_quality(store, &recipe.quality).map_err(ExtractError::Mechanic)?;
            check_module_requests(
                store,
                None,
                config
                    .placed_modules(store, &machine.id)
                    .iter()
                    .map(|m| (m.id.as_str(), m.quality.as_str())),
            )
            .map_err(ExtractError::Mechanic)?;
            for tower in config.placed_beacons(store, &machine.id) {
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
            fuel::check_recipe(recipe, machine, mechanic.fuel.and_then(Option::as_ref), ctx)?;
        }
        let flows =
            metatorio_core::expand::physical_flows_components(mechanic, ctx).ok_or_else(|| {
                ExtractError::Mechanic(format!("机制 #{} 无法展开实际端口", sol.mechanic.0))
            })?;
        if flows
            .working
            .iter()
            .flat_map(|flow| flow.values())
            .chain(flows.fuel.iter().map(|(_, rate)| rate))
            .any(|r| !r.is_finite())
        {
            return Err(ExtractError::Mechanic(format!(
                "invalid expansion for {:?}",
                sol.mechanic
            )));
        }
        active.push(crate::ProductionRow {
            sol,
            mechanic,
            flows,
            remaining: sol.amount,
            supplemental: Default::default(),
        });
    }
    Ok(active)
}

pub(crate) fn physical_rows<'a>(
    mut active: Vec<crate::ProductionRow<'a>>,
    factory: &FactoryFrame,
    balances: &[metatorio_runtime::solve::FlowBalance],
    witness: Option<(
        &metatorio_runtime::boundary::FactoryBoundary,
        &[metatorio_runtime::solve::ResourceTransfer],
    )>,
    ctx: &Context<'_>,
) -> Result<PhysicalRows<'a>, ExtractError> {
    let mut fuel_assignments = Vec::new();
    let fluid_groups =
        fuel::restore_fluid_inputs(&mut active, witness, ctx, &mut fuel_assignments)?;
    let inferred_fuels = fuel::assign(&mut active, factory, balances, ctx, &mut fuel_assignments)?;
    Ok(PhysicalRows {
        rows: active,
        inferred_fuels,
        fuel_assignments,
        fluid_groups,
    })
}
