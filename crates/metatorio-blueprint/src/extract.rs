//! Extract bus-placeable recipe branches from a solved Metatorio `FactoryDocument`,
//! automatically converting terrain-dependent / non-bus mechanics into implicit
//! external bus inputs, splitting high-throughput branches across multiple belts,
//! and optimizing arbitrary branch ordering via per-segment cut-width minimization.

use std::collections::{BTreeMap, BTreeSet};

use metatorio_core::{Context, DualVar, GameState, IdWithQuality, Mechanic, NORMAL_QUALITY};
use metatorio_data::EntityComponent;
use metatorio_data::store::PrototypeStore;
use metatorio_runtime::document::FactoryDocument;
use metatorio_runtime::solve::SolveStatus;
use serde::{Deserialize, Serialize};

use crate::bus_opt::{BusOptimizationReport, build_optimized_bus_tracks, optimize_branch_order};
use crate::fluid_ports::FluidPortRegistry;

/// A single crafting branch to be placed on one side of the Main Bus.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BranchSpec {
    pub index: usize,
    pub recipe: String,
    pub recipe_quality: String,
    pub machine: String,
    pub machine_quality: String,
    /// Exact LP solved continuous machine count.
    pub exact_machines: f64,
    /// Integer machine count placed in the blueprint (`ceil(exact_machines)`).
    pub machine_count: usize,
    /// Machine footprint in tiles `(width, height)` from `PrototypeStore`.
    pub footprint: (i32, i32),
    /// True for direct-drop furnaces like `recycler` (no `recipe` field in BP, no output inserter).
    #[serde(default)]
    pub is_direct_drop: bool,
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

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BranchBeaconSpec {
    pub beacon: String,
    pub quality: String,
    pub count_per_machine: usize,
    /// Modules per beacon (flattened to `<= beacon_slots`): `(module_name, quality)`.
    pub modules_per_beacon: Vec<(String, String)>,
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
    /// External item inputs fed into the West end of the Main Bus.
    pub external_items: Vec<(String, f64)>,
    /// External fluid inputs fed into the West end of the Fluid Bus.
    pub external_fluids: Vec<(String, f64)>,
    /// Target final outputs exported at the East end of the Main Bus.
    pub target_outputs: Vec<(String, f64)>,
    /// Non-strict-sink overflow solid items exported at the East end of the Main Bus.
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
}

#[derive(Debug)]
pub enum ExtractError {
    NotSolved(String),
    NoPlaceableBranches,
}

impl std::fmt::Display for ExtractError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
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

