//! Compose fully routed, independently supplied production lines. Only
//! translation and copper wiring are allowed during placement. Run the
//! ordinary topology and machine checks again on the combined blueprint.
use super::{
    Blueprint, BusPlan, FluidPortRegistry, GridBuilder, LayoutError, LayoutOptions, LayoutReport,
    RowPacking, WIRE_CONNECTOR_POLE_COPPER as COPPER,
};
use crate::bus_opt::ProductionLine;
use crate::topology::Geometry;

// The physical ports must cover the exact input and output budgets,
// separately on every panel and in aggregate. A damaged serialized
// plan must never silently redraw a line with different quantities.
fn valid_ports(plan: &BusPlan, report: &LayoutReport) -> bool {
    type Rates<'a> = std::collections::BTreeMap<(bool, bool, &'a str), f64>;
    let mut global = Rates::new();
    let mut seen = std::collections::BTreeSet::new();
    for (i, line) in plan.bus_opt.lines.iter().enumerate() {
        let mut local = Rates::new();
        for (output, fluid, flows) in [
            (false, false, &line.external_items),
            (false, true, &line.external_fluids),
            (true, false, &line.targets),
            (true, false, &line.terrain_demand_items),
        ] {
            for (key, rate) in flows {
                *local.entry((output, fluid, key)).or_default() += rate;
                *global.entry((output, fluid, key)).or_default() += rate;
            }
        }
        let Some(ports) = report.production_ports(plan, i) else {
            return false;
        };
        for p in ports {
            if !seen.insert((p.x, p.y)) || p.rate <= 0.0 {
                return false;
            }
            *local.entry((p.output, p.fluid, p.resource)).or_default() -= p.rate;
        }
        if local.values().any(|r| !r.is_finite() || r.abs() > 1e-6) {
            return false;
        }
    }
    for (output, fluid, flows) in [
        (false, false, &plan.external_items),
        (false, true, &plan.external_fluids),
        (true, false, &plan.target_outputs),
        (true, false, &plan.terrain_demand_items),
    ] {
        for (key, rate) in flows {
            *global.entry((output, fluid, key)).or_default() -= rate;
        }
    }
    global.values().all(|v| v.abs() <= 1e-6)
}

#[derive(Clone)]
pub(crate) struct Panel {
    pub plan: BusPlan,
    pub blueprint: Blueprint,
    pub report: LayoutReport,
}

pub(super) fn render_spaced(
    plan: &BusPlan,
    ports: &FluidPortRegistry,
    options: &LayoutOptions,
) -> Result<(Blueprint, LayoutReport), LayoutError> {
    let mut panels = Vec::new();
    let mut next = 0;
    for line in &plan.bus_opt.lines {
        if line.branches.is_empty()
            || line.branches.start != next
            || line.branches.end > plan.branches.len()
        {
            return Err(LayoutError::InvalidProductionLines);
        }
        next = line.branches.end;
        let mut local = BusPlan {
            branches: plan.branches[line.branches.clone()].to_vec(),
            external_items: line.external_items.clone(),
            external_fluids: line.external_fluids.clone(),
            target_outputs: line.targets.clone(),
            terrain_demand_items: line.terrain_demand_items.clone(),
            ..plan.clone()
        };
        for (i, b) in local.branches.iter_mut().enumerate() {
            b.index = i;
        }
        crate::extract::balance::rebuild(
            &mut local,
            ports,
            options.effective_belt_spec().items_per_sec,
            line.allocation,
        );
        let (mut blueprint, mut report) =
            super::generate_rows(&local, ports, options, RowPacking::Spaced)?;
        super::outlets::collect(&mut blueprint, &mut report, &local, options);
        panels.push(Panel {
            plan: local,
            blueprint,
            report,
        });
    }
    if next != plan.branches.len() {
        return Err(LayoutError::InvalidProductionLines);
    }
    let (_, bp, report) = join(plan.clone(), panels, options)?;
    Ok((bp, report))
}

