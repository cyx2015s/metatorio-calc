//! Optional blueprint port labels (`constant-combinator`) and sandbox test interfaces
//! (`electric-energy-interface`, `infinity-chest`, `loader` / stacked `stack-inserter` feeders,
//! void `loader` + `infinity-chest` drains, and `infinity-pipe` fluid sources/sinks).
//!
//! Runs AFTER layout & bus compaction (`compact.rs`) so all interfaces attach directly to the
//! final folded or straight bus endpoints with zero collisions.

pub(crate) mod banks;

use std::collections::{HashMap, HashSet};

use metatorio_data::store::{PrototypeGroup, PrototypeStore};
use metatorio_data::{FluidComponent, LoaderComponent, TransportBeltConnectableComponent};

use crate::catalog::{LogisticsCatalog, entity_footprint_from_store};
use crate::extract::BusPlan;
use crate::layout::{LayoutOptions, LayoutReport};
use crate::schema::{Blueprint, BlueprintEntity, Direction, Position};


fn rotated_footprint(store: &PrototypeStore, name: &str, dir: Direction) -> (i32, i32) {
    let (w, h) = entity_footprint_from_store(store, name).unwrap_or((1, 1));
    match dir {
        Direction::East | Direction::West => (h, w),
        _ => (w, h),
    }
}

/// Resolve the matching 1x2 `loader` prototype name for a given belt speed (`items_per_sec / 480.0`)
/// directly from `PrototypeStore` (skipping 1x1 loaders such as `loader-1x1`).
pub fn resolve_loader_name(
    store: &PrototypeStore,
    belt_base_items_per_sec: f64,
    belt_name: &str,
) -> String {
    let target_speed = belt_base_items_per_sec / 480.0;
    let mut best: Option<(String, f64)> = None;
    for rec in store.group(PrototypeGroup::Entity) {
        if rec.component::<LoaderComponent>().is_none() {
            continue;
        }
        let Some(tbc) = rec.component::<TransportBeltConnectableComponent>() else {
            continue;
        };
        // Require a standard 1x2 loader footprint (skip `loader-1x1` which is 1x1 / non-blueprintable).
        if entity_footprint_from_store(store, &rec.name) != Some((1, 2)) {
            continue;
        }
        let diff = (tbc.speed - target_speed).abs();
        if best.as_ref().is_none_or(|(_, bd)| diff < *bd) {
            best = Some((rec.name.clone(), diff));
        }
    }
    if let Some((name, diff)) = best
        && diff < 0.02
    {
        return name;
    }
    match belt_name {
        "transport-belt" => "loader".to_string(),
        "fast-transport-belt" => "fast-loader".to_string(),
        "turbo-transport-belt" => "turbo-loader".to_string(),
        _ => "express-loader".to_string(),
    }
}

/// Resolve the default temperature for a fluid from `PrototypeStore` (crucial for high-temp fluids
/// such as Vulcanus `lava` whose `default_temperature` is `1500.0`).
fn fluid_default_temperature(store: &PrototypeStore, fluid_name: &str) -> f64 {
    store
        .get(PrototypeGroup::Fluid, fluid_name)
        .and_then(|r| r.component::<FluidComponent>())
        .map(|f| f.default_temperature)
        .unwrap_or(25.0)
}

/// An intended sandbox drain. Coordinates are relative to the blueprint,
/// not the world. Match each to its actual chest or pipe after import.
#[derive(Debug, Clone)]
pub struct SandboxDrain {
    pub x: i32,
    pub y: i32,
    pub resource: String,
    pub quality: String,
    pub target: bool,
    pub temperature: Option<[i32; 2]>,
}

/// A physical inlet of the test fixture. Stacked feeds divide the
/// scheduled lane rate evenly between their supply chests.
#[derive(Debug, Clone)]
pub struct SandboxSource {
    pub x: i32,
    pub y: i32,
    pub resource: String,
    pub temperature: Option<f64>,
    pub rate: f64,
}

