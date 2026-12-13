//! Compact assembly synthesis. The search works on production rates and
//! physical contacts. Only the export adapter knows about legacy bus reports.
mod bins;
mod contact;
mod demand;
mod inset;
mod manifold;
mod pack;
mod power;
mod serial;

use crate::{
    Blueprint, BusPlan, BusTrack, FluidPortRegistry, GeneratedBlueprint, LayoutOptions,
    LayoutReport, LogisticsCatalog, encode_blueprint_string,
    layout::{BranchLayoutSummary, BusLaneSummary, GridBuilder, target_icons},
    sandbox_io,
    schema::{
        Direction, INVENTORY_ASSEMBLING_MACHINE_MODULES, INVENTORY_FURNACE_MODULES,
        build_module_insert_plans,
    },
    verify_generated,
};
use demand::Demand;
use metatorio_core::GameState;
use metatorio_data::store::PrototypeStore;
use metatorio_runtime::{document::FactoryDocument, solve::SolveStatus};
use pack::{Design, Parts};

struct Candidate {
    blueprint: Blueprint,
    plan: BusPlan,
    layout: LayoutReport,
}

fn quality(value: &str) -> Option<String> {
    (!matches!(value, "normal" | "")).then(|| value.to_owned())
}

/// Materialize the solved geometry and provide the existing export, diagnostics
/// and test fixture consumers with the physical row and terminal identities.
fn emit(
    name: &str,
    demand: &Demand,
    design: &Design<'_>,
    options: &LayoutOptions,
    inputs: &manifold::Side<'_>,
    outputs: &manifold::Side<'_>,
    fit: inset::Fit,
) -> Result<Candidate, String> {
    let spec = options.effective_belt_spec();
    let left = inputs.width;
    let width = fit.width;
    let right = width - outputs.width;
    let mut plan = BusPlan {
        name: name.to_owned(),
        branches: vec![],
        bus_items: vec![],
        bus_fluids: vec![],
        fluid_temperatures: Default::default(),
        external_items: demand.inputs.clone(),
        external_fluids: vec![],
        target_outputs: demand.outputs.clone(),
        overflow_items: vec![],
        overflow_fluids: vec![],
        terrain_demand_items: vec![],
        terrain_demand_fluids: vec![],
        converted_terrain_mechanics: vec![],
        bus_opt: Default::default(),
        cold_start_loops: vec![],
    };
    let mut report = LayoutReport {
        label: name.to_owned(),
        dense: true,
        ..Default::default()
    };
    let mut grid = GridBuilder::new();
    let mut machines = Vec::new();
    for (row, dx) in design.rows.iter().zip(fit.rows) {
        let n = row.node;
        let (w, h) = n.footprint;
        let inventory = if n.is_furnace {
            INVENTORY_FURNACE_MODULES
        } else {
            INVENTORY_ASSEMBLING_MACHINE_MODULES
        };
        let modules = build_module_insert_plans(&n.machine_modules, inventory);
        for &x in &row.x {
            let id = grid
                .place_rect(&n.machine, dx + x, row.y, w, h, None, |e| {
                    e.quality = quality(&n.machine_quality);
                    e.recipe = Some(n.recipe.clone());
                    e.recipe_quality = quality(&n.recipe_quality);
                    e.items = modules.clone();
                })
                .map_err(|e| e.to_string())?;
            machines.push((id, w, h));
        }
        let mut b = n.branch(plan.branches.len());
        b.exact_machines *= row.share;
        b.machine_count = row.x.len();
        for (_, rate) in b.item_inputs.iter_mut().chain(&mut b.item_outputs) {
            *rate *= row.share;
        }
        report.branch_layouts.push(BranchLayoutSummary {
            recipe: b.recipe.clone(),
            machine: b.machine.clone(),
            machine_count: b.machine_count,
            exact_machines: b.exact_machines,
            beacon_count: 0,
            x_start: dx + row.x[0],
            x_end: dx + row.x.last().unwrap() + w - 1,
            rotated: false,
            machine_rows: Some((row.y, row.y + h - 1)),
            is_double_row: false,
            used_free_routing: false,
        });
        plan.branches.push(b);
    }
    for (hand, dx) in design.arms.iter().zip(fit.arms) {
        grid.place_rect(
            hand.name,
            dx + hand.x,
            hand.y,
            1,
            1,
            Some(hand.pickup),
            |e| {
                e.override_stack_size = hand.hand_limit;
            },
        )
        .map_err(|e| e.to_string())?;
    }
    for (&(p, y), tip) in design.belts.iter().zip(fit.tips) {
        let run = if p.output { tip..right } else { left..tip + 1 };
        for x in run {
            grid.place_belt_spec(&spec, x, y, Direction::East)
                .map_err(|e| e.to_string())?;
        }
    }
    for &(first, last, y) in &design.internal {
        for x in first..=last {
            grid.place_belt_spec(&spec, x, y, Direction::East)
                .map_err(|e| e.to_string())?;
        }
    }
    inputs
        .route(&mut grid, &spec, left, &fit.tunnels)
        .map_err(|e| e.to_string())?;
    outputs
        .route(&mut grid, &spec, right, &fit.tunnels)
        .map_err(|e| e.to_string())?;
    for (i, (p, y)) in inputs.terminals().chain(outputs.terminals()).enumerate() {
        let direction = Direction::East.as_u8();
        // This is a physical connector, not a path through a branched network.
        let x = if p.output { width - 1 } else { 0 };
        let path = vec![(x, y)];
        plan.bus_items.push((p.item.to_owned(), p.rate));
        let end = plan.branches.len();
        plan.bus_opt.item_tracks.push(BusTrack {
            track_id: i,
            resource: p.item.to_owned(),
            is_fluid: false,
            direction,
            rate_per_sec: p.rate,
            physical_row: i,
            start_cut: if p.output { end - 1 } else { 0 },
            end_cut: if p.output { end } else { 0 },
            is_overflow: false,
        });
        report.bus_item_lanes.push(BusLaneSummary {
            item: p.item.to_owned(),
            lane_index: i,
            path,
            physical_row: i,
            belt_checkpoints: vec![],
            direction,
            y,
            x_start: x,
            x_end: x,
            rate_per_sec: p.rate,
            is_overflow: false,
        });
    }
    plan.bus_opt.total_item_tracks = plan.bus_opt.item_tracks.len();
    plan.bus_opt.packed_item_rows = plan.bus_opt.total_item_tracks;
    let mut blueprint = Blueprint::new(name, None, target_icons(&plan));
    blueprint.entities = grid.entities;
    let count = blueprint.entities.len();
    power::power(&mut blueprint, options, &machines)?;
    report.total_poles = blueprint.entities.len() - count;
    report.total_wires = blueprint.wires.len();
    report.total_machines = machines.len();
    report.total_entities = blueprint.entities.len();
    report.additional_machines = machines
        .len()
        .saturating_sub(demand.nodes.iter().map(|n| n.machine_count).sum());
    let mut top = 0;
    let mut bottom = design.height - 1;
    let ph = options.pole_size().1;
    for pole in &blueprint.entities[count..] {
        let y = (pole.position.y - f64::from(ph) / 2.).round() as i32;
        top = top.min(y);
        bottom = bottom.max(y + ph - 1);
    }
    report.bounding_box = (0, top, width - 1, bottom);
    Ok(Candidate {
        blueprint,
        plan,
        layout: report,
    })
}

