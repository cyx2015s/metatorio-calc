//! Exact prototype `fluid_boxes` parser from Factorio 2.1 `data-raw-dump.json`.
//!
//! Computes exact external pipe connection tile coordinates for any vanilla, Space Age,
//! or modded crafting machine (`assembling-machine`, `chemical-plant`, `oil-refinery`,
//! `foundry`, `electromagnetic-plant`, `cryogenic-plant`, `biochamber`, etc.).

use std::collections::HashMap;
use std::sync::Arc;

use metatorio_data::profile::{ProfileId, read_projection};
use serde::{Deserialize, Serialize};

use crate::schema::Direction;

mod assignment;
mod direct;
pub use direct::DeviceBox;
mod energy;
mod profile;
mod reclamation;
use profile::PortProfile;
pub use reclamation::ReclamationWork;
mod sorting;
pub(crate) mod transfer;
use assignment::RecipeFluid;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum FluidPortKind {
    Input,
    Output,
    InputOutput,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FluidPortDef {
    pub kind: FluidPortKind,
    /// Relative position from entity center in unrotated (North) orientation.
    pub position: (f64, f64),
    /// Outward pipe direction in unrotated (North) orientation.
    pub direction: Direction,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
pub struct RecipeOutputStats {
    /// Expected solid item outputs per single craft.
    pub mean_per_craft: f64,
    /// Variance of total solid item outputs per single craft.
    pub var_per_craft: f64,
}

#[derive(Debug, Clone)]
struct InserterSpec {
    reach: i32,
    rotation: f64,
    extension: f64,
    bulk: bool,
    use_tech: bool,
    bonus: u32,
    max_stack: u32,
    filters: usize,
    waits: bool,
}

impl InserterSpec {
    fn hand(&self, tech: crate::TechBonuses, limit: Option<u32>) -> u32 {
        let capacity = tech.hand(self.bonus, self.bulk, self.use_tech);
        limit
            .filter(|&n| n > 0)
            .map_or(capacity, |n| capacity.min(n))
    }
}

/// For imports there is no FactoryPlan or typed PrototypeStore. Keep the
/// crafting-machine facts required to check pickup tiles and power even
/// for machines without fluid boxes and machines with mod-defined names.
#[derive(Debug, Clone, Copy)]
pub(crate) struct CraftingEntity {
    pub size: Option<(i32, i32)>,
    pub electric: Option<bool>,
    pub wire_reach: Option<f64>,
    is_furnace: bool,
    /// Offset from the machine centre in the prototype's north orientation.
    result_offset: Option<(f64, f64)>,
}

impl CraftingEntity {
    fn from_raw(proto: &serde_json::Value, category: &str) -> Self {
        let bounds = &proto["collision_box"];
        let size = (|| {
            let lo = crate::catalog::parse_vec2(bounds.get(0).or_else(|| bounds.get("left_top"))?)?;
            let hi =
                crate::catalog::parse_vec2(bounds.get(1).or_else(|| bounds.get("right_bottom"))?)?;
            let (w, h) = ((hi.0 - lo.0).ceil(), (hi.1 - lo.1).ceil());
            (w > 0. && h > 0. && w <= 256. && h <= 256.).then_some((w as i32, h as i32))
        })();
        Self {
            size,
            is_furnace: category == "furnace",
            electric: proto["energy_source"]["type"]
                .as_str()
                .map(|kind| kind == "electric"),
            wire_reach: wire_reach(proto),
            result_offset: crate::catalog::parse_vec2(&proto["vector_to_place_result"]),
        }
    }
}

// A mod may use a hidden roboport as a script companion for a different
// entity, or a zero-slot one as a charger. Neither can host a standalone
// construction fleet. Placing items and research are filtered by the catalog.
fn construction_bases(dump: &serde_json::Value) -> Vec<crate::RoboportSpec> {
    let mut bases = Vec::new();
    for (name, p) in dump["roboport"].as_object().into_iter().flatten() {
        let radius = p["construction_radius"].as_f64().unwrap_or_default();
        let connection = p["logistics_connection_distance"]
            .as_f64()
            .or_else(|| p["logistics_radius"].as_f64())
            .unwrap_or_default();
        if p["hidden"] == true
            || p["energy_source"]["type"] != "electric"
            || p["robot_slots_count"].as_u64().unwrap_or_default() == 0
            || p["flags"]
                .as_array()
                .is_some_and(|flags| flags.iter().any(|v| v == "not-blueprintable"))
            || !radius.is_finite()
            || radius <= 0.
            || !connection.is_finite()
            || connection < 0.
        {
            continue;
        }
        let Some((w, h)) = CraftingEntity::from_raw(p, "roboport").size else {
            continue;
        };
        let field = |k: &str, default: i32| p[k].as_i64().unwrap_or(default.into());
        let (w, h) = (field("tile_width", w), field("tile_height", h));
        if !(1..=256).contains(&w) || !(1..=256).contains(&h) {
            continue;
        }
        bases.push(crate::RoboportSpec {
            name: name.clone(),
            footprint: (w as i32, h as i32),
            construction_radius: radius,
            connection_distance: connection,
        });
    }
    bases.sort_by(|a, b| {
        b.construction_radius
            .total_cmp(&a.construction_radius)
            .then_with(|| (a.footprint.0 * a.footprint.1).cmp(&(b.footprint.0 * b.footprint.1)))
            .then_with(|| b.connection_distance.total_cmp(&a.connection_distance))
            .then_with(|| a.name.cmp(&b.name))
    });
    bases
}

fn wire_reach(proto: &serde_json::Value) -> Option<f64> {
    proto.get("circuit_connector").filter(|c| !c.is_null())?;
    proto
        .get("circuit_wire_max_distance")?
        .as_f64()
        .filter(|d| d.is_finite() && *d > 0.)
}

#[test]
fn construction_sites_ignore_helpers_and_relay_only_chargers() {
    let mut stations = serde_json::json!({});
    let base = serde_json::json!({
        "energy_source":{"type":"electric"}, "construction_radius":28.5,
        "logistics_radius":9, "robot_slots_count":3,
        "collision_box":{"left_top":{"x":-1.2,"y":-1.9},"right_bottom":{"x":1.2,"y":1.9}}
    });
    stations["mod-base"] = base.clone();
    for (key, property, val) in [
        ("signal", "construction_radius", serde_json::json!(0)),
        ("hidden", "hidden", serde_json::json!(true)),
        (
            "companion",
            "flags",
            serde_json::json!(["not-blueprintable"]),
        ),
        ("charger", "robot_slots_count", serde_json::json!(0)),
    ] {
        stations[key] = base.clone();
        stations[key][property] = val;
    }
    let bases = construction_bases(&serde_json::json!({"roboport":stations}));
    assert_eq!(bases.len(), 1);
    assert_eq!(bases[0].name, "mod-base");
    assert_eq!(bases[0].footprint, (3, 4));
    assert_eq!(bases[0].connection_distance, 9.);
}

// Unfiltered per-dump geometry, recipes and item properties. Cloning the registry
// for a factory or a speed override shares all these potentially large maps.
#[derive(Debug, Clone, Default)]
struct PhysicalTables {
    direct: HashMap<String, Vec<DeviceBox>>,
    crafting: HashMap<String, CraftingEntity>,
    ports: HashMap<String, Vec<FluidPortDef>>,
    // A modded fluid box may have more than one physical connection. Recipe
    // indices count boxes (per direction), not those individual connections.
    port_boxes: HashMap<String, Vec<usize>>,
    // Energy boxes are physically connected, but never take a recipe's
    // fluidbox_index or participate in automatic ingredient assignment.
    energy: HashMap<String, energy::Interface>,
    recipe_stats: HashMap<String, RecipeOutputStats>,
    variable_results: HashMap<String, HashMap<String, RecipeOutputStats>>,
    item_stacks: HashMap<String, u32>,
    spoil_ticks: HashMap<String, u64>,
    spoil_results: HashMap<String, String>,
    recipe_catalysts: HashMap<String, Vec<String>>,
    recipe_fluid_catalysts: HashMap<String, Vec<String>>,
    recipe_fluid_in_indices: HashMap<String, Vec<RecipeFluid>>,
    recipe_fluid_out_indices: HashMap<String, Vec<RecipeFluid>>,
}

#[derive(Debug, Clone, Default)]
pub struct FluidPortRegistry {
    physical: Arc<PhysicalTables>,
    // Some control-stage mods disable a machine even when its ordinary
    // prototype profile would merely reduce the transmitted effect.
    receiver_limit: Option<usize>,
    pub(crate) roboports: Vec<crate::RoboportSpec>,
    inserter_scale: Option<f64>,
    inserters: Option<std::collections::BTreeMap<String, InserterSpec>>,
    underground_pipe_span: Option<i32>,
    pub(crate) underground_pipe_volume: f64,
    pipeline_extent: Option<i32>,
    pump_capacity: Option<f64>,
    pub(crate) pump_wire_reach: Option<f64>,
    /// Usable circuit range and fluid volume of an ordinary pipe.
    pub(crate) pipe_sensor: Option<(f64, f64)>,
    // An imported blueprint can be checked without a typed PrototypeStore.
    // Keep invalid projections distinct from ordinary, unprojected dumps.
    profile: Option<Result<Arc<PortProfile>, String>>,
    cleanup_chest: bool,
    sorting: sorting::Sorting,
    pub(crate) transfer: transfer::Catalog,
    reclamation: reclamation::Catalog,
    /// Nominal one-sided, unstacked throughput of circuit-compatible belts.
    pub(crate) clock_lane_rates: HashMap<String, f64>,
    pub(crate) pulse_counter: bool,
}

// The catalog owns the unfiltered physical tables. Restricting equipment to
// a project's surface or research progress operates on a working copy.
impl metatorio_data::store::Annotation for FluidPortRegistry {}

// Each shared interval tests the same uniform random draw. Intersecting
// intervals can covary. The extra item is a separate Bernoulli trial even
// when the main roll fails, as in ItemProduct::normalized_output.
fn output_distribution<'a>(
    results: impl IntoIterator<Item = &'a serde_json::Value>,
) -> RecipeOutputStats {
    let mut mean = 0.0;
    let mut variance = 0.0;
    let mut shared: Vec<(f64, f64, f64)> = Vec::new();
    for result in results {
        if result["type"].as_str().is_some_and(|kind| kind != "item") {
            continue;
        }
        let (amount, spread) = if let Some(n) = result["amount"].as_f64() {
            (n, 0.0)
        } else {
            let low = result["amount_min"].as_f64().unwrap_or(0.0).floor();
            let high = result["amount_max"]
                .as_f64()
                .unwrap_or(low)
                .floor()
                .max(low);
            let width = (high - low + 1.0).max(1.0);
            ((low + high) * 0.5, (width * width - 1.0) / 12.0)
        };
        let extra = result["extra_count_fraction"]
            .as_f64()
            .unwrap_or(0.0)
            .clamp(0.0, 1.0);
        let p = result["independent_probability"]
            .as_f64()
            .or_else(|| result["probability"].as_f64())
            .unwrap_or(1.0)
            .clamp(0.0, 1.0);
        let interval = &result["shared_probability"];
        let lo = interval["min"].as_f64().unwrap_or(0.0).clamp(0.0, 1.0);
        let hi = interval["max"].as_f64().unwrap_or(1.0).clamp(lo, 1.0);
        let q = hi - lo;
        let weight = p * amount;
        let expected = q * weight;
        mean += expected + extra;
        variance +=
            q * p * (spread + amount * amount) - expected * expected + extra * (1.0 - extra);
        if q < 1.0 {
            for &(a, b, w) in &shared {
                let overlap = (hi.min(b) - lo.max(a)).max(0.0);
                variance += 2.0 * weight * w * (overlap - q * (b - a));
            }
            shared.push((lo, hi, weight));
        }
    }
    RecipeOutputStats {
        mean_per_craft: mean,
        var_per_craft: variance.max(0.0),
    }
}

impl FluidPortRegistry {
    /// Parse all `fluid_boxes` definitions directly from raw Factorio `data-raw-dump.json`.
    pub fn from_raw_dump(dump: &serde_json::Value) -> Self {
        let mut crafting = HashMap::new();
        let mut ports = HashMap::new();
        let mut port_boxes = HashMap::new();
        let mut energy = HashMap::new();
        let categories = ["assembling-machine", "furnace", "boiler", "generator"];
        for cat in categories {
            let Some(table) = dump.get(cat).and_then(|v| v.as_object()) else {
                continue;
            };
            for (name, proto) in table {
                if matches!(cat, "assembling-machine" | "furnace") {
                    crafting.insert(name.clone(), CraftingEntity::from_raw(proto, cat));
                }
                let fbs = proto["fluid_boxes"]
                    .as_array()
                    .map_or(&[][..], Vec::as_slice);
                let mut list = Vec::new();
                let mut boxes = Vec::new();
                for (box_idx, fb) in fbs.iter().enumerate() {
                    let prod_type = fb
                        .get("production_type")
                        .and_then(|v| v.as_str())
                        .unwrap_or("input-output");
                    let kind = match prod_type {
                        "input" => FluidPortKind::Input,
                        "output" => FluidPortKind::Output,
                        _ => FluidPortKind::InputOutput,
                    };
                    let Some(conns) = fb.get("pipe_connections").and_then(|v| v.as_array()) else {
                        continue;
                    };
                    for conn in conns {
                        let dir_num =
                            conn.get("direction").and_then(|v| v.as_u64()).unwrap_or(0) as u8;
                        let Some(direction) = Direction::from_u8(dir_num) else {
                            continue;
                        };
                        let pos = if let Some(arr) = conn.get("position").and_then(|v| v.as_array())
                        {
                            if arr.len() >= 2 {
                                Some((
                                    arr[0].as_f64().unwrap_or(0.0),
                                    arr[1].as_f64().unwrap_or(0.0),
                                ))
                            } else {
                                None
                            }
                        } else if let Some(obj) = conn.get("position").and_then(|v| v.as_object()) {
                            Some((
                                obj.get("x").and_then(|v| v.as_f64()).unwrap_or(0.0),
                                obj.get("y").and_then(|v| v.as_f64()).unwrap_or(0.0),
                            ))
                        } else {
                            None
                        };
                        if let Some(position) = pos {
                            boxes.push(box_idx);
                            list.push(FluidPortDef {
                                kind,
                                position,
                                direction,
                            });
                        }
                    }
                }
                if matches!(cat, "assembling-machine" | "furnace")
                    && let Some(interface) = energy::Interface::parse(
                        &proto["energy_source"],
                        fbs.len(),
                        &mut list,
                        &mut boxes,
                    )
                {
                    energy.insert(name.clone(), interface);
                }
                if !list.is_empty() {
                    port_boxes.insert(name.clone(), boxes);
                    ports.insert(name.clone(), list);
                }
            }
        }
        // Parse exact per-craft solid item output (mean, variance) from recipe results
        // (supports both independent `probability` and Factorio 2.1 `shared_probability`!).
        let mut recipe_stats = HashMap::new();
        let mut variable_results = HashMap::new();
        if let Some(recipes) = dump.get("recipe").and_then(|v| v.as_object()) {
            for (rname, rproto) in recipes {
                let Some(results) = rproto.get("results").and_then(|v| v.as_array()) else {
                    continue;
                };
                let total = output_distribution(results);
                recipe_stats.insert(rname.clone(), total);
                // Mutually exclusive, equally sized rolls have constant
                // belt load but variable supply of each individual item.
                // Keep repeated entries of the *same* item together so
                // their shared-probability intervals still covary.
                if results.len() < 2 && total.var_per_craft <= 1e-9 {
                    continue;
                }
                let mut grouped = HashMap::<_, Vec<_>>::new();
                for result in results {
                    if let Some(name) = result["name"].as_str() {
                        grouped.entry(name).or_default().push(result);
                    }
                }
                let random: HashMap<_, _> = grouped
                    .into_iter()
                    .filter_map(|(key, rows)| {
                        let stats = output_distribution(rows);
                        (stats.var_per_craft > 1e-9 && stats.mean_per_craft > 0.)
                            .then(|| (key.to_owned(), stats))
                    })
                    .collect();
                if !random.is_empty() {
                    variable_results.insert(rname.clone(), random);
                }
            }
        }

        // A held stack is limited by the item prototype as well as inserter
        // research. Include item subtypes, e.g. tools and equipment.
        let mut item_stacks = HashMap::new();
        let mut spoil_ticks = HashMap::new();
        let mut spoil_results = HashMap::new();
        for &(cat, components) in metatorio_data::COMPONENT_LIST {
            if !components.contains(&"ItemComponent") {
                continue;
            }
            if let Some(table) = dump.get(cat).and_then(serde_json::Value::as_object) {
                for (iname, iproto) in table {
                    if let Some(size) = iproto["stack_size"].as_u64()
                        && let Ok(size) = u32::try_from(size)
                        && size > 0
                    {
                        item_stacks.insert(iname.clone(), size);
                    }
                    if let Some(ticks) = iproto.get("spoil_ticks").and_then(|v| v.as_u64())
                        && ticks > 0
                    {
                        spoil_ticks.insert(iname.clone(), ticks);
                        if let Some(result) =
                            iproto["spoil_result"].as_str().filter(|s| !s.is_empty())
                        {
                            spoil_results.insert(iname.clone(), result.to_owned());
                        }
                    }
                }
            }
        }

        // Parse catalyst items/fluids AND exact `fluidbox_index` (1-indexed in Factorio 2.0/2.1, e.g. basic-oil-processing!).
        let mut recipe_catalysts = HashMap::new();
        let mut recipe_fluid_catalysts = HashMap::new();
        let mut recipe_fluid_in_indices = HashMap::new();
        let mut recipe_fluid_out_indices = HashMap::new();
        if let Some(recipes) = dump.get("recipe").and_then(|v| v.as_object()) {
            for (rname, rproto) in recipes {
                let mut ing_items = std::collections::HashSet::new();
                let mut ing_fluids = std::collections::HashSet::new();
                let mut f_in_map = Vec::new();
                if let Some(ings) = rproto.get("ingredients").and_then(|v| v.as_array()) {
                    for ing in ings {
                        let ty = ing.get("type").and_then(|v| v.as_str()).unwrap_or("item");
                        if let Some(n) = ing.get("name").and_then(|v| v.as_str()) {
                            if ty == "item" {
                                ing_items.insert(n.to_string());
                            } else if ty == "fluid" {
                                ing_fluids.insert(n.to_string());
                                f_in_map.push(RecipeFluid::parse(n, ing));
                            }
                        }
                    }
                }
                let mut cats = Vec::new();
                let mut f_cats = Vec::new();
                let mut f_out_map = Vec::new();
                if let Some(results) = rproto.get("results").and_then(|v| v.as_array()) {
                    for res in results {
                        let ty = res.get("type").and_then(|v| v.as_str()).unwrap_or("item");
                        if let Some(n) = res.get("name").and_then(|v| v.as_str()) {
                            if ty == "item" {
                                if ing_items.contains(n) && !cats.iter().any(|x| x == n) {
                                    cats.push(n.to_string());
                                }
                            } else if ty == "fluid" {
                                if ing_fluids.contains(n) && !f_cats.iter().any(|x| x == n) {
                                    f_cats.push(n.to_string());
                                }
                                f_out_map.push(RecipeFluid::parse(n, res));
                            }
                        }
                    }
                }
                if !cats.is_empty() {
                    recipe_catalysts.insert(rname.clone(), cats);
                }
                if !f_cats.is_empty() {
                    recipe_fluid_catalysts.insert(rname.clone(), f_cats);
                }
                if !f_in_map.is_empty() {
                    recipe_fluid_in_indices.insert(rname.clone(), f_in_map);
                }
                if !f_out_map.is_empty() {
                    recipe_fluid_out_indices.insert(rname.clone(), f_out_map);
                }
            }
        }

        // Accept straight, symmetric, electric arms that can be placed by players.
        // Inserter drop offsets include a small lane bias (e.g. 2.2 tiles).
        let inserters = dump
            .get("inserter")
            .and_then(|v| v.as_object())
            .map(|table| {
                table
                    .iter()
                    .filter_map(|(name, p)| {
                        let vector = |v: &serde_json::Value| {
                            Some((
                                v.get(0).or_else(|| v.get("x"))?.as_f64()?,
                                v.get(1).or_else(|| v.get("y"))?.as_f64()?,
                            ))
                        };
                        let (px, py) = vector(&p["pickup_position"])?;
                        let (dx, dy) = vector(&p["insert_position"])?;
                        let bounds = &p["collision_box"];
                        let corners = bounds
                            .get(0)
                            .or_else(|| bounds.get("left_top"))
                            .and_then(vector)
                            .zip(
                                bounds
                                    .get(1)
                                    .or_else(|| bounds.get("right_bottom"))
                                    .and_then(vector),
                            );
                        if corners.is_some_and(|((l, t), (r, b))| {
                            l < -0.5 || t < -0.5 || r > 0.5 || b > 0.5
                        }) || ["tile_width", "tile_height"]
                            .iter()
                            .any(|&key| p[key].as_u64().is_some_and(|v| v != 1))
                        {
                            return None;
                        }
                        let reach = (-py).round() as i32;
                        let speed = p["rotation_speed"].as_f64()?;
                        if !speed.is_finite()
                            || speed <= 0.0
                            || reach < 1
                            || px.round() != 0.0
                            || dx.round() != 0.0
                            || dy.round() != reach as f64
                            || p["energy_source"]["type"].as_str() != Some("electric")
                            || p["hidden"].as_bool() == Some(true)
                            || p["flags"].as_array().is_some_and(|flags| {
                                flags
                                    .iter()
                                    .any(|f| f == "not-blueprintable" || f == "not-rotatable")
                            })
                        {
                            return None;
                        }
                        Some((
                            name.clone(),
                            InserterSpec {
                                reach,
                                rotation: speed,
                                extension: p["extension_speed"].as_f64().unwrap_or(0.035),
                                bulk: p["bulk"].as_bool().unwrap_or(false),
                                use_tech: p["uses_inserter_stack_size_bonus"]
                                    .as_bool()
                                    .unwrap_or(true),
                                bonus: p["stack_size_bonus"].as_u64().unwrap_or(0) as u32,
                                filters: p["filter_count"].as_u64().unwrap_or(0) as usize,
                                max_stack: p["max_belt_stack_size"].as_u64().unwrap_or(1) as u32,
                                waits: p["wait_for_full_hand"] == true,
                            },
                        ))
                    })
                    .collect()
            });
        let mut clock_lane_rates = HashMap::new();
        if let Some(c) = dump.pointer("/arithmetic-combinator/arithmetic-combinator")
            && CraftingEntity::from_raw(c, "arithmetic-combinator").size == Some((1, 2))
            && c["energy_source"]["type"] == "electric"
            && c["circuit_wire_max_distance"]
                .as_f64()
                .is_some_and(|n| n >= 9.)
            && dump.pointer("/virtual-signal/signal-T").is_some()
            && let Some(belts) = dump.get("transport-belt").and_then(|d| d.as_object())
        {
            for (key, b) in belts {
                if b["circuit_wire_max_distance"]
                    .as_f64()
                    .is_some_and(|n| n >= 9.)
                    && let Some(speed) = b["speed"].as_f64().filter(|s| *s > 0.)
                {
                    clock_lane_rates.insert(key.clone(), speed * 60. * 4.);
                }
            }
        }
        Self {
            physical: Arc::new(PhysicalTables {
                direct: direct::load(dump),
                crafting,
                ports,
                port_boxes,
                energy,
                recipe_stats,
                variable_results,
                item_stacks,
                spoil_ticks,
                spoil_results,
                recipe_catalysts,
                recipe_fluid_catalysts,
                recipe_fluid_in_indices,
                recipe_fluid_out_indices,
            }),
            roboports: construction_bases(dump),
            clock_lane_rates,
            sorting: sorting::Sorting::load(dump),
            transfer: transfer::Catalog::load(dump),
            reclamation: reclamation::Catalog::load(dump),
            pulse_counter: dump
                .pointer("/decider-combinator/decider-combinator")
                .is_some_and(|p| {
                    CraftingEntity::from_raw(p, "decider-combinator").size == Some((1, 2))
                        && p["energy_source"]["type"] == "electric"
                        && p["circuit_wire_max_distance"]
                            .as_f64()
                            .is_some_and(|r| r >= 9.)
                })
                && dump
                    .pointer("/constant-combinator/constant-combinator")
                    .is_some_and(|p| {
                        CraftingEntity::from_raw(p, "constant-combinator").size == Some((1, 1))
                            && p["circuit_wire_max_distance"]
                                .as_f64()
                                .is_some_and(|r| r >= 9.)
                    })
                && dump.pointer("/virtual-signal/signal-each").is_some(),
            // Space Exploration's scripts/beacon.lua signals overload
            // and disables the receiver above one beacon. Its public
            // signal is part of the dump even on orbital surfaces.
            // An arbitrary [1,0] profile alone does not imply shutdown.
            receiver_limit: dump
                .pointer("/virtual-signal/se-beacon-overload")
                .filter(|p| p.is_object())
                .map(|_| 1),
            inserters: Some(inserters.unwrap_or_default()),
            inserter_scale: None,
            pipe_sensor: dump.pointer("/pipe/pipe").and_then(|pipe| {
                let volume = pipe["fluid_box"]["volume"]
                    .as_f64()
                    .filter(|v| v.is_finite() && *v > 1.)?;
                Some((wire_reach(pipe)?, volume))
            }),
            pump_wire_reach: dump.pointer("/pump/pump").and_then(|p| {
                (CraftingEntity::from_raw(p, "pump").size == Some((1, 2))
                    && p["energy_source"]["type"] == "electric")
                    .then(|| wire_reach(p))?
            }),
            pump_capacity: dump
                .pointer("/pump/pump/pumping_speed")
                .and_then(|v| v.as_f64())
                .map(|per_tick| per_tick * 60.0)
                .filter(|c| c.is_finite() && *c > 0.),
            pipeline_extent: dump
                .pointer("/utility-constants/default/default_pipeline_extent")
                .and_then(|v| v.as_i64())
                .and_then(|n| i32::try_from(n).ok())
                .filter(|&n| n > 0),
            underground_pipe_volume: dump
                .pointer("/pipe-to-ground/pipe-to-ground/fluid_box/volume")
                .and_then(|v| v.as_f64())
                .filter(|v| v.is_finite() && *v > 0.)
                .unwrap_or(0.),
            underground_pipe_span: dump
                .pointer("/pipe-to-ground/pipe-to-ground/fluid_box/pipe_connections")
                .and_then(|v| v.as_array())
                .into_iter()
                .flatten()
                .find_map(|p| p["max_underground_distance"].as_u64())
                .and_then(|n| i32::try_from(n).ok()),
            profile: match read_projection(dump) {
                Ok(None) => None,
                Ok(Some(p)) => Some(Ok(Arc::new(PortProfile::new(p, dump)))),
                Err(err) => Some(Err(err)),
            },
            cleanup_chest: dump.pointer("/container/steel-chest").is_some(),
        }
    }

    /// Reject an invalid projection or a mismatch with the store used for the solve.
    pub fn check_profile(
        &self,
        store: Option<&metatorio_data::store::PrototypeStore>,
    ) -> Result<Option<ProfileId>, String> {
        let id = match &self.profile {
            Some(Ok(profile)) => Some(profile.id),
            Some(Err(message)) => return Err(message.clone()),
            _ => None,
        };
        if store.is_some_and(|s| s.profile_id() != id) {
            return Err("蓝图设备数据与生产原型的规则档不同，请从同一份游戏数据重新加载。".into());
        }
        Ok(id)
    }

    pub(crate) fn crafting_entity(&self, name: &str) -> Option<CraftingEntity> {
        self.physical.crafting.get(name).copied()
    }

    /// A result chute describes unloading. The prototype category determines
    /// the module inventory and whether the machine selects its own recipe.
    pub(crate) fn receiver_limit(&self) -> Option<usize> {
        self.receiver_limit
    }

    pub(crate) fn is_furnace(&self, name: &str) -> Option<bool> {
        self.physical
            .crafting
            .get(name)
            .map(|entity| entity.is_furnace)
    }

    pub(crate) fn inserter_reach(&self, name: &str) -> Option<i32> {
        if let Some(catalog) = &self.inserters {
            return catalog.get(name).map(|v| v.reach);
        }
        match name {
            "long-handed-inserter" => Some(2),
            "fast-inserter" | "bulk-inserter" | "inserter" | "stack-inserter" => Some(1),
            _ => None,
        }
    }

    /// Restrict the selection to entities reachable in the exporting project.
    pub fn retain_available_inserters(
        &mut self,
        store: &metatorio_data::store::PrototypeStore,
        access: &metatorio_core::accessibility::Accessibility,
    ) {
        self.restrict_logistics(store, access, false);
    }

    /// A manual belt or arm selection never implicitly selects another
    /// production recipe, quality tier or storage entity.
    pub fn restrict_logistics(
        &mut self,
        store: &metatorio_data::store::PrototypeStore,
        access: &metatorio_core::accessibility::Accessibility,
        manual_equipment: bool,
    ) {
        let placeable = crate::catalog::placeable_entities(store, Some(access));
        self.restrict_placements(store, access, manual_equipment, &placeable);
    }

    pub(crate) fn restrict_placements(
        &mut self,
        store: &metatorio_data::store::PrototypeStore,
        access: &metatorio_core::accessibility::Accessibility,
        manual_equipment: bool,
        placeable: &std::collections::HashSet<&str>,
    ) {
        use metatorio_core::accessibility::Accessible;
        // Some mod entities have only a placement item in the typed store.
        let available = |name: &str| {
            placeable.contains(name)
                && (store.entity(name).is_none()
                    || access.is_accessible(&Accessible::Entity(name.to_owned())))
        };
        self.transfer
            .restrict(available, |node| access.is_accessible(&node));
        // A standby furnace must be able to run every downstream recipe,
        // even with manual equipment or a dump that omits inserters.
        self.reclamation
            .restrict(|name| access.is_accessible(&Accessible::Recipe(name.to_owned())));
        if !manual_equipment {
            self.sorting.restrict(available);
            self.pulse_counter &= ["constant-combinator", "decider-combinator"]
                .into_iter()
                .all(available);
            if !placeable.contains("pump") {
                self.pump_wire_reach = None;
            }
            if !available("arithmetic-combinator") {
                self.clock_lane_rates.clear();
            }
            if let Some(catalog) = &mut self.inserters {
                catalog.retain(|name, _| available(name));
            }
        }
    }

    pub(crate) fn hand_limit_for_item(&self, item: &str, requested: Option<u32>) -> Option<u32> {
        let name = item.split_once('@').map_or(item, |(name, _)| name);
        let requested = requested.filter(|&n| n > 0);
        match self.physical.item_stacks.get(name) {
            Some(&size) => Some(requested.unwrap_or(size).min(size)),
            None => requested,
        }
    }

    /// Generation and verification share the same view. Entering the
    /// verifier a second time must not multiply the speed again.
    pub(crate) fn at_inserter_speed(&self, scale: f64) -> std::borrow::Cow<'_, Self> {
        let old = self.inserter_scale.unwrap_or(1.);
        if old == scale || self.inserters.is_none() {
            return std::borrow::Cow::Borrowed(self);
        }
        let mut scaled = self.clone();
        if let Some(specs) = scaled.inserters.as_mut() {
            for arm in specs.values_mut() {
                arm.rotation *= scale / old;
                arm.extension *= scale / old;
            }
        }
        scaled.inserter_scale = Some(scale);
        std::borrow::Cow::Owned(scaled)
    }

    pub(crate) fn hand_capacity(&self, name: &str, tech: crate::TechBonuses) -> Option<u32> {
        self.inserters
            .as_ref()?
            .get(name)
            .map(|arm| arm.hand(tech, None))
    }

    pub(crate) fn arm_rate(&self, name: &str, tech: crate::TechBonuses) -> f64 {
        self.arm_rate_with_limit(name, tech, None)
    }

    pub(crate) fn arm_rate_with_limit(
        &self,
        name: &str,
        tech: crate::TechBonuses,
        limit: Option<u32>,
    ) -> f64 {
        let spec = self.inserters.as_ref().and_then(|c| c.get(name));
        crate::catalog::arm_throughput(
            spec.map_or(0.02, |s| s.rotation),
            spec.map_or(0.05, |s| s.extension),
            spec.map_or(1, |s| s.hand(tech, limit)),
        )
    }

    /// A single, direct inventory-to-inventory transfer. The caller must
    /// prove both endpoints and bound the hand by the item's stack size.
    pub(crate) fn direct_arm_rate(
        &self,
        name: &str,
        tech: crate::TechBonuses,
        limit: Option<u32>,
    ) -> f64 {
        let Some(arm) = self.inserters.as_ref().and_then(|c| c.get(name)) else {
            return self.arm_rate_with_limit(name, tech, limit);
        };
        60. * f64::from(arm.hand(tech, limit))
            / crate::catalog::swing_ticks(arm.rotation, arm.extension)
    }

    /// Time to fill a hand from one moving lane, at the actual belt
    /// pitch. Useful when choosing the end of a busy pickup run. On a
    /// blocked belt the hand can catch several items sooner, so this is
    /// a layout preference, not a hard throughput bound.
    pub(crate) fn moving_lane_rate(
        &self,
        name: &str,
        tech: crate::TechBonuses,
        limit: Option<u32>,
        belt_rate: f64,
    ) -> Option<f64> {
        let arm = self.inserters.as_ref()?.get(name)?;
        let hand = arm.hand(tech, limit);
        let swing = 60. / crate::catalog::arm_throughput(arm.rotation, arm.extension, 1);
        let pitch = (120. / belt_rate.max(1e-6)).max(1.5);
        Some(60. * f64::from(hand) / (swing + pitch * f64::from(hand.saturating_sub(1))))
    }

    /// With a full stack on every position a hand follows stack positions,
    /// not individual items. Use the physical one-lane spacing to budget
    /// the extra time, even on a blocked belt. Restrict this estimate to
    /// short stacking arms that can themselves form complete stacks.
    pub(crate) fn stacked_arm_rate(
        &self,
        name: &str,
        tech: crate::TechBonuses,
        limit: Option<u32>,
        stack: u32,
        belt_rate: f64,
    ) -> f64 {
        let ordinary = self.arm_rate_with_limit(name, tech, limit);
        if stack <= 1 || self.arm_delivery_stack(name, tech, limit) < stack {
            return ordinary;
        }
        let arm = &self.inserters.as_ref().unwrap()[name];
        let hand = arm.hand(tech, limit);
        let spacing = (120. * f64::from(stack) / belt_rate.max(1e-6)).max(1.5);
        let ticks = crate::catalog::swing_ticks(arm.rotation, arm.extension)
            + 4.
            + spacing * f64::from(hand.div_ceil(stack) - 1);
        ordinary.max(60. * f64::from(hand) / ticks)
    }

    /// A belt stack cannot be taller than one actual delivery.
    pub(crate) fn arm_delivery_stack(
        &self,
        name: &str,
        tech: crate::TechBonuses,
        limit: Option<u32>,
    ) -> u32 {
        self.inserters
            .as_ref()
            .and_then(|c| c.get(name))
            .filter(|s| s.reach == 1)
            .map_or(1, |s| s.max_stack.min(s.hand(tech, limit)))
            .min(tech.max_belt_stack_size())
    }

    pub(crate) fn arm_stack_limit(&self, name: &str) -> u32 {
        self.inserters
            .as_ref()
            .and_then(|c| c.get(name))
            .filter(|s| s.reach == 1)
            .map_or(1, |s| s.max_stack)
    }

    pub(crate) fn available_pump_capacity(&self) -> Option<f64> {
        self.pump_capacity
    }

    pub(crate) fn pump_capacity(&self) -> f64 {
        self.pump_capacity.unwrap_or(1200.)
    }

    pub fn pipeline_extent(&self) -> i32 {
        self.pipeline_extent.unwrap_or(320)
    }

    pub(crate) fn underground_pipe_span(&self) -> i32 {
        self.underground_pipe_span.unwrap_or(10)
    }

    pub(crate) fn underground_pipe_span_for(&self, _name: &str) -> Option<i32> {
        self.underground_pipe_span
    }

    /// Preserve the sub-tile offset. It selects the landing lane on a
    /// straight belt, even for machines of the same shape and orientation.
    pub(crate) fn direct_drop_position(
        &self,
        machine: &str,
        (x, y): (f64, f64),
        direction: Direction,
    ) -> Option<(f64, f64)> {
        let (dx, dy) = rotate_offset(
            self.physical.crafting.get(machine)?.result_offset?,
            direction,
        );
        Some((x + dx, y + dy))
    }

    /// Rotate before rounding. The fractional bias selects the receiving
    /// tile on even-sized machines, including those at negative coordinates.
    pub(crate) fn direct_drop_tile(
        &self,
        machine: &str,
        center: (f64, f64),
        direction: Direction,
    ) -> Option<(i32, i32)> {
        let (x, y) = self.direct_drop_position(machine, center, direction)?;
        Some((x.floor() as i32, y.floor() as i32))
    }

    pub fn ports_for(&self, entity_name: &str) -> &[FluidPortDef] {
        self.physical
            .ports
            .get(entity_name)
            .map(Vec::as_slice)
            .unwrap_or(&[])
    }

    pub(crate) fn box_for_port(&self, entity: &str, index: usize) -> usize {
        self.physical
            .port_boxes
            .get(entity)
            .and_then(|v| v.get(index))
            .copied()
            .unwrap_or(index)
    }

    pub fn input_ports(&self, entity_name: &str) -> Vec<&FluidPortDef> {
        self.ports_for(entity_name)
            .iter()
            .filter(|p| matches!(p.kind, FluidPortKind::Input | FluidPortKind::InputOutput))
            .collect()
    }

    pub fn recipe_output_stats(&self, recipe: &str) -> Option<RecipeOutputStats> {
        self.physical.recipe_stats.get(recipe).copied()
    }

    pub(crate) fn variable_results(
        &self,
        recipe: &str,
    ) -> Option<&HashMap<String, RecipeOutputStats>> {
        self.physical.variable_results.get(recipe)
    }

    pub(crate) fn stochastic(&self, recipe: &str) -> bool {
        self.physical.variable_results.contains_key(recipe)
            || self
                .recipe_output_stats(recipe)
                .is_some_and(|s| s.var_per_craft > 1e-9)
    }

    pub(crate) fn filter_count(&self, name: &str) -> usize {
        self.inserters
            .as_ref()
            .and_then(|a| a.get(name))
            .map_or(0, |a| a.filters)
    }
    pub(crate) fn waits_for_hand(&self, name: &str) -> bool {
        self.inserters
            .as_ref()
            .and_then(|c| c.get(name))
            .is_some_and(|i| i.waits)
    }

    pub(crate) fn can_filter(&self, name: &str) -> bool {
        self.inserters
            .as_ref()
            .and_then(|arms| arms.get(name))
            .is_some_and(|a| a.filters > 0)
    }

    pub(crate) fn cleanup_arm(&self, filters: usize) -> Option<&str> {
        if !self.cleanup_chest || filters == 0 {
            return None;
        }
        self.inserters
            .as_ref()?
            .iter()
            .filter(|(_, arm)| arm.reach == 1 && arm.filters >= filters && arm.max_stack == 1)
            .max_by_key(|(name, arm)| (arm.bulk, (arm.rotation * 1e6) as u64, *name))
            .map(|(name, _)| name.as_str())
    }

    pub(crate) fn spoil_result(&self, item: &str) -> Option<&str> {
        self.physical
            .spoil_results
            .get(item.split('@').next()?)
            .map(String::as_str)
    }

    pub(crate) fn spoils_without_item(&self, item: &str) -> bool {
        self.spoil_ticks(item).is_some() && self.spoil_result(item).is_none()
    }

    pub fn spoil_ticks(&self, item: &str) -> Option<u64> {
        self.physical
            .spoil_ticks
            .get(item.split('@').next()?)
            .copied()
    }

    pub fn recipe_catalysts(&self, recipe: &str) -> &[String] {
        self.physical
            .recipe_catalysts
            .get(recipe)
            .map(Vec::as_slice)
            .unwrap_or(&[])
    }

    pub fn recipe_fluid_catalysts(&self, recipe: &str) -> &[String] {
        self.physical
            .recipe_fluid_catalysts
            .get(recipe)
            .map(Vec::as_slice)
            .unwrap_or(&[])
    }

    /// Resolve exact input `FluidPortDef` honoring Factorio 2.0/2.1 `fluidbox_index`
    /// (e.g. `basic-oil-processing`: `crude-oil` -> `fluidbox_index = 2` -> port 1).
    pub fn input_port_for_recipe(
        &self,
        entity: &str,
        recipe: &str,
        fluid: &str,
        fallback_idx: usize,
    ) -> Option<&FluidPortDef> {
        let index = self
            .recipe_ports(entity, recipe, fluid, FluidPortKind::Input, fallback_idx)
            .into_iter()
            .next()?;
        self.ports_for(entity).get(index)
    }

    /// Resolve exact output `FluidPortDef` honoring Factorio 2.0/2.1 `fluidbox_index`
    /// (e.g. `basic-oil-processing`: `petroleum-gas` -> `fluidbox_index = 3` -> port 2).
    pub fn output_port_for_recipe(
        &self,
        entity: &str,
        recipe: &str,
        fluid: &str,
        fallback_idx: usize,
    ) -> Option<&FluidPortDef> {
        let index = self
            .recipe_ports(entity, recipe, fluid, FluidPortKind::Output, fallback_idx)
            .into_iter()
            .next()?;
        self.ports_for(entity).get(index)
    }

    pub fn output_ports(&self, entity_name: &str) -> Vec<&FluidPortDef> {
        self.ports_for(entity_name)
            .iter()
            .filter(|p| matches!(p.kind, FluidPortKind::Output | FluidPortKind::InputOutput))
            .collect()
    }
}

