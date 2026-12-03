//! Exact prototype `fluid_boxes` parser from Factorio 2.1 `data-raw-dump.json`.
//!
//! Computes exact external pipe connection tile coordinates for any vanilla, Space Age,
//! or modded crafting machine (`assembling-machine`, `chemical-plant`, `oil-refinery`,
//! `foundry`, `electromagnetic-plant`, `cryogenic-plant`, `biochamber`, etc.).

use std::collections::HashMap;

use serde::{Deserialize, Serialize};

use crate::schema::Direction;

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
}

#[derive(Debug, Clone, Default)]
pub struct FluidPortRegistry {
    ports: HashMap<String, Vec<FluidPortDef>>,
    inserters: Option<std::collections::BTreeMap<String, InserterSpec>>,
    underground_pipe_span: Option<i32>,
    pipeline_extent: Option<i32>,
    recycler_drop_offset: Option<(f64, f64)>,
    recipe_stats: HashMap<String, RecipeOutputStats>,
    spoil_ticks: HashMap<String, u64>,
    recipe_catalysts: HashMap<String, Vec<String>>,
    recipe_fluid_catalysts: HashMap<String, Vec<String>>,
    recipe_fluid_in_indices: HashMap<String, HashMap<String, usize>>,
    recipe_fluid_out_indices: HashMap<String, HashMap<String, usize>>,
}

impl FluidPortRegistry {
    /// Parse all `fluid_boxes` definitions directly from raw Factorio `data-raw-dump.json`.
    pub fn from_raw_dump(dump: &serde_json::Value) -> Self {
        let mut ports = HashMap::new();
        let categories = ["assembling-machine", "furnace", "boiler", "generator"];
        for cat in categories {
            let Some(table) = dump.get(cat).and_then(|v| v.as_object()) else {
                continue;
            };
            for (name, proto) in table {
                let Some(fbs) = proto.get("fluid_boxes").and_then(|v| v.as_array()) else {
                    continue;
                };
                let mut list = Vec::new();
                for fb in fbs {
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
                        let dir_num = conn.get("direction").and_then(|v| v.as_u64()).unwrap_or(0) as u8;
                        let Some(direction) = Direction::from_u8(dir_num) else {
                            continue;
                        };
                        let pos = if let Some(arr) = conn.get("position").and_then(|v| v.as_array()) {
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
                            list.push(FluidPortDef {
                                kind,
                                position,
                                direction,
                            });
                        }
                    }
                }
                if !list.is_empty() {
                    ports.insert(name.clone(), list);
                }
            }
        }
        // Parse exact per-craft solid item output (mean, variance) from recipe results
        // (supports both independent `probability` and Factorio 2.1 `shared_probability`!).
        let mut recipe_stats = HashMap::new();
        if let Some(recipes) = dump.get("recipe").and_then(|v| v.as_object()) {
            for (rname, rproto) in recipes {
                let Some(results) = rproto.get("results").and_then(|v| v.as_array()) else {
                    continue;
                };
                let mut indep_mean = 0.0f64;
                let mut indep_var = 0.0f64;
                let mut shared_mean = 0.0f64;
                let mut shared_second_moment = 0.0f64;

                for res in results {
                    let rtype = res.get("type").and_then(|v| v.as_str()).unwrap_or("item");
                    if rtype != "item" {
                        continue;
                    }
                    let (ea, var_a) = if let Some(amt) = res.get("amount").and_then(|v| v.as_f64()) {
                        (amt, 0.0)
                    } else {
                        let lo = res.get("amount_min").and_then(|v| v.as_f64()).unwrap_or(1.0);
                        let hi = res.get("amount_max").and_then(|v| v.as_f64()).unwrap_or(lo);
                        let m = 0.5 * (lo + hi);
                        let n = (hi - lo + 1.0).max(1.0);
                        let v = (n * n - 1.0) / 12.0;
                        (m, v)
                    };
                    if let Some(sp) = res.get("shared_probability").and_then(|v| v.as_object()) {
                        let lo = sp.get("min").and_then(|v| v.as_f64()).unwrap_or(0.0);
                        let hi = sp.get("max").and_then(|v| v.as_f64()).unwrap_or(0.0);
                        let p = (hi - lo).clamp(0.0, 1.0);
                        shared_mean += p * ea;
                        shared_second_moment += p * (var_a + ea * ea);
                    } else {
                        let p = res.get("probability").and_then(|v| v.as_f64()).unwrap_or(1.0).clamp(0.0, 1.0);
                        indep_mean += p * ea;
                        indep_var += p * var_a + p * (1.0 - p) * ea * ea;
                    }
                }
                let shared_var = (shared_second_moment - shared_mean * shared_mean).max(0.0);
                recipe_stats.insert(
                    rname.clone(),
                    RecipeOutputStats {
                        mean_per_craft: indep_mean + shared_mean,
                        var_per_craft: indep_var + shared_var,
                    },
                );
            }
        }

