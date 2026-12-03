//! Optional blueprint port labels (`constant-combinator`) and sandbox test interfaces
//! (`electric-energy-interface`, `infinity-chest`, `loader` / stacked `stack-inserter` feeders,
//! void `loader` + `infinity-chest` drains, and `infinity-pipe` fluid sources/sinks).
//!
//! Runs AFTER layout & bus compaction (`compact.rs`) so all interfaces attach directly to the
//! final folded or straight bus endpoints with zero collisions.

use std::collections::{BTreeSet, HashMap, HashSet};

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

/// Attach optional `constant-combinator` port labels and/or sandbox test I/O interfaces to `bp`.
pub fn attach_port_helpers(
    bp: &mut Blueprint,
    report: &mut LayoutReport,
    plan: &BusPlan,
    store: &PrototypeStore,
    catalog: Option<&LogisticsCatalog>,
    options: &LayoutOptions,
) {
    if !options.include_port_labels && !options.include_sandbox_io {
        return;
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

    let pole_footprint = entity_footprint_from_store(store, &options.pole_name).unwrap_or((1, 1));
    let pole_wire_reach = options.pole_wire_reach.max(6.0);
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
            let bd = e
                .direction
                .and_then(Direction::from_u8)
                .unwrap_or(Direction::East);
            belt_dir_at.insert((tx0, ty0), bd);
        }
        if e.name.contains("pole") || e.name == "substation" {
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
            filters: Vec::new(),
            items: Vec::new(),
            infinity_settings: None,
            control_behavior: None,
        };
        customize(&mut ent);
        bp.entities.push(ent);
        Some(id)
    };

    // Helper: connect a newly placed pole `(pid, cx, cy)` to the nearest existing pole in `poles`,
    // placing intermediate bridge poles within `pole_wire_reach` if needed so real Factorio never drops the wire.
    let wire_pole_to_grid = |bp: &mut Blueprint,
                             occupied: &mut HashSet<(i32, i32)>,
                             poles: &mut Vec<(u32, f64, f64, i32, i32)>,
                             push_ent: &mut dyn FnMut(
                                 &mut Blueprint,
                                 &mut HashSet<(i32, i32)>,
                                 &str,
                                 i32,
                                 i32,
                                 i32,
                                 i32,
                                 Option<Direction>,
                                 Box<dyn FnOnce(&mut BlueprintEntity)>,
                             ) -> Option<u32>,
                             new_id: u32,
                             new_x: f64,
                             new_y: f64| {
        let Some((target_id, tx, ty, _, _)) = poles
            .iter()
            .copied()
            .min_by(|a, b| {
                let da = (a.1 - new_x).hypot(a.2 - new_y);
                let db = (b.1 - new_x).hypot(b.2 - new_y);
                da.total_cmp(&db)
            })
        else {
            return;
        };
        let dist = (tx - new_x).hypot(ty - new_y);
        if dist <= pole_wire_reach - 0.1 {
            bp.wires.push([target_id, 5, new_id, 5]);
            return;
        }
        // Step along the vector from `(new_x, new_y)` toward `(tx, ty)` in increments of `step`.
        let step = (pole_wire_reach - 1.5).max(4.0);
        let hops = (dist / step).ceil() as i32;
        let mut prev_id = new_id;
        let (pw, ph) = pole_footprint;
        for h in 1..hops {
            let frac = h as f64 / hops as f64;
            let gx = (new_x + (tx - new_x) * frac).round() as i32;
            let gy = (new_y + (ty - new_y) * frac).round() as i32;
            let mut placed = None;
            'search: for r in 0..=3 {
                for dx in -r..=r {
                    for dy in -r..=r {
                        if let Some(bid) = push_ent(
                            bp,
                            occupied,
                            &options.pole_name,
                            gx + dx,
                            gy + dy,
                            pw,
                            ph,
                            None,
                            Box::new(|_| {}),
                        ) {
                            let bx = (gx + dx) as f64 + pw as f64 / 2.0;
                            let by = (gy + dy) as f64 + ph as f64 / 2.0;
                            poles.push((bid, bx, by, gx + dx, gy + dy));
                            placed = Some(bid);
                            break 'search;
                        }
                    }
                }
            }
            if let Some(bid) = placed {
                bp.wires.push([prev_id, 5, bid, 5]);
                prev_id = bid;
            }
        }
        bp.wires.push([prev_id, 5, target_id, 5]);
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

    let ext_items: BTreeSet<&str> = plan.external_items.iter().map(|(k, _)| k.as_str()).collect();
    let ext_fluids: BTreeSet<&str> = plan.external_fluids.iter().map(|(k, _)| k.as_str()).collect();
    let drain_items: BTreeSet<&str> = plan
        .target_outputs
        .iter()
        .chain(plan.overflow_items.iter())
        .chain(plan.terrain_demand_items.iter())
        .map(|(k, _)| k.as_str())
        .collect();
    let drain_fluids: BTreeSet<&str> = plan
        .overflow_fluids
        .iter()
        .chain(plan.terrain_demand_fluids.iter())
        .map(|(k, _)| k.as_str())
        .collect();

    // Pre-count stacked external item feeds so all feeder banks sit strictly West of every
    // vertical `route_x` lane (eliminating cross-item belt collisions) with 7-tile vertical pitch
    // and top+bottom pole rows (100% power coverage on both inserter rows!).
    let total_stacked_feeds = if options.include_sandbox_io && eff_stack > 1 {
        report
            .bus_item_lanes
            .iter()
            .filter(|lane| {
                lane.x_start == 0
                    && lane.direction == Direction::East.as_u8()
                    && ext_items.contains(lane.item.as_str())
            })
            .count() as i32
    } else {
        0
    };
    let stacked_banks_x_right = -4 - total_stacked_feeds * 2;
    let mut next_stacked_y = report.bounding_box.1.min(-4) - 7;
    let mut stacked_feeder_idx = 0i32;
    let mut feeder_poles = Vec::new();
    let mut lanes: Vec<_> = report.bus_item_lanes.iter().collect();
    if total_stacked_feeds > 0 {
        // With deeper terminals first, each Eastbound tail passes below later
        // feeders instead of crossing their Southbound belts.
        lanes.sort_by_key(|lane| std::cmp::Reverse(lane.path.first().map_or(lane.y, |tile| tile.1)));
    }

    // 2. Item Bus Inputs (West) & Drains (East / folded terminal).
    for lane in lanes {
        let base_item = lane.item.split('@').next().unwrap_or(&lane.item);
        let quality = lane.item.split('@').nth(1).unwrap_or("normal");
        let start_tile = lane.path.first().copied().unwrap_or((lane.x_start, lane.y));
        let end_tile = lane.path.last().copied().unwrap_or((lane.x_end, lane.y));

        // 2A. External West item feed
        if lane.x_start == 0
            && lane.direction == Direction::East.as_u8()
            && ext_items.contains(lane.item.as_str())
        {
            let (sx, sy) = start_tile;
            let mut stacked_label_pos: Option<(i32, i32)> = None;
            if options.include_sandbox_io {
                if eff_stack <= 1 {
                    // 1-layer belt: vanilla `infinity-chest` + `loader` (`output`, 2x1 East) -> 1-tile height, zero collisions!
                    let item_s = base_item.to_string();
                    let qual_s = quality.to_string();
                    let _ = push_ent(
                        bp,
                        &mut occupied,
                        "infinity-chest",
                        sx - 3,
                        sy,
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
                        &loader_name,
                        sx - 2,
                        sy,
                        2,
                        1,
                        Some(Direction::East),
                        Box::new(|e| {
                            e.io_type = Some("output".to_string());
                        }),
                    );
                } else {
                    // Stacked belt (`eff_stack > 1`): vanilla loaders only output 1 layer!
                    // Build a dedicated West feeder bank using `infinity-chest` + `stack-inserter` pairs
                    // conservatively sized from `InserterSpec.estimated_items_per_sec` feeding BOTH lanes,
                    // with a properly bridged pole chain powering every arm!
                    let needed_per_lane = (lane.rate_per_sec / 2.0).max(base_belt_ips * 0.5);
                    let arms_per_lane =
                        ((needed_per_lane / (stack_arm_rate * 0.65)).ceil() as i32).clamp(2, 6);
                    let bank_y = next_stacked_y;
                    next_stacked_y -= 7;
                    let route_x = sx - 3 - (total_stacked_feeds - 1 - stacked_feeder_idx).max(0) * 2;
                    stacked_feeder_idx += 1;
                    let bank_x1 = stacked_banks_x_right.min(route_x - 2);
                    let bank_x0 = bank_x1 - arms_per_lane - 1;
                    stacked_label_pos = Some((bank_x0 - 1, bank_y));

                    // Belt inside the feeder bank (`bank_x0..=bank_x1`) + horizontal bridge to `route_x - 1`.
                    for x in bank_x0..route_x {
                        let _ = push_ent(
                            bp,
                            &mut occupied,
                            &spec.belt_name,
                            x,
                            bank_y,
                            1,
                            1,
                            Some(Direction::East),
                            Box::new(|_| {}),
                        );
                    }
                    // North & South rows of `infinity-chest` + `stack-inserter` dropping onto `bank_y` belt!
                    for i in 0..arms_per_lane {
                        let ax = bank_x0 + i;
                        for (chest_y, ins_y, ins_dir) in [
                            (bank_y - 2, bank_y - 1, Direction::North),
                            (bank_y + 2, bank_y + 1, Direction::South),
                        ] {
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
                    for &pole_y in &[bank_y - 3, bank_y + 3] {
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
                    // Route East -> South/North -> East directly into `(sx, sy)`!
                    let vdir = if bank_y < sy {
                        Direction::South
                    } else {
                        Direction::North
                    };
                    let _ = push_ent(
                        bp,
                        &mut occupied,
                        &spec.belt_name,
                        route_x,
                        bank_y,
                        1,
                        1,
                        Some(vdir),
                        Box::new(|_| {}),
                    );
                    let (y_lo, y_hi) = if bank_y < sy {
                        (bank_y + 1, sy)
                    } else {
                        (sy, bank_y - 1)
                    };
                    for y in y_lo..=y_hi {
                        let d = if y == sy { Direction::East } else { vdir };
                        let _ = push_ent(
                            bp,
                            &mut occupied,
                            &spec.belt_name,
                            route_x,
                            y,
                            1,
                            1,
                            Some(d),
                            Box::new(|_| {}),
                        );
                    }
                    for x in (route_x + 1)..sx {
                        let _ = push_ent(
                            bp,
                            &mut occupied,
                            &spec.belt_name,
                            x,
                            sy,
                            1,
                            1,
                            Some(Direction::East),
                            Box::new(|_| {}),
                        );
                    }
                }
            }
            if options.include_port_labels {
                let (lx, ly) = stacked_label_pos.unwrap_or_else(|| {
                    let x = if options.include_sandbox_io {
                        sx - 4
                    } else {
                        sx - 1
                    };
                    (x, sy)
                });
                let cb = make_combinator_signal("item", base_item, quality, lane.rate_per_sec);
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
        if drain_items.contains(lane.item.as_str())
            && lane.direction == Direction::East.as_u8()
            && plan.bus_opt.item_tracks.get(lane.lane_index)
                .is_some_and(|t| t.is_overflow || t.end_cut >= plan.branches.len())
        {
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
                let cb = make_combinator_signal("item", base_item, quality, lane.rate_per_sec);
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

    // 3. Fluid Bus Inputs (West) & Overflow/Demand Drains (East).
    for fl in &report.bus_fluid_lanes {
        let start_tile = fl.path.first().copied().unwrap_or((fl.x_start, fl.y));
        let end_tile = fl.path.last().copied().unwrap_or((fl.x_end, fl.y));

        if fl.x_start == 0 && ext_fluids.contains(fl.fluid.as_str()) {
            let (sx, sy) = start_tile;
            if options.include_sandbox_io {
                let fname = fl.fluid.clone();
                let temp = fluid_default_temperature(store, &fname);
                let _ = push_ent(
                    bp,
                    &mut occupied,
                    "infinity-pipe",
                    sx - 1,
                    sy,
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
                let lx = if options.include_sandbox_io {
                    sx - 2
                } else {
                    sx - 1
                };
                let cb = make_combinator_signal("fluid", &fl.fluid, "normal", fl.rate_per_sec);
                let _ = push_ent(
                    bp,
                    &mut occupied,
                    "constant-combinator",
                    lx,
                    sy,
                    1,
                    1,
                    None,
                    Box::new(move |e| e.control_behavior = Some(cb)),
                );
            }
        }

        if fl.is_overflow || drain_fluids.contains(fl.fluid.as_str()) {
            let (ex, ey) = end_tile;
            if options.include_sandbox_io {
                let fname = fl.fluid.clone();
                let _ = push_ent(
                    bp,
                    &mut occupied,
                    "infinity-pipe",
                    ex + 1,
                    ey,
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
                let lx = if options.include_sandbox_io {
                    ex + 2
                } else {
                    ex + 1
                };
                let cb = make_combinator_signal("fluid", &fl.fluid, "normal", fl.rate_per_sec);
                let _ = push_ent(
                    bp,
                    &mut occupied,
                    "constant-combinator",
                    lx,
                    ey,
                    1,
                    1,
                    None,
                    Box::new(move |e| e.control_behavior = Some(cb)),
                );
            }
        }
    }

    // Route pole bridges only after the feeder and drain geometry is occupied.
    for (id, cx, cy, x, y) in feeder_poles {
        wire_pole_to_grid(bp, &mut occupied, &mut poles, &mut push_ent, id, cx, cy);
        poles.push((id, cx, cy, x, y));
    }

    // 1. Sandbox Power Interface (`electric-energy-interface` guaranteed powered & wired to grid!).
    if options.include_sandbox_io && !poles.is_empty() {
        let mut eei_placed = false;
        let reach_i = pole_supply_radius.floor() as i32;
        // First pass: place 2x2 EEI directly inside the supply area of an existing pole.
        'pole_scan: for &(_pid, px, py, ptx, pty) in &poles {
            for dy in -reach_i..=reach_i {
                for dx in -reach_i..=reach_i {
                    let ex = ptx + dx;
                    let ey = pty + dy;
                    let ecx = ex as f64 + 1.0;
                    let ecy = ey as f64 + 1.0;
                    if (ecx - px).abs() <= pole_supply_radius + 0.4
                        && (ecy - py).abs() <= pole_supply_radius + 0.4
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
            let ex = report.bounding_box.0 - 5;
            let ey = poles[0].4 - 1;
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
                    wire_pole_to_grid(bp, &mut occupied, &mut poles, &mut push_ent, pid, cx, cy);
                    poles.push((pid, cx, cy, ex + 2, ey));
                }
            }
        }
    }

    report.total_entities = bp.entities.len();
    report.total_wires = bp.wires.len();
    report.bounding_box = (min_x, min_y, max_x, max_y);
}

fn make_combinator_signal(
    kind: &str,
    name: &str,
    quality: &str,
    rate_per_sec: f64,
) -> serde_json::Value {
    let count = (rate_per_sec * 60.0).round().max(1.0) as i64; // items or fluid per minute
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