/// Rotate a relative coordinate `(x, y)` clockwise by `dir` (North=0°, East=90°, South=180°, West=270°).
pub fn rotate_offset(pos: (f64, f64), dir: Direction) -> (f64, f64) {
    let (x, y) = pos;
    match dir {
        Direction::North => (x, y),
        Direction::East => (-y, x),
        Direction::South => (-x, -y),
        Direction::West => (y, -x),
    }
}

/// Rotate a cardinal direction clockwise by `entity_dir`.
pub fn rotate_direction(port_dir: Direction, entity_dir: Direction) -> Direction {
    let sum = (port_dir.as_u8() + entity_dir.as_u8()) % 16;
    Direction::from_u8(sum).unwrap_or(Direction::North)
}

/// Compute the exact external tile `(tx, ty)` and outward direction where a `pipe` or
/// `pipe-to-ground` must sit to connect to `port` on a machine placed at top-left `(mx, my)`
/// with footprint `(mw, mh)` and orientation `entity_dir`.
pub fn external_pipe_tile(
    mx: i32,
    my: i32,
    mw: i32,
    mh: i32,
    entity_dir: Direction,
    port: &FluidPortDef,
) -> ((i32, i32), Direction) {
    let cx = mx as f64 + mw as f64 / 2.0;
    let cy = my as f64 + mh as f64 / 2.0;
    let (rx, ry) = rotate_offset(port.position, entity_dir);
    let out_dir = rotate_direction(port.direction, entity_dir);
    let (dx, dy) = out_dir.delta();
    let wx = cx + rx + dx as f64;
    let wy = cy + ry + dy as f64;
    let tx = (wx - 0.5).round() as i32;
    let ty = (wy - 0.5).round() as i32;
    ((tx, ty), out_dir)
}