/// Request only the compact kernel, with no implicit bus fallback. This is
/// useful for measuring coverage and for differential tests against the bus.
pub fn build(
    factory: &FactoryDocument,
    status: &SolveStatus,
    store: &PrototypeStore,
    ports: &FluidPortRegistry,
    game: &GameState,
    options: &LayoutOptions,
) -> Result<GeneratedBlueprint, String> {
    if options.single_bus || options.keep_bus_straight {
        return Err("已指定总线布局".into());
    }
    let demand = demand::extract(factory, status, store, ports, game)?;
    let speed = options.effective_belt_spec().items_per_sec;
    if !speed.is_finite() || speed <= 0. {
        return Err("无效的传送带速度".into());
    }
    // Bound search work on modded factories. Reaching a search limit is
    // never evidence that the original production problem is infeasible.
    if demand.nodes.len() > 32
        || demand.nodes.iter().any(|n| {
            n.machine_count > 1024
                || !(1..=64).contains(&n.footprint.0)
                || !(1..=64).contains(&n.footprint.1)
        })
    {
        return Err("超出紧凑布局搜索预算".into());
    }
    let parts = Parts {
        options,
        ports,
        speed,
    };
    let mut best: Option<(Candidate, crate::VerificationReport)> = None;
    let mut reason = String::from("未找到可行的紧凑布局");
    let clean = LayoutOptions {
        include_sandbox_io: false,
        include_port_labels: false,
        ..options.clone()
    };
    let spec = clean.effective_belt_spec();
    pack::search(&demand, &parts, |shape| {
        let area = |width| i64::from(width) * i64::from(shape.height);
        let limit = |best: &Option<(Candidate, crate::VerificationReport)>| {
            best.as_ref()
                .map_or(200_000, |(b, _)| b.layout.area().min(200_000))
        };
        if area(shape.width) > limit(&best) {
            return;
        }
        let side = |out| manifold::Side::plan(&shape.belts, speed, out, shape.width);
        let (Some(inputs), Some(outputs)) = (side(false), side(true)) else {
            return;
        };
        if area(inputs.width + outputs.width) > limit(&best) {
            return;
        }
        let compact = inset::compact(&shape, &inputs, &outputs, &spec);
        let separate = || inset::Fit::separate(&shape, inputs.width, outputs.width);
        for fit in compact.into_iter().chain(std::iter::once_with(separate)) {
            if area(fit.width) > limit(&best) {
                continue;
            }
            let c = match emit(
                &factory.name,
                &demand,
                &shape,
                &clean,
                &inputs,
                &outputs,
                fit,
            ) {
                Ok(c) => c,
                Err(e) => {
                    reason = e;
                    continue;
                }
            };
            if best
                .as_ref()
                .is_some_and(|(b, _)| c.layout.compact_score() >= b.layout.compact_score())
            {
                continue;
            }
            if !crate::boundary::measure(&c.plan, &c.layout, &clean).is_minimal() {
                reason = "进出带未满足最少接口要求".into();
                continue;
            }
            let v = verify_generated(&c.blueprint, &clean, &c.plan, &c.layout, store, ports);
            if !v.passed {
                reason = format!("紧凑布局未通过校验 {v:?}");
                continue;
            }
            best = Some((c, v));
        }
    });
    let (
        Candidate {
            mut blueprint,
            plan,
            mut layout,
        },
        mut verification,
    ) = best.ok_or(reason)?;
    if options.include_port_labels || options.include_sandbox_io {
        let catalog = LogisticsCatalog::from_store(store, ports, None);
        sandbox_io::attach_port_helpers(
            &mut blueprint,
            &mut layout,
            &plan,
            store,
            Some(&catalog),
            options,
        );
        verification = verify_generated(&blueprint, options, &plan, &layout, store, ports);
        if !verification.passed {
            return Err(format!("紧凑布局接驳校验失败 {verification:?}"));
        }
    }
    let blueprint_string = encode_blueprint_string(&blueprint).map_err(|e| e.to_string())?;
    Ok(GeneratedBlueprint {
        blueprint,
        blueprint_string,
        layout_report: layout,
        plan,
        verification,
        balanced_bands: false,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn search_keeps_the_unsplit_thirty_tile_row_in_the_candidate_set() {
        let inputs = vec![
            ("copper-plate".into(), 2.5),
            ("iron-gear-wheel".into(), 2.5),
        ];
        let outputs = vec![("automation-science-pack".into(), 2.5)];
        let demand = Demand {
            nodes: vec![demand::Node {
                recipe: "automation-science-pack".into(),
                recipe_quality: "normal".into(),
                machine: "assembling-machine-3".into(),
                machine_quality: "normal".into(),
                is_furnace: false,
                footprint: (3, 3),
                exact_machines: 10.,
                machine_count: 10,
                machine_modules: Vec::new(),
                inputs: inputs.clone(),
                outputs: outputs.clone(),
            }],
            inputs,
            outputs,
        };
        let options = LayoutOptions::default();
        let parts = Parts {
            options: &options,
            ports: &FluidPortRegistry::default(),
            speed: options.effective_belt_spec().items_per_sec,
        };
        let mut found = false;
        pack::search(&demand, &parts, |design| {
            if design.rows.len() == 1 && !found {
                assert_eq!(design.width, 30);
                let side = |output| {
                    manifold::Side::plan(&design.belts, parts.speed, output, design.width).unwrap()
                };
                let fit = inset::Fit::separate(&design, 0, 0);
                let Ok(c) = emit(
                    "flush",
                    &demand,
                    &design,
                    &options,
                    &side(false),
                    &side(true),
                    fit,
                ) else {
                    return;
                };
                if c.layout.bounding_box == (0, 0, 29, 7) {
                    assert_eq!(c.layout.total_machines, 10);
                    assert!(c.layout.total_poles > 0);
                    assert!(crate::verify_blueprint(&c.blueprint, &options).passed);
                    found = true;
                }
            }
        });
        assert!(
            found,
            "could not power ten flush machines in their 30 × 8 production envelope"
        );
    }
}
