//! Optional blueprint port labels (`constant-combinator`) and sandbox test interfaces
//! (`electric-energy-interface`, `infinity-chest`, `loader` / stacked `stack-inserter` feeders,
//! void `loader` + `infinity-chest` drains, and `infinity-pipe` fluid sources/sinks).
//!
//! Targets the selected factory's physical ports after layout and power routing.

pub(crate) mod banks;

use std::collections::HashSet;

use metatorio_data::store::{PrototypeGroup, PrototypeStore};
use metatorio_data::{
    FluidComponent, LoaderComponent, Temperature, TransportBeltConnectableComponent,
};

use crate::catalog::{LogisticsCatalog, entity_footprint_from_store};
use crate::extract::FactoryPlan;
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

/// Legacy plans may lack the solved inlet. Use the prototype's actual range in
/// that case. Never invent a temperature when both sources are missing.
pub(crate) fn inlet_temperatures(
    store: &PrototypeStore,
    plan: &FactoryPlan,
    fluid_name: &str,
) -> Option<[Temperature; 2]> {
    let solved = plan.fluid_temperatures.get(fluid_name).copied();
    let Some(fluid) = store
        .get(PrototypeGroup::Fluid, fluid_name)
        .and_then(|r| r.component::<FluidComponent>())
    else {
        return solved.filter(|[lo, hi]| lo <= hi);
    };
    let [lo, hi] = solved.map_or([None, None], |range| range.map(|t| Some(t.degrees())));
    Temperature::range(fluid.input_bounds(lo, hi))
}

