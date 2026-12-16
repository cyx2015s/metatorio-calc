//! Compact assembly synthesis. The search works on production rates and
//! physical contacts. Only the export adapter knows about legacy bus reports.
const MAX_CELL: usize = 12;
const MAX_AREA: i64 = 750_000;
const MAX_FLOOR_MACHINES: usize = 96;
pub const DEFAULT_PLACEMENT_TRIALS: usize = 440;

mod bins;
mod bridge;
mod chain;
mod contact;
mod demand;
mod faces;
mod feed;
pub(crate) mod feedback;
mod inset;
mod manifold;
mod pack;
mod pipes;
mod placements;
mod power;
mod recovery;
mod repeat;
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

/// Shared materialization and export for both the row and free-face searches.
#[derive(Clone)]
struct Assembly {
    grid: GridBuilder,
    report: LayoutReport,
    plan: BusPlan,
    machines: Vec<(u32, i32, i32)>,
}

impl Assembly {
    fn new(name: &str, demand: &Demand) -> Self {
        let mut plan = BusPlan {
            name: name.to_owned(),
            branches: vec![],
            bus_items: vec![],
            bus_fluids: demand.fluids.clone(),
            fluid_temperatures: demand.temperatures.clone(),
            external_items: demand.inputs.clone(),
            external_fluids: demand.fluids.clone(),
            target_outputs: demand
                .outputs
                .iter()
                .filter_map(|(item, amount)| {
                    let excess = demand
                        .surplus
                        .iter()
                        .find(|(k, _)| k == item)
                        .map_or(0., |p| p.1);
                    (amount > &excess).then(|| (item.clone(), amount - excess))
                })
                .collect(),
            overflow_items: demand.surplus.clone(),
            overflow_fluids: vec![],
            terrain_demand_items: vec![],
            terrain_demand_fluids: vec![],
            converted_terrain_mechanics: vec![],
            bus_opt: Default::default(),
            cold_start_loops: vec![],
        };
        let report = LayoutReport {
            label: name.to_owned(),
            dense: true,
            ..Default::default()
        };

        for (i, (fluid, rate)) in demand.fluids.iter().enumerate() {
            plan.bus_opt.fluid_tracks.push(BusTrack {
                track_id: i,
                resource: fluid.clone(),
                is_fluid: true,
                direction: Direction::East.as_u8(),
                rate_per_sec: *rate,
                physical_row: i,
                start_cut: 0,
                end_cut: 0,
                is_overflow: false,
            });
        }
        plan.bus_opt.total_fluid_tracks = demand.fluids.len();
        plan.bus_opt.packed_fluid_rows = demand.fluids.len();
        Self {
            grid: GridBuilder::new(),
            report,
            plan,
            machines: vec![],
        }
    }
    fn group(
        &mut self,
        row: &pack::Row<'_>,
        dx: i32,
        direction: Option<Direction>,
        mirror: bool,
    ) -> Result<(), String> {
        let Self {
            grid,
            report,
            plan,
            machines,
        } = self;
        let n = row.node;
        let xs = &row.x;
        let y = row.y;
        let share = row.share;
        let (w, h) = n.footprint;
        let inventory = if n.is_furnace {
            INVENTORY_FURNACE_MODULES
        } else {
            INVENTORY_ASSEMBLING_MACHINE_MODULES
        };
        let modules = build_module_insert_plans(&n.machine_modules, inventory);
        for &x in xs {
            let id = grid
                .place_rect(&n.machine, dx + x, y, w, h, direction, |e| {
                    e.mirror = mirror.then_some(true);
                    e.quality = quality(&n.machine_quality);
                    if !n.is_furnace || !n.is_direct_drop {
                        e.recipe = Some(n.recipe.clone());
                        e.recipe_quality = quality(&n.recipe_quality);
                    }
                    e.items = modules.clone();
                })
                .map_err(|e| e.to_string())?;
            machines.push((id, w, h));
        }
        let mut b = n.branch(plan.branches.len());
        b.exact_machines *= share;
        b.machine_count = xs.len();
        for (_, rate) in b
            .item_inputs
            .iter_mut()
            .chain(&mut b.item_outputs)
            .chain(&mut b.fluid_inputs)
        {
            *rate *= share;
        }
        report.branch_layouts.push(BranchLayoutSummary {
            recipe: b.recipe.clone(),
            machine: b.machine.clone(),
            machine_count: b.machine_count,
            exact_machines: b.exact_machines,
            beacon_count: 0,
            x_start: dx + xs[0],
            x_end: dx + xs.last().unwrap() + w - 1,
            rotated: false,
            machine_rows: Some((y, y + h - 1)),
            is_double_row: false,
            used_free_routing: false,
        });
        plan.branches.push(b);

        Ok(())
    }
    fn terminal(&mut self, item: &str, rate: f64, output: bool, width: i32, y: i32) {
        let x = if output { width - 1 } else { 0 };
        self.connector(item, rate, output, (x, y), Direction::East);
    }