fn append_report(
    out: &mut LayoutReport,
    mut r: LayoutReport,
    plan: &BusPlan,
    id: u32,
    (dx, dy): (i32, i32),
) {
    let offset = |path: &mut Vec<(i32, i32)>| {
        for (x, y) in path {
            *x += dx;
            *y += dy;
        }
    };
    for lane in &mut r.bus_item_lanes {
        lane.lane_index += plan.bus_opt.item_tracks.len();
        lane.physical_row += plan.bus_opt.packed_item_rows;
        lane.x_start += dx;
        lane.x_end += dx;
        lane.y += dy;
        offset(&mut lane.path);
        for (e, _) in &mut lane.belt_checkpoints {
            *e += id;
        }
    }
    for lane in &mut r.bus_fluid_lanes {
        lane.physical_row += plan.bus_opt.packed_fluid_rows;
        lane.x_start += dx;
        lane.x_end += dx;
        lane.y += dy;
        offset(&mut lane.path);
    }
    for branch in &mut r.branch_layouts {
        branch.x_start += dx;
        branch.x_end += dx;
        branch.machine_rows = branch.machine_rows.map(|(lo, hi)| (lo + dy, hi + dy));
    }
    for m in &mut r.metered_inputs {
        m.gate += id;
        for reader in &mut m.readers {
            *reader += id;
        }
        if let Some(outlet) = &mut m.outlet {
            outlet.reader += id;
            for (arm, _) in &mut outlet.arms {
                *arm += id;
            }
        }
    }
    let (a, b, c, d) = r.bounding_box;
    out.line_bounds.push((a + dx, b + dy, c + dx, d + dy));
    out.total_machines += r.total_machines;
    out.total_beacons += r.total_beacons;
    out.cleanup_chests += r.cleanup_chests;
    out.routing_probes += r.routing_probes;
    out.reused_routing_probes += r.reused_routing_probes;
    out.height_splits += r.height_splits;
    out.narrowed_branches += r.narrowed_branches;
    out.circulating_inputs
        .extend(r.circulating_inputs.into_iter().map(|e| e + id));
    out.mixed_input_branches.extend(
        r.mixed_input_branches
            .into_iter()
            .map(|(e, i)| (e + id, i + plan.branches.len())),
    );
    out.mixed_belt_inputs
        .extend(r.mixed_belt_inputs.into_iter().map(|(e, f)| (e + id, f)));
    out.bus_item_lanes.extend(r.bus_item_lanes);
    out.bus_fluid_lanes.extend(r.bus_fluid_lanes);
    out.branch_layouts.extend(r.branch_layouts);
    out.metered_inputs.extend(r.metered_inputs);
    for mut circuit in r.fluid_controls {
        circuit.gate += id;
        circuit.reader += id;
        circuit.branch += plan.branches.len();
        out.fluid_controls.push(circuit);
    }
    out.unmetered_inputs.extend(r.unmetered_inputs);
    out.unsorted_exports.extend(r.unsorted_exports);
    if out.routing_fallback.is_none() {
        out.routing_fallback = r.routing_fallback;
    }
}

/// Port helpers are added only once, after all lines have been placed.
/// Keep bridges out of their way even for a clean export.
fn reserve_ports(grid: &mut GridBuilder, plan: &BusPlan, r: &LayoutReport) {
    let mut reserve = |(x, y): (i32, i32), dir: i32, n: i32| {
        for i in 1..=n {
            grid.occupied.entry((x + i * dir, y)).or_insert(0);
        }
    };
    for lane in &r.bus_item_lanes {
        if plan.external_items.iter().any(|(key, _)| key == &lane.item) {
            reserve((lane.x_start, lane.y), -1, 4);
        }
        if plan
            .target_outputs
            .iter()
            .chain(&plan.terrain_demand_items)
            .any(|(key, _)| key == &lane.item)
            && let Some(&end) = lane.path.last()
        {
            reserve(end, -1, 4);
            reserve(end, 1, 4);
        }
    }
    for lane in &r.bus_fluid_lanes {
        if plan
            .external_fluids
            .iter()
            .any(|(key, _)| key == &lane.fluid)
        {
            reserve((lane.x_start, lane.y), -1, 2);
        }
    }
}