/// Mirror a relative coordinate `(x, y)` horizontally across the Y-axis (`(-x, y)`),
/// matching Factorio 2.0/2.1 entity `mirror = true` in North orientation before rotation.
pub fn mirror_offset(pos: (f64, f64)) -> (f64, f64) {
    (-pos.0, pos.1)
}

/// Mirror a cardinal direction horizontally (`East <-> West`, `North`/`South` unchanged).
pub fn mirror_direction(dir: Direction) -> Direction {
    match dir {
        Direction::East => Direction::West,
        Direction::West => Direction::East,
        other => other,
    }
}

/// Compute the exact external pipe tile `(tx, ty)` and outward direction for a fluid port,
/// supporting optional Factorio 2.0/2.1 horizontal `mirrored` flag.
pub fn external_pipe_tile_mirrored(
    mx: i32,
    my: i32,
    mw: i32,
    mh: i32,
    entity_dir: Direction,
    mirrored: bool,
    port: &FluidPortDef,
) -> ((i32, i32), Direction) {
    let base_pos = if mirrored {
        mirror_offset(port.position)
    } else {
        port.position
    };
    let base_dir = if mirrored {
        mirror_direction(port.direction)
    } else {
        port.direction
    };
    let cx = mx as f64 + mw as f64 / 2.0;
    let cy = my as f64 + mh as f64 / 2.0;
    let (rx, ry) = rotate_offset(base_pos, entity_dir);
    let out_dir = rotate_direction(base_dir, entity_dir);
    let (dx, dy) = out_dir.delta();
    let wx = cx + rx + dx as f64;
    let wy = cy + ry + dy as f64;
    let tx = (wx - 0.5).round() as i32;
    let ty = (wy - 0.5).round() as i32;
    ((tx, ty), out_dir)
}

