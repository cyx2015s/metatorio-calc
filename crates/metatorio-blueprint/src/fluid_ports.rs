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

#[derive(Debug, Clone, Default)]
pub struct FluidPortRegistry {
    ports: HashMap<String, Vec<FluidPortDef>>,
    recipe_stats: HashMap<String, RecipeOutputStats>,
    spoil_ticks: HashMap<String, u64>,
    recipe_catalysts: HashMap<String, Vec<String>>,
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

        // Parse catalyst items (items present in BOTH ingredients and results, e.g. pentapod-egg, kovarex).
        let mut recipe_catalysts = HashMap::new();
        if let Some(recipes) = dump.get("recipe").and_then(|v| v.as_object()) {
            for (rname, rproto) in recipes {
                let mut ing_items = std::collections::HashSet::new();
                if let Some(ings) = rproto.get("ingredients").and_then(|v| v.as_array()) {
                    for ing in ings {
                        if ing.get("type").and_then(|v| v.as_str()).unwrap_or("item") == "item"
                            && let Some(n) = ing.get("name").and_then(|v| v.as_str())
                        {
                            ing_items.insert(n.to_string());
                        }
                    }
                }
                let mut cats = Vec::new();
                if let Some(results) = rproto.get("results").and_then(|v| v.as_array()) {
                    for res in results {
                        if res.get("type").and_then(|v| v.as_str()).unwrap_or("item") == "item"
                            && let Some(n) = res.get("name").and_then(|v| v.as_str())
                            && ing_items.contains(n)
                            && !cats.iter().any(|x| x == n)
                        {
                            cats.push(n.to_string());
                        }
                    }
                }
                if !cats.is_empty() {
                    recipe_catalysts.insert(rname.clone(), cats);
                }
            }
        }

        Self { ports, recipe_stats, spoil_ticks, recipe_catalysts }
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