/// Read integer tile footprint `(width, height)` for an entity from `PrototypeStore`.
pub fn entity_tile_footprint(store: &PrototypeStore, name: &str) -> (i32, i32) {
    if let Some(record) = store.entity(name)
        && let Some(entity) = record.component::<EntityComponent>()
        && let Some(cb) = &entity.collision_box
    {
        let w = (cb.1.0 - cb.0.0).ceil().max(1.0) as i32;
        let h = (cb.1.1 - cb.0.1).ceil().max(1.0) as i32;
        return (w, h);
    }
    match name {
        "oil-refinery" | "foundry" | "cryogenic-plant" => (5, 5),
        "electromagnetic-plant" | "big-mining-drill" => (4, 4),
        "stone-furnace" | "steel-furnace" | "substation" => (2, 2),
        _ => (3, 3),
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

/// Split any branch whose single-belt item input or total item output exceeds `belt_speed`
/// into `k` parallel sub-branches so every sub-branch fits within 1 belt of throughput.
fn split_high_throughput_branches(
    branches: Vec<BranchSpec>,
    proto_meta: &FluidPortRegistry,
    belt_speed: f64,
) -> Vec<BranchSpec> {
    const Z_SIGMA: f64 = 3.0; // 99.87% non-stall quantile
    const WINDOW_SEC: f64 = 2.0; // 2-second belt smoothing window
    let mut out = Vec::new();
    for b in branches {
        let max_in = b
            .item_inputs
            .iter()
            .map(|(_, r)| *r)
            .fold(0.0f64, f64::max);
        let sum_out: f64 = b.item_outputs.iter().map(|(_, r)| *r).sum();
        let in_splits = (max_in / belt_speed).ceil() as usize;

        // Exact mu + z * sigma <= belt_speed check using prototype per-craft variance!
        let mut out_splits = (sum_out / belt_speed).ceil().max(1.0) as usize;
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
                if sub_mean + Z_SIGMA * sub_sigma <= belt_speed {
                    break;
                }
                out_splits += 1;
            }
        }

        let splits = in_splits
            .max(out_splits)
            .max(1)
            .min(b.machine_count.max(1));
        if splits <= 1 {
            out.push(b);
            continue;
        }
        let base_m = b.machine_count / splits;
        let rem_m = b.machine_count % splits;
        for s in 0..splits {
            let m_cnt = base_m + usize::from(s < rem_m);
            let frac = m_cnt as f64 / b.machine_count as f64;
            let mut sub = b.clone();
            sub.machine_count = m_cnt;
            sub.exact_machines = b.exact_machines * frac;
            sub.item_inputs = b
                .item_inputs
                .iter()
                .map(|(k, r)| (k.clone(), r * frac))
                .collect();
            sub.item_outputs = b
                .item_outputs
                .iter()
                .map(|(k, r)| (k.clone(), r * frac))
                .collect();
            sub.fluid_inputs = b
                .fluid_inputs
                .iter()
                .map(|(k, r)| (k.clone(), r * frac))
                .collect();
            sub.fluid_outputs = b
                .fluid_outputs
                .iter()
                .map(|(k, r)| (k.clone(), r * frac))
                .collect();
            out.push(sub);
        }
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
    let SolveStatus::Solved { mechanics, .. } = status else {
        return Err(ExtractError::NotSolved(format!("{status:?}")));
    };

    let ctx = Context::new(store, game);
    let entry_by_id: BTreeMap<_, _> = factory
        .mechanics
        .iter()
        .map(|entry| (entry.id, &entry.mechanic))
        .collect();

    // Pre-scan ItemFuel mechanics so burner/biochamber recipes get their real fuel item input belt!
    let mut fuel_by_category: BTreeMap<Vec<String>, (String, f64)> = BTreeMap::new();
    for sol in mechanics {
        if sol.is_virtual || sol.amount <= 1e-9 { continue; }
        let Some(&Mechanic::ItemFuel(fm)) = entry_by_id.get(&sol.mechanic) else { continue; };
        let exp = metatorio_core::expand::expand([(0usize, &Mechanic::ItemFuel(fm.clone()))], &ctx);
        let mut item_rate = 0.0f64;
        let mut supply_watts = 0.0f64;
        let mut cat_key: Option<Vec<String>> = None;
        for v in &exp.variables {
            for (d, &r) in &v.flow {
                match d {
                    DualVar::Item(_) if r < 0.0 => item_rate += -r,
                    DualVar::ItemFuelSupply { category, .. } if r > 0.0 => {
                        supply_watts += r;
                        cat_key = Some(category.clone());
                    }
                    _ => {}
                }
            }
        }
        if let Some(cat) = cat_key && item_rate > 1e-9 && supply_watts > 1e-9 {
            fuel_by_category.insert(cat, (item_bus_key(&fm.item), supply_watts / item_rate));
        }
    }

    let mut raw_branches: Vec<BranchSpec> = Vec::new();
    let mut converted_terrain: Vec<ConvertedTerrainMechanic> = Vec::new();
    let mut implicit_external_items: BTreeMap<String, f64> = BTreeMap::new();
    let mut implicit_external_fluids: BTreeMap<String, f64> = BTreeMap::new();
    let mut terrain_demand_items_map: BTreeMap<String, f64> = BTreeMap::new();
    let mut terrain_demand_fluids_map: BTreeMap<String, f64> = BTreeMap::new();

    for sol in mechanics {
        if sol.is_virtual || sol.amount <= 1e-9 {
            continue;
        }
        let Some(&mechanic) = entry_by_id.get(&sol.mechanic) else {
            continue;
        };

        let expansion = metatorio_core::expand::expand([(0usize, mechanic)], &ctx);
        let mut item_inputs = Vec::new();
        let mut item_outputs = Vec::new();
        let mut fluid_inputs = Vec::new();
        let mut fluid_outputs = Vec::new();

        for var in &expansion.variables {
            for (dual, &rate_per_machine) in &var.flow {
                let total_rate = rate_per_machine * sol.amount;
                if total_rate.abs() <= 1e-12 {
                    continue;
                }
                match dual {
                    DualVar::Item(id) => {
                        let key = item_bus_key(&id);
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
                    DualVar::ItemFuel { category, .. } if total_rate < 0.0 => {
                        if let Some((fuel_item, joules_per_item)) = fuel_by_category.get(category) {
                            let fuel_rate = (-total_rate) / joules_per_item;
                            if let Some((_, existing)) = item_inputs.iter_mut().find(|(k, _)| k == fuel_item) {
                                *existing += fuel_rate;
                            } else {
                                item_inputs.push((fuel_item.clone(), fuel_rate));
                            }
                        }
                    }
                    _ => {}
                }
            }
        }

        match mechanic {
            Mechanic::Recipe(rm) => {
                let is_direct_drop = rm.machine.id == "recycler";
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

                let beacon = rm
                    .module_config
                    .beacons
                    .iter()
                    .find(|b| b.count > 0)
                    .map(|bc| {
                        let per_beacon_count = bc.count.max(1);
                        let mut modules_per_beacon = Vec::new();
                        for (m, total_cnt) in &bc.modules {
                            let per_b = (*total_cnt + per_beacon_count - 1) / per_beacon_count;
                            for _ in 0..per_b {
                                modules_per_beacon.push((m.id.clone(), m.quality.clone()));
                            }
                        }
                        let max_slots = store
                            .entity(&bc.beacon.id)
                            .and_then(|r| r.component::<metatorio_data::BeaconComponent>())
                            .map(|b| b.module_slots as usize)
                            .unwrap_or(2);
                        modules_per_beacon.truncate(max_slots);
                        BranchBeaconSpec {
                            beacon: bc.beacon.id.clone(),
                            quality: bc.beacon.quality.clone(),
                            count_per_machine: bc.count,
                            modules_per_beacon,
                        }
                    });

                raw_branches.push(BranchSpec {
                    index: 0,
                    recipe: rm.recipe.id.clone(),
                    recipe_quality: rm.recipe.quality.clone(),
                    machine: rm.machine.id.clone(),
                    machine_quality: rm.machine.quality.clone(),
                    exact_machines: sol.amount,
                    machine_count,
                    footprint,
                    is_direct_drop,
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
                    index: 0,
                    recipe: format!("spoil-buffer:{}", sp.item.id),
                    recipe_quality: sp.item.quality.clone(),
                    machine: "steel-chest".to_string(),
                    machine_quality: "normal".to_string(),
                    exact_machines: chests as f64,
                    machine_count: chests,
                    footprint: (1, 1),
                    is_direct_drop: false,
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
    let split_branches = split_high_throughput_branches(raw_branches, proto_meta, belt_speed);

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
    let mut target_outputs: Vec<(String, f64)> = Vec::new();
    for t in &factory.targets {
        match &t.flow {
            DualVar::Item(id) => {
                let k = item_bus_key(id);
                *item_demand.entry(k.clone()).or_insert(0.0) += t.amount;
                *target_items_map.entry(k.clone()).or_insert(0.0) += t.amount;
                target_outputs.push((k, t.amount));
            }
            DualVar::Fluid { name, .. } => {
                *fluid_demand.entry(name.clone()).or_insert(0.0) += t.amount;
                *target_fluids_map.entry(name.clone()).or_insert(0.0) += t.amount;
                target_outputs.push((format!("fluid:{name}"), t.amount));
            }
            _ => {}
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

    // Include overflow exits in East-end demand for cut-width optimization!
    let mut east_exit_items = target_items_map.clone();
    for (k, v) in &overflow_items_map {
        *east_exit_items.entry(k.clone()).or_insert(0.0) += *v;
    }

    let (best_order, initial_cost, optimized_cost) = optimize_branch_order(
        &split_branches,
        &external_items_map,
        &east_exit_items,
        proto_meta,
        belt_speed,
    );

    let branches: Vec<BranchSpec> = best_order
        .into_iter()
        .enumerate()
        .map(|(new_idx, orig_idx)| {
            let mut b = split_branches[orig_idx].clone();
            b.index = new_idx;
            b
        })
        .collect();

    let bus_opt = build_optimized_bus_tracks(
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
    );

    Ok(BusPlan {
        name: factory.name.clone(),
        branches,
        bus_items,
        bus_fluids,
        external_items: external_items_map.into_iter().collect(),
        external_fluids: external_fluids_map.into_iter().collect(),
        target_outputs,
        overflow_items: overflow_items_map.into_iter().collect(),
        overflow_fluids: overflow_fluids_map.into_iter().collect(),
        terrain_demand_items: terrain_demand_items_map.into_iter().collect(),
        terrain_demand_fluids: terrain_demand_fluids_map.into_iter().collect(),
        converted_terrain_mechanics: converted_terrain,
        bus_opt,
    })
}