#[test]
fn direct_drop_uses_each_prototypes_vector_before_rounding() {
    use Direction::*;
    let ports = FluidPortRegistry::from_raw_dump(&serde_json::json!({
        "furnace": {
            "sifter": {"vector_to_place_result": [0.3, -2.1]},
            "recycler": {}
        },
        "assembling-machine": {
            "separator": {"vector_to_place_result": {"x": -0.3, "y": -3.2}}
        }
    }));
    let tile = |name, dir| ports.direct_drop_tile(name, (-1., -2.), dir);
    assert_eq!(tile("sifter", North), Some((-1, -5)));
    assert_eq!(tile("sifter", East), Some((1, -2)));
    assert_eq!(tile("sifter", South), Some((-2, 0)));
    assert_eq!(tile("sifter", West), Some((-4, -3)));
    assert_eq!(tile("separator", East), Some((2, -3)));
    assert_eq!(tile("recycler", East), None);
}

#[cfg(test)]
mod tests {
    use super::{FluidPortRegistry, output_distribution};
    use crate::TechBonuses;
    use serde_json::json;

    #[test]
    fn scripted_overload_is_independent_of_the_transmission_profile() {
        let mut dump = json!({"beacon":{"modded-field":{"profile":[1.,0.]}}});
        assert_eq!(
            FluidPortRegistry::from_raw_dump(&dump).receiver_limit(),
            None
        );
        dump["virtual-signal"] = json!({"se-beacon-overload":{}});
        assert_eq!(
            FluidPortRegistry::from_raw_dump(&dump).receiver_limit(),
            Some(1)
        );
    }