pub(crate) fn join(
    mut plan: BusPlan,
    panels: Vec<Panel>,
    options: &LayoutOptions,
) -> Result<(BusPlan, Blueprint, LayoutReport), LayoutError> {
    let stacked = options.belt_stack_size > 1;
    let ph = options.pole_size().1;
    let margins: Vec<_> = panels
        .iter()
        .map(|p| {
            if stacked {
                crate::sandbox_io::banks::allowance(&p.plan, &p.report, ph)
            } else {
                (0, 0)
            }
        })
        .collect();
    let sizes: Vec<_> = panels
        .iter()
        .zip(&margins)
        .map(|(p, &(pad, min_h))| {
            let (a, b, c, d) = p.report.bounding_box;
            (c - a + 1 + pad, (d - b + 1).max(min_h))
        })
        .collect();
    let pole_row = plan.cold_start_loops.is_empty()
        && panels.iter().all(|p| {
            let geom = Geometry::new(&p.plan, options);
            let top = p.report.bounding_box.1;
            p.plan.branches.iter().all(|b| b.beacon.is_none())
                && p.blueprint
                    .entities
                    .iter()
                    .all(|e| e.name == options.pole_name || geom.rect(e).1 > top)
        });
    let mut positions = super::packing::pack(&sizes, pole_row && !stacked)
        .ok_or(LayoutError::InvalidProductionLines)?;
    for ((x, _), (width, _)) in positions.iter_mut().zip(margins) {
        *x += width;
    }
    let total = panels.iter().map(|p| p.plan.branches.len()).sum();
    let original = plan.branches.iter().map(|b| b.machine_count).sum();
    let label = format!("Metatorio: {}", plan.name);
    let mut description = format!(
        "{} independent lines. Supply every marked input for each product.",
        panels.len()
    );
    super::append_operation_notes(
        &mut description,
        &plan,
        panels.iter().map(|p| p.report.cleanup_chests).sum(),
    );
    let mut unsorted = std::collections::BTreeSet::new();
    for panel in &panels {
        unsorted.extend(panel.report.unsorted_exports.iter().cloned());
    }
    if !unsorted.is_empty() {
        description.push_str(&format!(
            "\nFilter spoilage at the outlets for {}.",
            unsorted.into_iter().collect::<Vec<_>>().join(", ")
        ));
    }
    let mut bp = Blueprint::new(label.clone(), Some(description), super::target_icons(&plan));
    let mut report = LayoutReport {
        label,
        ..LayoutReport::default()
    };
    let mut grid = GridBuilder::with_options(options);
    plan.branches.clear();
    plan.bus_opt = Default::default();

    for (panel, (left, top)) in panels.into_iter().zip(positions) {
        let Panel {
            plan: local,
            blueprint,
            report: r,
        } = panel;
        let dx = left - r.bounding_box.0;
        let dy = top - r.bounding_box.1;
        let offset = grid.next_id - 1;
        let geom = Geometry::new(&local, options);
        for mut e in blueprint.entities {
            e.entity_number += offset;
            grid.next_id = grid.next_id.max(e.entity_number + 1);
            e.position.x += f64::from(dx);
            e.position.y += f64::from(dy);
            let (x, y, w, h) = geom.rect(&e);
            for i in x..x + w {
                for j in y..y + h {
                    if let Some(existing) = grid.occupied.insert((i, j), e.entity_number) {
                        return Err(LayoutError::TileCollision {
                            tile: (i, j),
                            existing_entity: existing,
                            new_entity_name: e.name,
                        });
                    }
                }
            }
            if e.name == options.pole_name {
                grid.poles.push((e.entity_number, x, y));
            }
            grid.entities.push(e);
        }
        for [a, u, b, v] in blueprint.wires {
            if u != COPPER || v != COPPER {
                bp.wires.push([a + offset, u, b + offset, v]);
            }
        }
        append_report(&mut report, r, &plan, offset, (dx, dy));
        let start = plan.branches.len();
        for mut b in local.branches {
            b.index = plan.branches.len();
            plan.branches.push(b);
        }
        let line = ProductionLine {
            branches: start..plan.branches.len(),
            external_items: local.external_items,
            external_fluids: local.external_fluids,
            targets: local.target_outputs,
            terrain_demand_items: local.terrain_demand_items,
            allocation: local.bus_opt.allocation,
        };
        plan.bus_opt.append(local.bus_opt, line, total);
    }
    if !valid_ports(&plan, &report) {
        return Err(LayoutError::InvalidProductionLines);
    }
    reserve_ports(&mut grid, &plan, &report);
    if stacked {
        crate::sandbox_io::banks::reserve(&plan, &report, ph, |tile| {
            grid.occupied.entry(tile).or_insert(0);
        });
    }
    super::bridge_power_grid_components(&mut grid, &options.pole_name, options.pole_wire_reach);
    bp.wires.extend(super::build_pole_mst_wires(
        &grid.poles,
        options.pole_wire_reach,
    ));
    report.bounding_box = grid
        .occupied
        .iter()
        .filter(|(_, id)| **id != 0)
        .map(|(&xy, _)| xy)
        .fold(
            (i32::MAX, i32::MAX, i32::MIN, i32::MIN),
            |(a, b, c, d), (x, y)| (a.min(x), b.min(y), c.max(x), d.max(y)),
        );
    bp.entities = grid.entities;
    report.total_entities = bp.entities.len();
    report.total_poles = grid.poles.len();
    report.total_wires = bp.wires.len();
    report.additional_machines = report.total_machines.saturating_sub(original);
    Ok((plan, bp, report))
}