    fn connector(
        &mut self,
        item: &str,
        rate: f64,
        output: bool,
        (x, y): (i32, i32),
        dir: Direction,
    ) {
        let Self { report, plan, .. } = self;
        let i = plan.bus_items.len();
        let direction = dir.as_u8();
        // One physical connector, not a path through a branched network.
        let path = vec![(x, y)];
        plan.bus_items.push((item.to_owned(), rate));
        // The final output cut is resolved in complete() after all groups.
        let end = plan.branches.len().max(1);
        plan.bus_opt.item_tracks.push(BusTrack {
            track_id: i,
            resource: item.to_owned(),
            is_fluid: false,
            direction,
            rate_per_sec: rate,
            physical_row: i,
            start_cut: if output { end - 1 } else { 0 },
            end_cut: if output { end } else { 0 },
            is_overflow: false,
        });
        report.bus_item_lanes.push(BusLaneSummary {
            item: item.to_owned(),
            lane_index: i,
            path,
            physical_row: i,
            belt_checkpoints: vec![],
            direction,
            y,
            x_start: x,
            x_end: x,
            rate_per_sec: rate,
            is_overflow: false,
        });
    }

    fn finish(
        self,
        demand: &Demand,
        options: &LayoutOptions,
        width: i32,
        height: i32,
    ) -> Result<Candidate, String> {
        self.complete(
            demand.nodes.iter().map(|n| n.machine_count).sum(),
            options,
            width,
            height,
        )
    }

    fn complete(
        self,
        baseline: usize,
        options: &LayoutOptions,
        width: i32,
        height: i32,
    ) -> Result<Candidate, String> {
        let Self {
            grid,
            mut report,
            mut plan,
            machines,
        } = self;
        // A side outlet can be placed before the last producer. Close
        // every output at the final cut, independent of insertion order.
        for track in &mut plan.bus_opt.item_tracks {
            if track.end_cut > 0 {
                track.end_cut = plan.branches.len();
                track.start_cut = track.end_cut.checked_sub(1).ok_or("没有机器连接输出口")?;
            }
        }
        plan.bus_opt.total_item_tracks = plan.bus_opt.item_tracks.len();
        plan.bus_opt.packed_item_rows = plan.bus_opt.total_item_tracks;
        let mut blueprint = Blueprint::new(&report.label, None, target_icons(&plan));
        // Include the occupied prototype cells. A search margin or a
        // reserved but empty routing corridor costs no land at the edge.
        let (mut left, mut top, mut right, mut bottom) =
            grid.occupied_bounds()
                .unwrap_or((0, 0, width - 1, height - 1));
        blueprint.entities = grid.entities;
        let count = blueprint.entities.len();
        let access = power::approaches(&report, &plan);
        power::power(&mut blueprint, options, &machines, &access)?;
        for control in &report.work_clocks {
            blueprint.wires.extend(control.wires());
        }
        report.total_poles = blueprint.entities.len() - count;
        report.total_wires = blueprint.wires.len();
        report.total_machines = machines.len() - report.total_beacons;
        report.total_entities = blueprint.entities.len();
        report.additional_machines = report.total_machines.saturating_sub(baseline);
        let (pw, ph) = options.pole_size();
        for pole in &blueprint.entities[count..] {
            let x = (pole.position.x - f64::from(pw) / 2.).round() as i32;
            left = left.min(x);
            right = right.max(x + pw - 1);
            let y = (pole.position.y - f64::from(ph) / 2.).round() as i32;
            top = top.min(y);
            bottom = bottom.max(y + ph - 1);
        }
        report.bounding_box = (left, top, right, bottom);
        Ok(Candidate {
            blueprint,
            plan,
            layout: report,
        })
    }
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