    #[test]
    fn direct_contacts_move_a_full_hand_in_one_swing() {
        let ports = FluidPortRegistry::from_raw_dump(&json!({
            "inserter": {"test-arm": {
                "pickup_position": [0, -1], "insert_position": [0, 1],
                "energy_source": {"type": "electric"},
                "rotation_speed": 0.04, "extension_speed": 0.1,
            }}
        }));
        let tech = TechBonuses {
            inserter_stack_size_bonus: 2,
            ..Default::default()
        };
        let rate = ports.direct_arm_rate("test-arm", tech, None);
        assert_eq!(rate, 180. / 26.);
        assert!(rate > ports.arm_rate("test-arm", tech));
        let boosted = ports.at_inserter_speed(2.5);
        assert_eq!(boosted.direct_arm_rate("test-arm", tech, Some(1)), 6.);
        assert_eq!(boosted.direct_arm_rate("test-arm", tech, None), 18.);
    }

    #[test]
    fn moving_pickup_accounts_for_lane_pitch_after_the_first_item() {
        let ports = FluidPortRegistry::from_raw_dump(&json!({
            "inserter": {"test-arm": {
                "pickup_position": [0, -2], "insert_position": [0, 2],
                "energy_source": {"type": "electric"},
                "rotation_speed": 0.02, "extension_speed": 0.05,
            }}
        }));
        let tech = TechBonuses {
            inserter_stack_size_bonus: 2,
            ..Default::default()
        };
        let rate = |limit, speed| {
            ports
                .moving_lane_rate("test-arm", tech, limit, speed)
                .unwrap()
        };
        let boosted = ports.at_inserter_speed(1.75);
        let checked = boosted.at_inserter_speed(1.75);
        let single = ports.arm_rate_with_limit("test-arm", tech, Some(1));
        let faster = checked.arm_rate_with_limit("test-arm", tech, Some(1));
        assert!(faster > single);
        assert_eq!(
            faster,
            boosted.arm_rate_with_limit("test-arm", tech, Some(1))
        );
        assert_eq!(faster, crate::catalog::arm_throughput(0.035, 0.0875, 1));
        assert_eq!(
            checked.arm_rate("test-arm", tech),
            crate::catalog::arm_throughput(0.035, 0.0875, 3)
        );
        let cycle = 60. / single;
        assert_eq!(rate(Some(1), 15.), single);
        // A 15/s belt delivers a new item to either lane every eight ticks.
        assert!((rate(None, 15.) - 180. / (cycle + 16.)).abs() < 1e-9);
        assert!((rate(Some(2), 30.) - 120. / (cycle + 4.)).abs() < 1e-9);
        assert!(rate(None, 15.) < rate(None, 30.));
        assert!(rate(None, 30.) < ports.arm_rate("test-arm", tech));
        assert_eq!(ports.moving_lane_rate("unavailable", tech, None, 15.), None);
    }