/// An intended sandbox drain. Coordinates are relative to the blueprint,
/// not the world. Match each to its actual chest or pipe after import.
#[derive(Debug, Clone)]
pub struct SandboxDrain {
    pub x: i32,
    pub y: i32,
    pub resource: String,
    pub quality: String,
    /// A production chest instead of an artificial drain. The minimum
    /// coordinates of all entities of this type align fully boxed plants,
    /// even if unrelated sorter buffers use the same prototype.
    pub storage: Option<(String, i32, i32)>,
    pub target: bool,
    pub temperature: Option<[Temperature; 2]>,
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
    plan: &FactoryPlan,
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
    plan: &FactoryPlan,
    store: &PrototypeStore,
    catalog: Option<&LogisticsCatalog>,
    options: &LayoutOptions,
) -> (Vec<SandboxDrain>, Vec<SandboxSource>) {
    let base = bp.entities.len();
    let mut drains = Vec::new();
    let mut sources = Vec::new();
    if !options.include_port_labels && !options.include_sandbox_io {
        return (drains, sources);
    }

    if options.include_sandbox_io && !report.output_chests.is_empty() {
        let mut origins = std::collections::HashMap::new();
        let mut locations = std::collections::HashMap::new();
        for e in &bp.entities {
            let (x, y) = (e.position.x.floor() as i32, e.position.y.floor() as i32);
            let min = origins.entry(&e.name).or_insert((x, y));
            *min = (min.0.min(x), min.1.min(y));
            locations.insert(e.entity_number, (&e.name, x, y));
        }
        for d in &report.output_chests {
            if let Some(&(name, x, y)) = locations.get(&d.entity) {
                let (u, v) = origins[name];
                let (item, quality) = d
                    .resource
                    .split_once('@')
                    .unwrap_or((&d.resource, "normal"));
                drains.push(SandboxDrain {
                    x,
                    y,
                    storage: Some((name.clone(), u, v)),
                    resource: item.to_owned(),
                    quality: quality.to_owned(),
                    target: true,
                    temperature: None,
                });
            }
        }
    }
    report.production_entities.get_or_insert(base);
    let mut next_id = bp
        .entities
        .iter()
        .map(|e| e.entity_number)
        .max()
        .unwrap_or(0)
        + 1;

    // Build tile occupancy map from current entities using PrototypeStore footprints.
    let mut occupied: HashSet<(i32, i32)> = HashSet::new();
    let mut poles: Vec<(u32, f64, f64, i32, i32)> = Vec::new();
    let mut min_x = report.bounding_box.0;
    let mut min_y = report.bounding_box.1;
    let mut max_x = report.bounding_box.2;
    let mut max_y = report.bounding_box.3;

    let pole_footprint = entity_footprint_from_store(store, &options.pole_name)
        .unwrap_or_else(|| options.pole_size());
    let pole_wire_reach = options.wire_reach();
    let pole_supply_radius = options.supply_distance().floor().max(2.);

    let spec = options.effective_belt_spec();
    for e in &bp.entities {
        let d = e
            .direction
            .and_then(Direction::from_u8)
            .unwrap_or(Direction::North);
        let (w, h) = options
            .roboport
            .as_ref()
            .filter(|r| r.name == e.name)
            .map_or_else(|| rotated_footprint(store, &e.name, d), |r| r.footprint);
        let tx0 = (e.position.x - w as f64 / 2.0).round() as i32;
        let ty0 = (e.position.y - h as f64 / 2.0).round() as i32;
        for dx in 0..w {
            for dy in 0..h {
                occupied.insert((tx0 + dx, ty0 + dy));
            }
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

    let mut feeder_poles = Vec::new();
    let banks = if options.include_sandbox_io && eff_stack > 1 {
        banks::feeders(report, pole_footprint)
    } else {
        Default::default()
    };

    for lane in &report.item_ports {
        let base_item = lane.resource.split('@').next().unwrap_or(&lane.resource);
        let quality = lane.resource.split('@').nth(1).unwrap_or("normal");
        // 2A. External item feed.
        let rate = lane.rate;
        if !lane.output {
            let (sx, sy) = lane.tile();
            let travel = lane.travel();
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
                        resource: format!("item:{}", lane.resource),
                        temperature: None,
                        rate,
                    });
                    let count = if report
                        .metered_inputs
                        .iter()
                        .any(|m| m.item == lane.resource)
                    {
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
                    // Determine capacity for each lane before rotating the bank.
                    let needed_per_lane = (rate / 2.0).max(base_belt_ips * 0.5);
                    let arms_per_lane =
                        ((needed_per_lane / (stack_arm_rate * 0.65)).ceil() as i32).clamp(2, 6);
                    let face = banks::Face(lane.side);
                    let bank = banks[&(sx, sy)];
                    let bank_x0 = bank.start(arms_per_lane);
                    let bank_y = bank.y;
                    stacked_label_pos = Some(face.tile((bank_x0 - 1, bank_y)));
                    bank.path(arms_per_lane, face.to_local((sx, sy)), |tile, dir| {
                        let (x, y) = face.tile(tile);
                        let dir = face.dir(dir);
                        let _ = push_ent(
                            bp,
                            &mut occupied,
                            &spec.belt_name,
                            x,
                            y,
                            1,
                            1,
                            Some(dir),
                            Box::new(|_| {}),
                        );
                    });
                    // The two rows of inserters load opposite lanes.
                    for i in 0..arms_per_lane {
                        let ax = bank_x0 + i;
                        for (chest_y, ins_y, ins_dir) in [
                            (bank_y - 2, bank_y - 1, Direction::North),
                            (bank_y + 2, bank_y + 1, Direction::South),
                        ] {
                            let (cx, cy) = face.tile((ax, chest_y));
                            let (ix, iy) = face.tile((ax, ins_y));
                            sources.push(SandboxSource {
                                x: cx,
                                y: cy,
                                resource: format!("item:{}", lane.resource),
                                temperature: None,
                                rate: rate / f64::from(2 * arms_per_lane),
                            });
                            let item_s = base_item.to_string();
                            let qual_s = quality.to_string();
                            let _ = push_ent(
                                bp,
                                &mut occupied,
                                "infinity-chest",
                                cx,
                                cy,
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
                                ix,
                                iy,
                                1,
                                1,
                                Some(face.dir(ins_dir)),
                                Box::new(|_| {}),
                            );
                        }
                    }
                    // Power both inserter rows before bridging them to the main grid.
                    let (pw, ph) = pole_footprint;
                    let pole_step = ((pole_supply_radius * 2.0).floor() as i32 - 1).max(3);
                    for &pole_y in &[bank_y - 2 - face.dimensions(pole_footprint).1, bank_y + 3] {
                        let mut px = bank_x0;
                        while px <= bank_x0 + arms_per_lane {
                            let (x, y) = face.pole((px, pole_y), pole_footprint);
                            if let Some(pid) = push_ent(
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
                                let cx = x as f64 + pw as f64 / 2.0;
                                let cy = y as f64 + ph as f64 / 2.0;
                                feeder_poles.push((pid, cx, cy, x, y));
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
        if lane.output {
            let (ex, ey) = lane.tile();
            let term_dir = lane.side;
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
                    storage: None,
                    x: cx,
                    y: cy,
                    resource: base_item.to_owned(),
                    temperature: None,
                    quality: quality.to_owned(),
                    target: plan
                        .target_outputs
                        .iter()
                        .any(|(k, r)| *k == lane.resource && *r > 0.0),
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

    for fl in &report.fluid_ports {
        let rate = fl.rate;
        let (dx, dy) = fl.side.delta();
        if !fl.output {
            let (sx, sy) = fl.tile();
            if options.include_sandbox_io
                && let Some([inlet, _]) = inlet_temperatures(store, plan, &fl.resource)
            {
                let fname = fl.resource.clone();
                let temp = inlet.degrees();
                sources.push(SandboxSource {
                    x: sx + dx,
                    y: sy + dy,
                    resource: format!("fluid:{}", fl.resource),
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
                let cb = make_combinator_signal("fluid", &fl.resource, "normal", rate);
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

        if fl.output {
            let (ex, ey) = fl.tile();
            if options.include_sandbox_io {
                let fname = fl.resource.clone();
                let resource = format!("fluid:{fname}");
                drains.push(SandboxDrain {
                    storage: None,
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
                let off = if options.include_sandbox_io { 2 } else { 1 };
                let cb = make_combinator_signal("fluid", &fl.resource, "normal", rate);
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
    options.set_entity_qualities(&mut bp.entities[base..], |name| {
        catalog.is_some_and(|c| c.inserters.iter().any(|a| a.name == name))
    });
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