    let mut assembly = Assembly::new(name, demand);
    for (row, dx) in design.rows.iter().zip(fit.rows) {
        assembly.group(row, dx, None, false)?;
    }
    let grid = &mut assembly.grid;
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
        .route(grid, &spec, left, &fit.tunnels)
        .map_err(|e| e.to_string())?;
    outputs
        .route(grid, &spec, right, &fit.tunnels)
        .map_err(|e| e.to_string())?;

    for (p, y) in inputs.terminals().chain(outputs.terminals()) {
        assembly.terminal(p.item, p.rate, p.output, width, y);
    }
    assembly.finish(demand, options, width, design.height)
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
    build_with_budget(
        factory,
        status,
        store,
        ports,
        game,
        options,
        DEFAULT_PLACEMENT_TRIALS,
    )
}

/// Limit the number of independent floorplans proposed before route
/// refinement. Zero runs the structured packers alone, useful as a fast
/// baseline and for testing the fallback on small factories.
pub fn build_with_budget(
    factory: &FactoryDocument,
    status: &SolveStatus,
    store: &PrototypeStore,
    ports: &FluidPortRegistry,
    game: &GameState,
    options: &LayoutOptions,
    placement_trials: usize,
) -> Result<GeneratedBlueprint, String> {
    if options.single_bus || options.keep_bus_straight {
        return Err("已指定总线布局".into());
    }
    let assembly = demand::extract(factory, status, store, ports, game);
    let cross = chain::accepts(factory, status, store);
    let demand = match &assembly {
        Ok(d) => Some(d),
        Err(e) if !cross && placement_trials == 0 => return Err(e.clone()),
        _ => None,
    };
    let speed = options.effective_belt_spec().items_per_sec;
    if !speed.is_finite() || speed <= 0. {
        return Err("无效的传送带速度".into());
    }
    // Bound search work on modded factories. Reaching a search limit is
    // never evidence that the original production problem is infeasible.
    if demand.is_some_and(|demand| {
        demand.nodes.len() > 32
            || demand.nodes.iter().any(|n| {
                n.machine_count > 1024
                    || !(1..=64).contains(&n.footprint.0)
                    || !(1..=64).contains(&n.footprint.1)
            })
    }) {
        return Err("超出紧凑布局搜索预算".into());
    }
    let clean = LayoutOptions {
        include_sandbox_io: false,
        include_port_labels: false,
        ..options.clone()
    };
    let parts = Parts {
        options: &clean,
        ports,
        speed,
    };
    let mut best: Option<(Candidate, crate::VerificationReport)> = None;
    let mut reason = String::from("未找到可行的紧凑布局");
    let spec = clean.effective_belt_spec();

    let bound = std::cell::Cell::new(MAX_AREA);
    let feedback = demand.is_some_and(|d| d.nodes.iter().any(demand::Node::has_return));

    let mut consider = |result: Result<Candidate, String>| {
        let mut c = match result {
            Ok(c) => c,
            Err(e) => {
                reason = e;
                return;
            }
        };
        if best
            .as_ref()
            .is_some_and(|(b, _)| c.layout.compact_score() >= b.layout.compact_score())
        {
            return;
        }
        if !crate::boundary::measure(&c.plan, &c.layout, &clean).is_minimal() {
            reason = "进出带未满足最少接口要求".into();
            return;
        }
        if feedback {
            let plan = &mut c.plan;
            plan.cold_start_loops = crate::extract::detect_cold_start_loops(
                &plan.branches,
                &plan.external_items.iter().cloned().collect(),
                &plan.external_fluids.iter().cloned().collect(),
            );
            for component in &mut plan.cold_start_loops {
                crate::extract::cold_start::plan_seeds(component, &plan.branches, store);
                if component.seeds.is_empty() {
                    reason = "回供环缺少可行启动物料".into();
                    return;
                }
            }
        }
        let v = verify_generated(&c.blueprint, &clean, &c.plan, &c.layout, store, ports);
        if !v.passed {
            reason = format!("紧凑布局未通过校验 {v:?}");
            return;
        }

        bound.set(c.layout.area());
        best = Some((c, v));
    };
    if let Some(demand) = demand {
        if demand.nodes.iter().any(|n| n.is_direct_drop) {
            if !cross {
                consider(recovery::build(&factory.name, demand, &parts));
            }
        } else if feedback {
            consider(feedback::build(&factory.name, demand, &parts));
        } else if demand.nodes.iter().any(|n| n.outputs.len() > 1) {
            faces::search(&factory.name, demand, &parts, store, &bound, &mut consider);
        } else {
            if demand.fluids.is_empty() {
                pack::search(demand, &parts, |shape| {
                    let area = |width| i64::from(width) * i64::from(shape.height);
                    if area(shape.width) > bound.get() {
                        return;
                    }
                    let side = |out| manifold::Side::plan(&shape.belts, speed, out, shape.width);
                    let (Some(inputs), Some(outputs)) = (side(false), side(true)) else {
                        return;
                    };
                    if area(inputs.width + outputs.width) > bound.get() {
                        return;
                    }
                    let compact = inset::compact(&shape, &inputs, &outputs, &spec);
                    let separate = || inset::Fit::separate(&shape, inputs.width, outputs.width);
                    for fit in compact.into_iter().chain(std::iter::once_with(separate)) {
                        if area(fit.width) > bound.get() {
                            continue;
                        }

                        consider(emit(
                            &factory.name,
                            demand,
                            &shape,
                            &clean,
                            &inputs,
                            &outputs,
                            fit,
                        ));
                    }
                });
            }
            faces::search(&factory.name, demand, &parts, store, &bound, &mut consider);
            repeat::search(&factory.name, demand, &parts, store, &bound, &mut consider);
        }
    }
    let structured = cross
        || (bound.get() == MAX_AREA
            && !feedback
            && (placement_trials > 0
                || demand.is_some_and(|d| {
                    d.nodes.len() >= 2 && d.nodes.iter().all(|n| n.fluid_inputs.is_empty())
                })));
    if structured
        || (placement_trials > 0
            && demand.is_some_and(|d| {
                d.nodes.len() >= 2
                    && !feedback
                    && d.nodes.iter().map(|n| n.machine_count).sum::<usize>() <= MAX_FLOOR_MACHINES
            }))
    {
        let search = chain::Search {
            bound: &bound,
            placement_trials,
            structured,
        };
        chain::search(factory, status, store, &parts, game, search, &mut consider);
    }
    let (c, v) = best.ok_or(reason)?;
    export(c, v, store, ports, options)
}