    #[test]
    fn constant_belt_load_does_not_imply_constant_supply() {
        let roll = |a, b| {
            json!({"results":[
                {"name":a,"amount":1,"shared_probability":{"min":0.0,"max":0.5}},
                {"name":b,"amount":1,"shared_probability":{"min":0.5,"max":1.0}}
            ]})
        };
        let ports = FluidPortRegistry::from_raw_dump(&json!({"recipe":{
            "separate":roll("dark","light"),"same":roll("ore","ore")
        }}));
        assert_eq!(
            ports.recipe_output_stats("separate").unwrap().var_per_craft,
            0.
        );
        assert!(ports.stochastic("separate"));
        let stats = ports.variable_results("separate").unwrap();
        assert_eq!(stats["dark"].var_per_craft, 0.25);
        assert_eq!(stats["light"].mean_per_craft, 0.5);
        assert!(!ports.stochastic("same"));
        assert!(!ports.stochastic("absent"));
    }

    #[test]
    fn fractional_products_and_shared_intervals_contribute_to_belt_load() {
        let coin = json!({"amount":0,"extra_count_fraction":0.5});
        let stats = output_distribution(&[coin.clone(), coin, json!({"amount":1})]);
        assert_eq!((stats.mean_per_craft, stats.var_per_craft), (2.0, 0.5));
        let extra = json!({"amount":2,"probability":0.5,"extra_count_fraction":0.5});
        let stats = output_distribution(&[extra]);
        assert_eq!((stats.mean_per_craft, stats.var_per_craft), (1.5, 1.25));
        let a = json!({"amount":1,"shared_probability":{"min":0.0,"max":0.5}});
        let b = json!({"amount":1,"shared_probability":{"min":0.5,"max":1.0}});
        let exclusive = output_distribution(&[a.clone(), b]);
        assert_eq!(
            (exclusive.mean_per_craft, exclusive.var_per_craft),
            (1.0, 0.0)
        );
        assert_eq!(output_distribution(&[a.clone(), a]).var_per_craft, 1.0);
    }
}