/// Attach optional `constant-combinator` port labels and/or sandbox test I/O interfaces to `bp`.
pub fn attach_port_helpers(
    bp: &mut Blueprint,
    report: &mut LayoutReport,
    plan: &BusPlan,
    store: &PrototypeStore,
    catalog: Option<&LogisticsCatalog>,
    options: &LayoutOptions,
) -> Vec<SandboxDrain> {
    attach_with_sources(bp, report, plan, store, catalog, options).0
}

/// Also return inlet locations so a test can disable infinite supply
/// and meter the original LP budget from the very first game tick.
pub fn attach_with_sources(
    bp: &mut Blueprint,
    report: &mut LayoutReport,
    plan: &BusPlan,
    store: &PrototypeStore,
    catalog: Option<&LogisticsCatalog>,
    options: &LayoutOptions,
) -> (Vec<SandboxDrain>, Vec<SandboxSource>) {
    let mut drains = Vec::new();
    let mut sources = Vec::new();
    if !options.include_port_labels && !options.include_sandbox_io {
        return (drains, sources);
    }

    let mut next_id = bp
        .entities
        .iter()
        .map(|e| e.entity_number)
        .max()
        .unwrap_or(0)
        + 1;

    // Build tile occupancy map from current entities using PrototypeStore footprints.
    let mut occupied: HashSet<(i32, i32)> = HashSet::new();
    let mut belt_dir_at: HashMap<(i32, i32), Direction> = HashMap::new();
    let mut poles: Vec<(u32, f64, f64, i32, i32)> = Vec::new();
    let mut min_x = report.bounding_box.0;
    let mut min_y = report.bounding_box.1;
    let mut max_x = report.bounding_box.2;
    let mut max_y = report.bounding_box.3;

    let pole_footprint = entity_footprint_from_store(store, &options.pole_name)
        .unwrap_or_else(|| options.pole_size());
    let pole_wire_reach = options.pole_wire_reach;
    let pole_supply_radius = (options.pole_supply_radius as f64).max(2.0);

    let spec = options.effective_belt_spec();
    for e in &bp.entities {
        let d = e
            .direction
            .and_then(Direction::from_u8)
            .unwrap_or(Direction::North);
        let (w, h) = rotated_footprint(store, &e.name, d);
        let tx0 = (e.position.x - w as f64 / 2.0).round() as i32;
        let ty0 = (e.position.y - h as f64 / 2.0).round() as i32;
        for dx in 0..w {
            for dy in 0..h {
                occupied.insert((tx0 + dx, ty0 + dy));
            }
        }
        if e.name == spec.belt_name || e.name == spec.underground_name
            || e.name.ends_with("transport-belt") || e.name.ends_with("underground-belt")
        {
            // An omitted direction is North in blueprint JSON.
            belt_dir_at.insert((tx0, ty0), d);
        }
        if e.name == options.pole_name {
            poles.push((e.entity_number, e.position.x, e.position.y, tx0, ty0));
        }
    }

    let mut push_ent = |bp: &mut Blueprint,
                        occupied: &mut HashSet<(i32, i32)>,
                        name: &str,
                        tx: i32,
                        ty: i32,
                        w: i32,
                        h: i32,
                        dir: Option<Direction>,
                        customize: Box<dyn FnOnce(&mut BlueprintEntity)>|
     -> Option<u32> {
        for dx in 0..w {
            for dy in 0..h {
                if occupied.contains(&(tx + dx, ty + dy)) {
                    return None;
                }
            }
        }
        let id = next_id;
        next_id += 1;
        for dx in 0..w {
            for dy in 0..h {
                occupied.insert((tx + dx, ty + dy));
            }
        }
        min_x = min_x.min(tx);
        min_y = min_y.min(ty);
        max_x = max_x.max(tx + w - 1);
        max_y = max_y.max(ty + h - 1);
        let mut ent = BlueprintEntity {
            entity_number: id,
            name: name.to_string(),
            position: Position {
                x: tx as f64 + w as f64 / 2.0,
                y: ty as f64 + h as f64 / 2.0,
            },
            direction: dir.map(Direction::as_u8),
            mirror: None,
            quality: None,
            recipe: None,
            recipe_quality: None,
            io_type: None,
            input_priority: None,
            output_priority: None,
            filter: None,
            use_filters: None,
            override_stack_size: None,
            filters: Vec::new(),
            items: Vec::new(),
            infinity_settings: None,
            control_behavior: None,
        };
        customize(&mut ent);
        bp.entities.push(ent);
        Some(id)
    };

    let eff_stack = options.belt_stack_size.max(1);
    let base_belt_ips = spec.items_per_sec / (eff_stack as f64);
    let loader_name = resolve_loader_name(store, base_belt_ips, &spec.belt_name);
    let stack_arm_name = options
        .output_inserter_name
        .clone()
        .unwrap_or_else(|| "stack-inserter".to_string());
    let stack_arm_rate = catalog
        .and_then(|c| c.inserters.iter().find(|i| i.name == stack_arm_name))
        .map(|i| i.estimated_items_per_sec)
        .unwrap_or(28.0);

    let ends = report.terminals(plan);

    // Pre-count stacked external item feeds so all feeder banks sit strictly West of every
    // vertical `route_x` lane (eliminating cross-item belt collisions) with 7-tile vertical pitch
    // and top+bottom pole rows (100% power coverage on both inserter rows!).
    let total_stacked_feeds = if options.include_sandbox_io && eff_stack > 1 {
        ends.items.iter().filter(|p| p.input.is_some())
            .count() as i32
    } else {
        0
    };
    // A folded return can extend west of the input (x = 0). Its
    // machines, power lines and west-facing drains must all be east
    // of the vertical supply runs. A drain and label need four tiles.
    let rightmost_route_x = report.bounding_box.0.min(0) - 5;
    let stacked_banks_x_right = rightmost_route_x - 1 - total_stacked_feeds * 2;
    let mut next_stacked_y = report.bounding_box.1.min(-4) - 7;
    let mut stacked_feeder_idx = 0i32;
    let mut local = if total_stacked_feeds > 0 {
        banks::banks(plan, report, pole_footprint.1)
    } else {
        Default::default()
    };
    let mut feeder_poles = Vec::new();
    let mut lanes: Vec<_> = report.bus_item_lanes.iter().zip(ends.items).collect();
    if total_stacked_feeds > 0 {
        if report.dense {
            let north = lanes.iter().filter_map(|(lane, t)| {
                (t.input.is_some() && lane.direction == Direction::South.as_u8())
                    .then(|| lane.path.first().copied().unwrap_or((lane.x_start, lane.y)))
            });
            local.extend(banks::north(north, next_stacked_y, pole_footprint.1));
        }
        // With deeper terminals first, each Eastbound tail passes below later
        // feeders instead of crossing their Southbound belts.
        lanes.sort_by_key(|(lane, _)| {
            std::cmp::Reverse(lane.path.first().map_or(lane.y, |tile| tile.1))
        });
    }

    // 2. Item Bus Inputs (West) & Drains (East / folded terminal).
    for (lane, terminal) in lanes {
        let base_item = lane.item.split('@').next().unwrap_or(&lane.item);
        let quality = lane.item.split('@').nth(1).unwrap_or("normal");
        let start_tile = lane.path.first().copied().unwrap_or((lane.x_start, lane.y));
        let end_tile = lane.path.last().copied().unwrap_or((lane.x_end, lane.y));

        // 2A. External item feed. Stacked fixtures can use west or north entries.
        if let Some(rate) = terminal.input {
            let (sx, sy) = start_tile;
            let travel = if report.dense {
                Direction::from_u8(lane.direction).unwrap_or(Direction::East)
            } else {
                Direction::East
            };
            let (dx, dy) = travel.opposite().delta();
            let mut stacked_label_pos: Option<(i32, i32)> = None;
            if options.include_sandbox_io {
                if eff_stack <= 1 {
                    // The two loader tiles point inward from the chest.
                    let item_s = base_item.to_string();
                    let qual_s = quality.to_string();
                    // The supply chest is not part of the factory's buffer.
                    // Keep the metered input fresh even when the gate closes.
                    sources.push(SandboxSource {
                        x: sx + 3 * dx,
                        y: sy + 3 * dy,
                        resource: format!("item:{}", lane.item),
                        temperature: None,
                        rate,
                    });
                    let count = if report.metered_inputs.iter().any(|m| m.item == lane.item) {
                        1
                    } else {
                        200
                    };
                    let _ = push_ent(
                        bp,
                        &mut occupied,
                        "infinity-chest",
                        sx + 3 * dx,
                        sy + 3 * dy,
                        1,
                        1,
                        None,
                        Box::new(move |e| {
                            e.infinity_settings = Some(serde_json::json!({
                                "remove_unfiltered_items": false,
                                "filters": [{
                                    "name": item_s,
                                    "quality": qual_s,
                                    "count": count,
                                    "mode": "at-least",
                                    "index": 1
                                }]
                            }));
                        }),
                    );
                    let _ = push_ent(
                        bp,
                        &mut occupied,
                        &loader_name,
                        sx + dx + dx.min(0),
                        sy + dy + dy.min(0),
                        1 + dx.abs(),
                        1 + dy.abs(),
                        Some(travel),
                        Box::new(|e| {
                            e.io_type = Some("output".to_string());
                        }),
                    );
                } else {
                    // Stacked belt (`eff_stack > 1`): vanilla loaders only output 1 layer!
                    // Build a dedicated West feeder bank using `infinity-chest` + `stack-inserter` pairs
                    // conservatively sized from `InserterSpec.estimated_items_per_sec` feeding BOTH lanes,
                    // with a properly bridged pole chain powering every arm!
                    let needed_per_lane = (rate / 2.0).max(base_belt_ips * 0.5);
                    let arms_per_lane =
                        ((needed_per_lane / (stack_arm_rate * 0.65)).ceil() as i32).clamp(2, 6);
                    let bank = local.get(&(sx,sy)).copied().unwrap_or_else(|| {
                        let turn = rightmost_route_x - (total_stacked_feeds - 1 - stacked_feeder_idx).max(0) * 2;
                        let b = banks::Bank{y:next_stacked_y,turn,right:stacked_banks_x_right.min(turn-2)};
                        next_stacked_y -= 5 + 2*pole_footprint.1;
                        stacked_feeder_idx += 1;
                        b
                    });
                    let bank_x0 = bank.start(arms_per_lane);
                    let bank_y = bank.y;
                    stacked_label_pos = Some((bank_x0 - 1, bank_y));
                    bank.path(arms_per_lane,(sx,sy),|(x,y),dir|{
                        let _ = push_ent(bp,&mut occupied,&spec.belt_name,x,y,1,1,Some(dir),Box::new(|_|{}));
                    });
                    // North & South rows of `infinity-chest` + `stack-inserter` dropping onto `bank_y` belt!
                    for i in 0..arms_per_lane {
                        let ax = bank_x0 + i;
                        for (chest_y, ins_y, ins_dir) in [
                            (bank_y - 2, bank_y - 1, Direction::North),
                            (bank_y + 2, bank_y + 1, Direction::South),
                        ] {
                            sources.push(SandboxSource {
                                x:ax,y:chest_y,resource:format!("item:{}",lane.item),
                                temperature:None,rate:rate / f64::from(2 * arms_per_lane),
                            });
                            let item_s = base_item.to_string();
                            let qual_s = quality.to_string();
                            let _ = push_ent(
                                bp,
                                &mut occupied,
                                "infinity-chest",
                                ax,
                                chest_y,
                                1,
                                1,
                                None,
                                Box::new(move |e| {
                                    e.infinity_settings = Some(serde_json::json!({
                                        "remove_unfiltered_items": false,
                                        "filters": [{
                                            "name": item_s,
                                            "quality": qual_s,
                                            "count": 200,
                                            "mode": "at-least",
                                            "index": 1
                                        }]
                                    }));
                                }),
                            );
                            let _ = push_ent(
                                bp,
                                &mut occupied,
                                &stack_arm_name,
                                ax,
                                ins_y,
                                1,
                                1,
                                Some(ins_dir),
                                Box::new(|_| {}),
                            );
                        }
                    }
                    // Power BOTH North (`bank_y - 1`) and South (`bank_y + 1`) inserter rows + bridge to grid!
                    let (pw, ph) = pole_footprint;
                    let pole_step = ((pole_supply_radius * 2.0).floor() as i32 - 1).max(3);
                    for &pole_y in &[bank_y - 2 - ph, bank_y + 3] {
                        let mut px = bank_x0;
                        while px <= bank_x0 + arms_per_lane {
                            if let Some(pid) = push_ent(
                                bp,
                                &mut occupied,
                                &options.pole_name,
                                px,
                                pole_y,
                                pw,
                                ph,
                                None,
                                Box::new(|_| {}),
                            ) {
                                let cx = px as f64 + pw as f64 / 2.0;
                                let cy = pole_y as f64 + ph as f64 / 2.0;
                                feeder_poles.push((pid, cx, cy, px, pole_y));
                            }
                            px += pole_step;
                        }
                    }
                }
            }
            if options.include_port_labels {
                let (lx, ly) = stacked_label_pos.unwrap_or_else(|| {
                    let distance = if options.include_sandbox_io { 4 } else { 1 };
                    (sx + distance * dx, sy + distance * dy)
                });
                let cb = make_combinator_signal("item", base_item, quality, rate);
                let _ = push_ent(
                    bp,
                    &mut occupied,
                    "constant-combinator",
                    lx,
                    ly,
                    1,
                    1,
                    None,
                    Box::new(move |e| e.control_behavior = Some(cb)),
                );
            }
        }

        // 2B. Terminal item drain (targets, overflows, terrain demands) — works for ANY stack size via vanilla loader!
        if let Some(rate) = terminal.output {
            let (ex, ey) = end_tile;
            let term_dir = belt_dir_at
                .get(&(ex, ey))
                .copied()
                .or_else(|| Direction::from_u8(lane.direction))
                .unwrap_or(Direction::East);
            let (dx, dy) = term_dir.delta();
            if options.include_sandbox_io {
                let (lw, lh, lx, ly, cx, cy) = match term_dir {
                    Direction::East => (2, 1, ex + 1, ey, ex + 3, ey),
                    Direction::West => (2, 1, ex - 2, ey, ex - 3, ey),
                    Direction::South => (1, 2, ex, ey + 1, ex, ey + 3),
                    Direction::North => (1, 2, ex, ey - 2, ex, ey - 3),
                };
                // Record even an obstructed drain so the test cannot
                // accidentally credit a different infinity chest instead.
                drains.push(SandboxDrain {
                    x: cx,
                    y: cy,
                    resource: base_item.to_owned(),
                    temperature: None,
                    quality: quality.to_owned(),
                    target: plan
                        .target_outputs
                        .iter()
                        .any(|(k, r)| *k == lane.item && *r > 0.0),
                });
                if push_ent(
                    bp,
                    &mut occupied,
                    &loader_name,
                    lx,
                    ly,
                    lw,
                    lh,
                    Some(term_dir),
                    Box::new(|e| e.io_type = Some("input".to_string())),
                )
                .is_some()
                {
                    let _ = push_ent(
                        bp,
                        &mut occupied,
                        "infinity-chest",
                        cx,
                        cy,
                        1,
                        1,
                        None,
                        Box::new(|e| {
                            e.infinity_settings = Some(serde_json::json!({
                                "remove_unfiltered_items": true
                            }));
                        }),
                    );
                }
            }
            if options.include_port_labels {
                let off = if options.include_sandbox_io { 4 } else { 1 };
                let cb = make_combinator_signal("item", base_item, quality, rate);
                let _ = push_ent(
                    bp,
                    &mut occupied,
                    "constant-combinator",
                    ex + dx * off,
                    ey + dy * off,
                    1,
                    1,
                    None,
                    Box::new(move |e| e.control_behavior = Some(cb)),
                );
            }
        }
    }

    // 3. Fluid inputs & Overflow/Demand Drains (East).
    for (fl, terminal) in report.bus_fluid_lanes.iter().zip(ends.fluids) {
        let start_tile = fl.path.first().copied().unwrap_or((fl.x_start, fl.y));
        let end_tile = fl.path.last().copied().unwrap_or((fl.x_end, fl.y));

        if let Some(rate) = terminal.input {
            let (sx, sy) = start_tile;
            let (dx, dy) = fl.inlet_side.unwrap_or(Direction::West).delta();
            if options.include_sandbox_io {
                let fname = fl.fluid.clone();
                let default = fluid_default_temperature(store, &fname);
                let temp = plan
                    .fluid_temperatures
                    .get(&fname)
                    .map_or(default, |&[lo, hi]| {
                        default.clamp(f64::from(lo), f64::from(hi))
                    });
                sources.push(SandboxSource {
                    x: sx + dx,
                    y: sy + dy,
                    resource: format!("fluid:{}", fl.fluid),
                    temperature: Some(temp),
                    rate,
                });
                let _ = push_ent(
                    bp,
                    &mut occupied,
                    "infinity-pipe",
                    sx + dx,
                    sy + dy,
                    1,
                    1,
                    None,
                    Box::new(move |e| {
                        e.infinity_settings = Some(serde_json::json!({
                            "name": fname,
                            "percentage": 1.0,
                            "mode": "at-least",
                            "temperature": temp
                        }));
                    }),
                );
            }
            if options.include_port_labels {
                let span = if options.include_sandbox_io { 2 } else { 1 };
                let cb = make_combinator_signal("fluid", &fl.fluid, "normal", rate);
                let _ = push_ent(
                    bp,
                    &mut occupied,
                    "constant-combinator",
                    sx + dx * span,
                    sy + dy * span,
                    1,
                    1,
                    None,
                    Box::new(move |e| e.control_behavior = Some(cb)),
                );
            }
        }

        if let Some(rate) = terminal.output {
            let (ex, ey) = end_tile;
            let (dx, dy) = fl.outward().delta();
            if options.include_sandbox_io {
                let fname = fl.fluid.clone();
                let resource = format!("fluid:{fname}");
                drains.push(SandboxDrain {
                    x: ex + dx,
                    y: ey + dy,
                    target: plan
                        .target_outputs
                        .iter()
                        .any(|(k, r)| *k == resource && *r > 0.),
                    resource,
                    temperature: plan.fluid_temperatures.get(&fname).copied(),
                    quality: "normal".into(),
                });
                let _ = push_ent(
                    bp,
                    &mut occupied,
                    "infinity-pipe",
                    ex + dx,
                    ey + dy,
                    1,
                    1,
                    None,
                    Box::new(move |e| {
                        e.infinity_settings = Some(serde_json::json!({
                            "name": fname,
                            "percentage": 0.0,
                            "mode": "at-most"
                        }));
                    }),
                );
            }
            if options.include_port_labels {
                let off = if options.include_sandbox_io {2} else {1};
                let cb = make_combinator_signal("fluid", &fl.fluid, "normal", rate);
                let _ = push_ent(
                    bp,
                    &mut occupied,
                    "constant-combinator",
                    ex+dx*off,
                    ey+dy*off,
                    1,
                    1,
                    None,
                    Box::new(move |e| e.control_behavior = Some(cb)),
                );
            }
        }
    }

    let fixed = poles.len();
    poles.extend(feeder_poles);

    // 1. Sandbox Power Interface (`electric-energy-interface` guaranteed powered & wired to grid!).
    if options.include_sandbox_io && !poles.is_empty() {
        let mut eei_placed = false;
        let reach = options.supply_distance() + 1.0;
        let reach_i = reach.ceil() as i32 + pole_footprint.0.max(pole_footprint.1) / 2;
        // First pass: place 2x2 EEI directly inside the supply area of an existing pole.
        'pole_scan: for &(_pid, px, py, ptx, pty) in &poles {
            for dy in -reach_i..=reach_i {
                for dx in -reach_i..=reach_i {
                    let ex = ptx + dx;
                    let ey = pty + dy;
                    let ecx = ex as f64 + 1.0;
                    let ecy = ey as f64 + 1.0;
                    if (ecx - px).abs() < reach
                        && (ecy - py).abs() < reach
                        && push_ent(
                            bp,
                            &mut occupied,
                            "electric-energy-interface",
                            ex,
                            ey,
                            2,
                            2,
                            None,
                            Box::new(|_| {}),
                        )
                        .is_some()
                    {
                        eei_placed = true;
                        break 'pole_scan;
                    }
                }
            }
        }
        // Fallback: place EEI in clear space on the far West edge and bridge a pole chain into the grid.
        if !eei_placed {
            // Reserve BOTH rectangles beyond the feeders. A source chest
            // can already occupy the tile immediately beside the interface.
            let (_, _, _, _, ey) = *poles.iter().min_by_key(|p| p.3).unwrap();
            let west = occupied
                .iter()
                .map(|p| p.0)
                .min()
                .unwrap_or(report.bounding_box.0);
            let ex = west - pole_footprint.0 - 2;
            if push_ent(
                bp,
                &mut occupied,
                "electric-energy-interface",
                ex,
                ey,
                2,
                2,
                None,
                Box::new(|_| {}),
            )
            .is_some()
            {
                let (pw, ph) = pole_footprint;
                if let Some(pid) = push_ent(
                    bp,
                    &mut occupied,
                    &options.pole_name,
                    ex + 2,
                    ey,
                    pw,
                    ph,
                    None,
                    Box::new(|_| {}),
                ) {
                    let cx = (ex + 2) as f64 + pw as f64 / 2.0;
                    let cy = ey as f64 + ph as f64 / 2.0;
                    poles.push((pid, cx, cy, ex + 2, ey));
                }
            }
        }
    }

    // Route only after the feeders, labels, drains and power interface
    // occupy their final tiles. A straight-line relay shifted around an
    // obstruction can exceed the pole's wire reach on either side.
    if poles.len() > fixed {
        let mut points: Vec<_> = poles.iter().map(|&(id, _, _, x, y)| (id, x, y)).collect();
        let (pw, ph) = pole_footprint;
        loop {
            let sites =
                crate::layout::power::bridge(&points, pole_wire_reach, pole_footprint, |(x, y)| {
                    (0..pw).all(|dx| (0..ph).all(|dy| !occupied.contains(&(x + dx, y + dy))))
                });
            if sites.is_empty() {
                break;
            }
            let before = points.len();
            for (x, y) in sites {
                if let Some(id) = push_ent(
                    bp,
                    &mut occupied,
                    &options.pole_name,
                    x,
                    y,
                    pw,
                    ph,
                    None,
                    Box::new(|_| {}),
                ) {
                    points.push((id, x, y));
                }
            }
            if before == points.len() {
                break;
            }
        }
        bp.wires.extend(crate::layout::power::extend(
            &points,
            fixed,
            pole_wire_reach,
            5,
        ));
    }
    report.total_entities = bp.entities.len();
    report.total_wires = bp.wires.len();
    report.total_poles = bp
        .entities
        .iter()
        .filter(|e| e.name == options.pole_name)
        .count();
    report.bounding_box = (min_x, min_y, max_x, max_y);
    (drains, sources)
}

fn make_combinator_signal(
    kind: &str,
    name: &str,
    quality: &str,
    rate_per_sec: f64,
) -> serde_json::Value {
    // Rounded units per minute. Reserve zero for an unscheduled relief
    // port, keeping tiny positive flows visible as at least one unit.
    let count = if rate_per_sec > 0.0 {
        (rate_per_sec * 60.0).round().max(1.0) as i64
    } else {
        0
    };
    serde_json::json!({
        "sections": {
            "sections": [{
                "index": 1,
                "filters": [{
                    "index": 1,
                    "type": kind,
                    "name": name,
                    "quality": quality,
                    "comparator": "=",
                    "count": count
                }]
            }]
        }
    })
}