fn export(
    c: Candidate,
    mut verification: crate::VerificationReport,
    store: &PrototypeStore,
    ports: &FluidPortRegistry,
    options: &LayoutOptions,
) -> Result<GeneratedBlueprint, String> {
    let Candidate {
        mut blueprint,
        plan,
        mut layout,
    } = c;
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
    fn ordinary_furnaces_accept_only_matching_recipe_annotations() {
        let (store, ports) = &*demand::tests::DATA;
        let (factory, status) = demand::tests::scenario("electric-furnace", &[("iron-plate", 1.)]);
        let options = LayoutOptions::default();
        let mut bp = build(
            &factory,
            &status,
            store,
            ports,
            &GameState::default(),
            &options,
        )
        .unwrap();
        let i = bp
            .blueprint
            .entities
            .iter()
            .position(|e| e.name == "electric-furnace")
            .unwrap();
        assert_eq!(
            bp.blueprint.entities[i].recipe.as_deref(),
            Some("iron-plate")
        );
        let errors = |blueprint: &Blueprint| {
            crate::topology::verify_item_transport(
                blueprint,
                &bp.plan,
                &bp.layout_report,
                ports,
                &options,
            )
        };
        bp.blueprint.entities[i].recipe = None;
        assert!(errors(&bp.blueprint).is_empty());
        bp.blueprint.entities[i].recipe = Some("copper-plate".into());
        assert!(!errors(&bp.blueprint).is_empty());
    }

    #[test]
    fn search_keeps_the_unsplit_thirty_tile_row_in_the_candidate_set() {
        let inputs = vec![
            ("copper-plate".into(), 2.5),
            ("iron-gear-wheel".into(), 2.5),
        ];
        let outputs = vec![("automation-science-pack".into(), 2.5)];
        let demand = Demand {
            surplus: vec![],
            fluids: vec![],
            temperatures: Default::default(),
            nodes: vec![demand::Node {
                recipe: "automation-science-pack".into(),
                recipe_quality: "normal".into(),
                machine: "assembling-machine-3".into(),
                machine_quality: "normal".into(),
                is_furnace: false,
                is_direct_drop: false,
                catalyst_items: vec![],
                footprint: (3, 3),
                exact_machines: 10.,
                machine_count: 10,
                machine_modules: Vec::new(),
                fluid_inputs: vec![],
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