        // Parse item `spoil_ticks` (for Gleba spoilage transit minimization!).
        let mut spoil_ticks = HashMap::new();
        for cat in ["item", "tool", "capsule", "ammo"] {
            if let Some(table) = dump.get(cat).and_then(|v| v.as_object()) {
                for (iname, iproto) in table {
                    if let Some(ticks) = iproto.get("spoil_ticks").and_then(|v| v.as_u64())
                        && ticks > 0
                    {
                        spoil_ticks.insert(iname.clone(), ticks);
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
                let mut f_in_map = HashMap::new();
                let mut f_in_seq = 0usize;
                if let Some(ings) = rproto.get("ingredients").and_then(|v| v.as_array()) {
                    for ing in ings {
                        let ty = ing.get("type").and_then(|v| v.as_str()).unwrap_or("item");
                        if let Some(n) = ing.get("name").and_then(|v| v.as_str()) {
                            if ty == "item" {
                                ing_items.insert(n.to_string());
                            } else if ty == "fluid" {
                                ing_fluids.insert(n.to_string());
                                let fb_idx = ing
                                    .get("fluidbox_index")
                                    .and_then(|v| v.as_u64())
                                    .map(|v| (v as usize).saturating_sub(1))
                                    .unwrap_or(f_in_seq);
                                f_in_map.insert(n.to_string(), fb_idx);
                                f_in_seq += 1;
                            }
                        }
                    }
                }
                let mut cats = Vec::new();
                let mut f_cats = Vec::new();
                let mut f_out_map = HashMap::new();
                let mut f_out_seq = 0usize;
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
                                let fb_idx = res
                                    .get("fluidbox_index")
                                    .and_then(|v| v.as_u64())
                                    .map(|v| (v as usize).saturating_sub(1))
                                    .unwrap_or(f_out_seq);
                                f_out_map.insert(n.to_string(), fb_idx);
                                f_out_seq += 1;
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
                            },
                        ))
                    })
                    .collect()
            });
        Self {
            inserters: Some(inserters.unwrap_or_default()),
            pipeline_extent: dump
                .pointer("/utility-constants/default/default_pipeline_extent")
                .and_then(|v| v.as_i64())
                .and_then(|n| i32::try_from(n).ok()),
            underground_pipe_span: dump
                .pointer("/pipe-to-ground/pipe-to-ground/fluid_box/pipe_connections")
                .and_then(|v| v.as_array())
                .into_iter()
                .flatten()
                .find_map(|p| p["max_underground_distance"].as_u64())
                .and_then(|n| i32::try_from(n).ok()),
            recycler_drop_offset: dump
                .pointer("/furnace/recycler/vector_to_place_result")
                .and_then(|v| Some((v.get(0)?.as_f64()?, v.get(1)?.as_f64()?))),
            ports,
            recipe_stats,
            spoil_ticks,
            recipe_catalysts,
            recipe_fluid_catalysts,
            recipe_fluid_in_indices,
            recipe_fluid_out_indices,
        }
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

    pub(crate) fn arm<'a>(&'a self, reach: i32, preferred: &'a str) -> Option<&'a str> {
        if self.inserter_reach(preferred) == Some(reach) {
            return Some(preferred);
        }
        self.inserters
            .as_ref()?
            .iter()
            .filter(|(_, v)| v.reach == reach)
            .max_by(|a, b| {
                a.1.rotation
                    .total_cmp(&b.1.rotation)
                    .then_with(|| b.0.cmp(a.0))
            })
            .map(|(name, _)| name.as_str())
    }

    /// Restrict the selection to entities reachable in the exporting project.
    pub fn retain_available_inserters(
        &mut self,
        store: &metatorio_data::store::PrototypeStore,
        access: &metatorio_core::accessibility::Accessibility,
    ) {
        if let Some(catalog) = &mut self.inserters {
            // Some mod entity types are only represented by their placement item in the typed store.
            let placeable: std::collections::HashSet<_> = store
                .group(metatorio_data::store::PrototypeGroup::Item)
                .filter(|item| access.is_item_accessible(&item.name))
                .filter_map(|item| item.component::<metatorio_data::ItemComponent>())
                .map(|item| item.place_result.as_str())
                .collect();
            catalog.retain(|name, _| {
                placeable.contains(name.as_str())
                    && (store.entity(name).is_none()
                        || access.is_accessible(
                            &metatorio_core::accessibility::Accessible::Entity(name.clone()),
                        ))
            });
        }
    }

    pub(crate) fn row_arm<'a>(&'a self, width: i32, preferred: &'a str) -> Option<(&'a str, i32)> {
        if let Some(reach) = self.inserter_reach(preferred)
            && (2..=width).contains(&reach)
        {
            return Some((preferred, reach));
        }
        (2..=width).find_map(|n| self.arm(n, preferred).map(|name| (name, n)))
    }

    // Base hand size of one. Budget two half-turns, a tile of extension travel
    // and time to acquire an item on a moving belt; no capacity research assumed.
    pub(crate) fn arm_rate(&self, name: &str) -> f64 {
        let spec = self.inserters.as_ref().and_then(|c| c.get(name));
        let rotation = spec.map_or(0.02, |s| s.rotation);
        let extension = spec.map_or(0.05, |s| s.extension).max(1e-6);
        60.0 / (2.0 * (0.5 / rotation).ceil() + (1.0 / extension).ceil() + 8.0)
    }

    pub(crate) fn pipeline_extent(&self) -> i32 {
        self.pipeline_extent.unwrap_or(320)
    }

    pub(crate) fn underground_pipe_span(&self) -> i32 {
        self.underground_pipe_span.unwrap_or(10)
    }

    pub(crate) fn underground_pipe_span_for(&self, _name: &str) -> Option<i32> {
        self.underground_pipe_span
    }

    pub(crate) fn recycler_drop_offset(&self) -> (f64, f64) {
        self.recycler_drop_offset.unwrap_or((-0.35, -2.3))
    }

    pub fn ports_for(&self, entity_name: &str) -> &[FluidPortDef] {
        self.ports.get(entity_name).map(Vec::as_slice).unwrap_or(&[])
    }

    pub fn input_ports(&self, entity_name: &str) -> Vec<&FluidPortDef> {
        self.ports_for(entity_name)
            .iter()
            .filter(|p| matches!(p.kind, FluidPortKind::Input | FluidPortKind::InputOutput))
            .collect()
    }


    pub fn recipe_output_stats(&self, recipe: &str) -> Option<RecipeOutputStats> {
        self.recipe_stats.get(recipe).copied()
    }

    pub fn spoil_ticks(&self, item: &str) -> Option<u64> {
        self.spoil_ticks.get(item).copied()
    }

    pub fn recipe_catalysts(&self, recipe: &str) -> &[String] {
        self.recipe_catalysts.get(recipe).map(Vec::as_slice).unwrap_or(&[])
    }

    pub fn recipe_fluid_catalysts(&self, recipe: &str) -> &[String] {
        self.recipe_fluid_catalysts.get(recipe).map(Vec::as_slice).unwrap_or(&[])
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
        let ports = self.input_ports(entity);
        let idx = self
            .recipe_fluid_in_indices
            .get(recipe)
            .and_then(|m| m.get(fluid).copied())
            .unwrap_or(fallback_idx);
        ports.get(idx).copied().or_else(|| ports.get(fallback_idx).copied())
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
        let ports = self.output_ports(entity);
        let idx = self
            .recipe_fluid_out_indices
            .get(recipe)
            .and_then(|m| m.get(fluid).copied())
            .unwrap_or(fallback_idx);
        ports.get(idx).copied().or_else(|| ports.get(fallback_idx).copied())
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
    let base_pos = if mirrored { mirror_offset(port.position) } else { port.position };
    let base_dir = if mirrored { mirror_direction(port.direction) } else { port.direction };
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
