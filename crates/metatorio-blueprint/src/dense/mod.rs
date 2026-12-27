//! Compact assembly synthesis. The search works on production rates and
//! physical contacts. Export helpers are attached only after selection.
const MAX_CELL: usize = 12;
const MAX_AREA: i64 = 750_000;
const MAX_FLOOR_MACHINES: usize = u128::BITS as usize;
// Material groups track their consumers with one bit per production step.
const MAX_STEPS: usize = u128::BITS as usize;
const MAX_BANKS: usize = 512;
pub const DEFAULT_PLACEMENT_TRIALS: usize = 440;

mod bins;
mod bridge;
mod chain;
mod constraints;
mod contact;
mod demand;
mod duplex;
mod faces;
mod feed;
pub(crate) mod feedback;
mod header;
mod inset;
mod manifold;
mod operating_point;
mod pack;
mod pipes;
mod placements;
mod power;
mod recovery;
mod repeat;
mod rim;
mod serial;
pub(crate) mod site;
mod slide;
mod transfer;
mod weave;

use crate::{
    Blueprint, FactoryPlan, FluidPortRegistry, GeneratedBlueprint, LayoutOptions, LayoutReport,
    LogisticsCatalog, encode_blueprint_string,
    layout::{BranchLayoutSummary, GridBuilder, ProductionPort, target_icons},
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

#[derive(Clone)]
struct Candidate {
    // A smaller uncompressed rectangle can prune a layout that would
    // shrink further after routing. Compare these extra proposals at the
    // end, without changing the bounds of the original samplers.
    deferred: bool,
    blueprint: Blueprint,
    plan: FactoryPlan,
    layout: LayoutReport,
}

impl Candidate {
    fn deferred(mut self) -> Self {
        self.deferred = true;
        self
    }
}

fn quality(value: &str) -> Option<String> {
    (!matches!(value, "normal" | "")).then(|| value.to_owned())
}

/// Shared materialization and export for both the row and free-face searches.
#[derive(Clone)]
struct Assembly {
    grid: GridBuilder,
    report: LayoutReport,
    plan: FactoryPlan,
    machines: Vec<(u32, i32, i32)>,
}

impl Assembly {
    fn new(name: &str, demand: &Demand) -> Self {
        let plan = FactoryPlan {
            profile_id: demand.profile_id,
            unverified_production: vec![],
            name: name.to_owned(),
            branches: vec![],
            transfer_inventories: Default::default(),
            fluid_temperatures: demand.temperatures.clone(),
            external_items: demand.inputs.clone(),
            inferred_fuels: demand.inferred_fuels.clone(),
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
            cold_start_loops: vec![],
        };
        let report = LayoutReport {
            label: name.to_owned(),
            ..Default::default()
        };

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
        let (w, h) = crate::topology::oriented_size(
            n.footprint,
            n.is_direct_drop,
            direction.unwrap_or(Direction::North),
        );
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
        self.report.item_ports.push(ProductionPort {
            resource: item.to_owned(),
            x,
            y,
            side: if output { dir } else { dir.opposite() },
            output,
            rate,
        });
    }

    fn finish(
        self,
        demand: &Demand,
        parts: &Parts<'_>,
        width: i32,
        height: i32,
    ) -> Result<Candidate, String> {
        self.complete(
            demand.nodes.iter().map(|n| n.machine_count).sum(),
            parts,
            width,
            height,
        )
    }

    fn complete(
        self,
        baseline: usize,
        parts: &Parts<'_>,
        width: i32,
        height: i32,
    ) -> Result<Candidate, String> {
        let options = parts.options;
        let Self {
            grid,
            mut report,
            plan,
            machines,
        } = self;
        let mut blueprint = Blueprint::new(&report.label, None, target_icons(&plan));
        // Include the occupied prototype cells. A search margin or a
        // reserved but empty routing corridor costs no land at the edge.
        let (mut left, mut top, mut right, mut bottom) =
            grid.occupied_bounds()
                .unwrap_or((0, 0, width - 1, height - 1));
        blueprint.entities = grid.entities;
        // An unqualified Factorio filter means "any quality". When a
        // material has graded flows, its plain key denotes normal only.
        let graded: std::collections::BTreeSet<_> = plan
            .branches
            .iter()
            .flat_map(|b| b.item_inputs.iter().chain(&b.item_outputs))
            .filter_map(|(k, _)| k.split_once('@').map(|(name, _)| name))
            .collect();
        if !graded.is_empty() {
            for e in &mut blueprint.entities {
                if let Some(signal) = &mut e.filter
                    && graded.contains(signal.name.as_str())
                {
                    signal.quality.get_or_insert_with(|| "normal".into());
                }
                for f in &mut e.filters {
                    if graded.contains(f.name.as_str()) {
                        f.quality.get_or_insert_with(|| "normal".into());
                    }
                }
            }
        }
        let loads = power::loads(&machines, &report);
        // A pole can replace the middle of a belt without increasing
        // the entity count. Include every appended pole in the bounds.
        report.total_poles =
            power::power_layout(&mut blueprint, options, &plan, &report, loads, parts.ports)?;
        for control in &report.work_clocks {
            blueprint.wires.extend(control.wires());
        }
        report.total_wires = blueprint.wires.len();
        report.total_machines = machines.len() - report.total_beacons;
        report.total_entities = blueprint.entities.len();
        report.additional_machines = report.total_machines.saturating_sub(baseline);
        let (pw, ph) = options.pole_size();
        for pole in blueprint.entities.iter().rev().take(report.total_poles) {
            let x = (pole.position.x - f64::from(pw) / 2.).round() as i32;
            left = left.min(x);
            right = right.max(x + pw - 1);
            let y = (pole.position.y - f64::from(ph) / 2.).round() as i32;
            top = top.min(y);
            bottom = bottom.max(y + ph - 1);
        }
        report.bounding_box = (left, top, right, bottom);
        Ok(Candidate {
            deferred: false,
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
    parts: &Parts<'_>,
    inputs: &manifold::Side<'_>,
    outputs: &manifold::Side<'_>,
    fit: inset::Fit,
) -> Result<Candidate, String> {
    let spec = parts.options.effective_belt_spec();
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
    assembly.finish(demand, parts, width, design.height)
}

/// Construct a compact blueprint subject to the selected site and equipment limits.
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
        options.search.placement_trials,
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
    crate::extract::check_profile_recipes(factory, store, ports).map_err(|e| e.to_string())?;
    options.check_qualities(store)?;
    if let Some(r) = &options.roboport
        && !ports.roboports.contains(r)
    {
        return Err(format!("无效的机器人指令平台或建筑范围参数「{}」", r.name));
    }
    let registry = ports.at_inserter_speed(options.inserter_multiplier());
    let ports = registry.as_ref();
    let loads = metatorio_runtime::analysis::SolvedLoads::new(
        factory,
        status,
        metatorio_core::Context::new(store, game),
    );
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
        demand.nodes.len() > MAX_BANKS
            || demand.nodes.iter().any(|n| {
                n.machine_count > 1024
                    || !(1..=64).contains(&n.footprint.0)
                    || !(1..=64).contains(&n.footprint.1)
            })
    }) {
        return Err("超出紧凑布局搜索预算".into());
    }
    // The small packers and floor search use single-word bit sets.
    // Larger acyclic jobs can still use the capacity-sliced scheduler.
    let cross = cross || demand.is_some_and(|d| d.nodes.len() > MAX_STEPS);
    let demand = demand.filter(|d| d.nodes.len() <= MAX_STEPS);
    let mut clean = LayoutOptions {
        include_sandbox_io: false,
        include_port_labels: false,
        input_side: crate::InputSide::Any,
        boxed_outputs: Default::default(),
        output_side: crate::InputSide::Any,
        roboport: None,
        ..options.clone()
    };
    let alternatives = site::Alternatives::default();
    // A finished floor may take a quarter turn. Do not prune it solely
    // because it fits the requested rectangle in the other orientation.
    let rotate =
        options.input_side.directions().len() == 1 || options.output_side.directions().len() == 1;
    if rotate {
        let longest = clean
            .search
            .max_width
            .zip(clean.search.max_height)
            .map(|(w, h)| w.max(h));
        clean.search.max_width = longest;
        clean.search.max_height = longest;
    }
    // The floor router can already have satisfied a subset of the
    // requested boxes. Other products still terminate at a port until
    // the site stage, so validate precisely the installed sinks here.
    let with_storage = |c: &Candidate| {
        (!c.layout.output_chests.is_empty()).then(|| LayoutOptions {
            boxed_outputs: c
                .layout
                .output_chests
                .iter()
                .filter(|d| options.boxed_outputs.contains(&d.resource))
                .map(|d| d.resource.clone())
                .collect(),
            ..clean.clone()
        })
    };
    let parts = Parts {
        options: &clean,
        ports,
        speed,
    };
    let mut best: Option<(Candidate, crate::VerificationReport)> = None;
    // A material-equivalent layout with unproved budgets must not prune a
    // slightly larger one that preserves the solved operating point.
    let mut partial: Option<(Candidate, crate::VerificationReport)> = None;
    let mut reason = String::from("未找到可行的紧凑布局");
    let spec = clean.effective_belt_spec();

    let feedback = demand.is_some_and(|d| d.nodes.iter().any(demand::Node::has_return));

    let limits = &options.search;
    let miss_by = |w: u32, h: u32| {
        let dx = w.saturating_sub(limits.max_width.unwrap_or(u32::MAX));
        let dy = h.saturating_sub(limits.max_height.unwrap_or(u32::MAX));
        if rotate
            && h <= limits.max_width.unwrap_or(u32::MAX)
            && w <= limits.max_height.unwrap_or(u32::MAX)
        {
            (0, 0)
        } else {
            (dx, dy)
        }
    };
    let mut routed = 0;
    let mut excluded = 0;
    let mut closest = None;
    // Preserve the original search trajectory when a player enters the
    // dimensions of a known layout. Even an oversized, verified route can
    // guide later compaction. Only a fitting candidate may be exported.
    // If all viable routes exceeded the limits, try the structured packers
    // without those area bounds. Spend the placement budget only once.
    for allow_guides in [true, false] {
        let bound = std::cell::Cell::new(MAX_AREA);
        let mut guide = None;
        let comparing_faces = std::cell::Cell::new(false);
        // An open sorter or a machine fed on several faces can lose a
        // whole aisle after routing. Compare compressed layouts. Keep the
        // best verified result separately. Only the large bank search
        // promotes a fitting alternative to its ordinary area bound.
        let mut deferred: Option<(Candidate, crate::VerificationReport)> = None;
        let routed_area = std::cell::Cell::new(MAX_AREA);
        let mut tighter: Option<(Candidate, crate::VerificationReport)> = None;
        let mut compact = |candidate: &Candidate| {
            if let Some((q, v)) = slide::compact(
                candidate,
                with_storage(candidate).as_ref().unwrap_or(&clean),
                store,
                ports,
            ) {
                let (w, h) = q.layout.dimensions();
                if miss_by(w, h) == (0, 0)
                    && tighter.as_ref().is_none_or(|(other, _)| {
                        q.layout.compact_score() < other.layout.compact_score()
                    })
                {
                    alternatives.record(&q, options);
                    tighter = Some((q, v));
                }
            }
        };
        let mut consider = |result: Result<Candidate, String>| {
            let mut c = match result {
                Ok(c) => c,
                Err(e) => {
                    reason = e;
                    return;
                }
            };
            routed += 1;
            let (w, h) = c.layout.dimensions();
            let extra = c.layout.additional_machines;
            let (dx, dy) = miss_by(w, h);
            let dm = extra.saturating_sub(limits.max_extra_machines.unwrap_or(usize::MAX));
            let outside = dx > 0 || dy > 0 || dm > 0;
            if outside {
                excluded += 1;
                let miss = (
                    u64::from(dx) + u64::from(dy),
                    dm,
                    c.layout.area(),
                    w,
                    h,
                    extra,
                );
                closest = Some(closest.map_or(miss, |old| miss.min(old)));
                if !allow_guides || c.layout.area() >= bound.get() {
                    return;
                }
            }
            let behind = best
                .as_ref()
                .is_some_and(|(b, _)| c.layout.compact_score() >= b.layout.compact_score());
            let compare_compaction =
                c.plan.branches.iter().any(|b| {
                    b.is_direct_drop && b.item_outputs.len() >= 4 || b.item_inputs.len() >= 5
                });
            let compare_site = site::enabled(options)
                && !outside
                && c.layout.area() <= bound.get().saturating_mul(2);
            if behind
                && !compare_site
                && (outside
                    || !compare_compaction
                    || feedback
                    || !c.layout.branch_layouts.iter().any(|b| b.used_free_routing)
                    || !c.plan.item_cycles().is_empty())
            {
                return;
            }
            let installed = with_storage(&c);
            let staging = installed.as_ref().unwrap_or(&clean);
            if !crate::boundary::measure(&c.plan, &c.layout, staging).is_minimal() {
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
            clean.set_entity_qualities(&mut c.blueprint.entities, |name| {
                ports.inserter_reach(name).is_some()
            });
            let v = verify_generated(&c.blueprint, staging, &c.plan, &c.layout, store, ports);

            if !v.routing_passed() {
                reason = format!("紧凑布局未通过校验 {v:?}");
                return;
            }
            if operating_point::check(&loads, &c).is_err() {
                if !outside
                    && partial.as_ref().is_none_or(|(old, _)| {
                        c.layout.compact_score() < old.layout.compact_score()
                    })
                {
                    partial = Some((c, v));
                }
                return;
            }
            if !outside {
                alternatives.record(&c, options);
            }

            if c.deferred {
                if dm == 0 {
                    compact(&c);
                    if !outside
                        && deferred.as_ref().is_none_or(|(a, _)| {
                            c.layout.compact_score() < a.layout.compact_score()
                        })
                    {
                        routed_area.set(routed_area.get().min(c.layout.area()));
                        deferred = Some((c, v));
                    }
                }
                return;
            }
            if behind {
                if compare_compaction {
                    compact(&c);
                }
                return;
            }
            bound.set(bound.get().min(c.layout.area()));
            if !outside {
                if (comparing_faces.replace(false) || compare_compaction)
                    && let Some((old, _)) = &best
                {
                    compact(old);
                }
                best = Some((c, v));
            } else if dm == 0 {
                guide = Some(c);
            }
        };
        let mut overloaded = None;
        let offer_row =
            |demand: &Demand,
             shape: pack::Design<'_>,
             consider: &mut dyn FnMut(Result<Candidate, String>)| {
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
                        &parts,
                        &inputs,
                        &outputs,
                        fit,
                    ));
                }
            };
        // Perishable single recipes require metering at the perimeter.
        if let Some(demand) =
            demand.filter(|d| feedback || !d.nodes.iter().any(|n| n.perishable(ports)))
        {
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
                    duplex::search(&factory.name, demand, &parts, &mut consider);
                    pack::search(demand, &parts, |shape| {
                        offer_row(demand, shape, &mut consider)
                    });
                    if bound.get() == MAX_AREA && demand.nodes.len() == 1 {
                        overloaded = Some(demand);
                    }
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
                        d.nodes.iter().any(|n| n.is_direct_drop)
                            || d.nodes.len() >= 2
                                && d.nodes.iter().all(|n| n.fluid_inputs.is_empty())
                    })));
        if structured
            || (placement_trials > 0
                && demand.is_some_and(|d| {
                    (d.nodes.len() >= 2 || !options.boxed_outputs.is_empty())
                        && !feedback
                        && d.nodes.iter().map(|n| n.machine_count).sum::<usize>()
                            <= MAX_FLOOR_MACHINES
                }))
        {
            let search = chain::Search {
                site: options,
                bound: &bound,
                routed_area: &routed_area,
                placement_trials: if allow_guides { placement_trials } else { 0 },
                structured,
            };
            chain::search(factory, status, store, &parts, game, search, &mut consider);
        }
        // Keep the regular search path intact. A feasible repeated layout
        // must not pre-empt a smaller single-machine route.
        if let Some(demand) = demand
            && !feedback
        {
            if site::enabled(options)
                && let Some(corner) = rim::corner(&factory.name, demand, &parts)
            {
                consider(Ok(corner));
            }
            rim::search(&factory.name, demand, &parts, &bound, &mut consider);
            if let [node] = demand.nodes.as_slice() {
                let base = Assembly::new(&factory.name, demand).plan;
                chain::stagger::search(&base, &node.branch(0), None, &parts, &bound, &mut consider);
            }
        }
        // Spare rows must not keep a tighter routed or four-sided layout
        // out of the search merely because a regular strip failed.
        if let Some(demand) = overloaded {
            pack::overflow(demand, &parts, &bound, |shape| {
                offer_row(demand, shape, &mut consider)
            });
        }
        // Interlocking faces leave very little slack. Keep the ordinary
        // winner as well: a slightly larger routed layout can still win
        // after the independent compaction pass.
        if let Some(demand) = demand
            && !feedback
        {
            comparing_faces.set(true);
            duplex::facing::search(
                &factory.name,
                demand,
                &parts,
                options.roboport.as_ref().map(|r| r.footprint),
                &mut consider,
            );
            weave::search(&factory.name, demand, &parts, &bound, &mut consider);
            transfer::search(factory, demand, &parts, store, &bound, &mut consider);
            // Use the same input, surplus and target accounting as the
            // inventory layouts, including projects without explicit
            // targets. Take the reserved stochastic capacity from the
            // unsplit production branches.
            if let [node] = demand.nodes.as_slice()
                && node.is_direct_drop
                && node.outputs.len() > 1
                && let Ok(plan) =
                    crate::extract::production_plan(factory, status, store, ports, game, &clean)
            {
                let mut base = Assembly::new(&factory.name, demand).plan;
                base.branches = plan.branches;
                chain::through(&base, &parts, node.machine_count, &bound, &mut consider);
            }
        }
        // Preserve the search and its pruning bounds. A verified guide
        // that missed a dimension may fit after the same final pass.
        for c in best.iter().map(|p| &p.0).chain(guide.as_ref()) {
            compact(c);
        }
        if let Some((q, v)) = tighter
            .into_iter()
            .chain(deferred)
            .min_by_key(|p| p.0.layout.compact_score())
            && best
                .as_ref()
                .is_none_or(|(other, _)| q.layout.compact_score() < other.layout.compact_score())
        {
            best = Some((q, v));
        }
        if best.is_some() || bound.get() == MAX_AREA {
            break;
        }
    }
    let best = best.or(partial);
    if best.is_none()
        && let Some((_, _, _, w, h, extra)) = closest
    {
        return Err(format!(
            "当前搜索未在限制内找到可用布局。最接近限制的布线占 {w} × {h} 格，额外机器 {extra} 台。"
        ));
    }
    let (mut c, mut v) = best.ok_or(reason)?;
    if site::enabled(options) {
        for key in &options.boxed_outputs {
            if key.starts_with("fluid:")
                || !c
                    .plan
                    .target_outputs
                    .iter()
                    .any(|(item, rate)| item == key && *rate > 0.)
            {
                return Err(format!("「{key}」不是当前可装箱的物品目标。请重新选择。"));
            }
        }
        if !options.boxed_outputs.is_empty() && ports.output_container().is_none() {
            return Err(
                "当前物流设置没有可用的 1×1 储物箱。请检查科技里程碑或手动指定物流设备。".into(),
            );
        }
        alternatives.record(&c, options);
        (c, v) = alternatives.finish(options, store, ports)?;
    }
    let installed = LayoutOptions {
        include_sandbox_io: false,
        include_port_labels: false,
        ..options.clone()
    };
    if let Some((blueprint, layout)) =
        crate::layout::quota::intakes::attach(&c.blueprint, &c.layout, &c.plan, &installed, ports)
    {
        let verified = verify_generated(&blueprint, &installed, &c.plan, &layout, store, ports);
        if verified.routing_passed() {
            c.blueprint = blueprint;
            c.layout = layout;
            v = verified;
        }
    }
    c.layout.routed_candidates = routed;
    c.layout.rejected_by_limits = excluded;
    c.plan.record_heating(game, store, Some(&c.blueprint));
    if let Some(surface) = crate::surface::Surface::of(store, &factory.settings) {
        surface.check(&c.blueprint, &mut c.plan);
    }
    if let Err(reason) = operating_point::check(&loads, &c) {
        c.plan
            .unverified_production
            .push(if c.layout.beacon_adjustments.is_empty() {
                reason
            } else {
                format!("信标覆盖已调整，{reason}。请核对负载或固定原覆盖。")
            });
    }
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
        ..
    } = c;
    if !plan.transfer_inventories.is_empty() {
        let mut notes = std::collections::BTreeSet::new();
        for entity in &blueprint.entities {
            if let Some(transfer) = plan.transfer_inventories.get(&entity.entity_number) {
                let name = &entity.name;
                let streams = transfer.items.len();
                let mut note = format!(
                    "{name} 用作 {streams} 路产物的分拣库存。请从空库存启动，保持各出口畅通。"
                );
                if let Some(recipe) = &entity.recipe {
                    let tier = entity.recipe_quality.as_deref().unwrap_or("normal");
                    note.push_str(&format!(
                        "保留配方 {recipe}@{tier}，关闭自动请求，不要混入计划外的物品或品质。"
                    ));
                }
                notes.insert(note);
            }
        }
        blueprint.description = Some(notes.into_iter().collect::<Vec<_>>().join("\n"));
    }
    if !layout.spoilage_risks.is_empty() {
        let note = format!(
            "{} 的在途库存可能超过保质期，请就近供应新鲜原料并保持出口畅通。",
            layout.spoilage_risks.join("、")
        );
        blueprint.description = Some(match blueprint.description.take() {
            Some(text) if !text.is_empty() => format!("{text}\n{note}"),
            _ => note,
        });
    }
    let production = crate::ProductionFootprint {
        bounds: layout.bounding_box,
        entities: layout.total_entities,
        poles: layout.total_poles,
        wires: layout.total_wires,
    };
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
        if !verification.routing_passed() {
            return Err(format!("紧凑布局接驳校验失败 {verification:?}"));
        }
    }
    verification.include_plan(&plan);
    if !verification.unverified.is_empty() {
        verification.passed = false;
        let notes = verification.unverified.join("\n");
        blueprint.description = Some(match blueprint.description.take() {
            Some(text) if !text.is_empty() => format!("{text}\n{notes}"),
            _ => notes,
        });
    }
    let blueprint_string = encode_blueprint_string(&blueprint).map_err(|e| e.to_string())?;
    Ok(GeneratedBlueprint {
        production,
        blueprint,
        blueprint_string,
        layout_report: layout,
        plan,
        verification,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fitting_the_previous_result_preserves_the_search_path() {
        let (store, ports) = &*demand::tests::DATA;
        let game = GameState::default();
        for recipes in [
            [("steel-furnace", 0.6), ("stone-furnace", 1. / 6.)],
            [("concrete", 2.), ("hazard-concrete", 0.05)],
        ] {
            let (factory, status) = demand::tests::scenario("assembling-machine-2", &recipes);
            let mut options = LayoutOptions {
                belt_tier: crate::BeltTier::Blue,
                ..Default::default()
            };
            let render = |opts: &LayoutOptions| {
                build(&factory, &status, store, ports, &game, opts)
                    .unwrap_or_else(|e| panic!("{recipes:?}: {e}"))
            };
            let original = render(&options);
            let (width, height) = original.layout_report.dimensions();
            options.search.max_width = Some(width);
            options.search.max_height = Some(height);
            options.search.max_extra_machines = Some(original.layout_report.additional_machines);
            let fitted = render(&options);
            assert_eq!(
                fitted.blueprint_string, original.blueprint_string,
                "{recipes:?}"
            );
        }
    }

    #[test]
    fn site_limits_measure_the_factory_with_power_before_export_helpers() {
        let (store, ports) = &*demand::tests::DATA;
        let (factory, status) = demand::tests::scenario("electric-furnace", &[("iron-plate", 1.)]);
        let render = |options: &LayoutOptions| {
            build(
                &factory,
                &status,
                store,
                ports,
                &GameState::default(),
                options,
            )
        };
        let mut options = LayoutOptions::default();
        options.search.max_extra_machines = Some(0);
        options.search.seed = 17;
        options.search.placement_trials = 0;
        let result = render(&options).unwrap();
        let (w, h) = result.layout_report.dimensions();
        assert_eq!(result.production.bounds, result.layout_report.bounding_box);
        assert_eq!(result.production.entities, result.blueprint.entities.len());
        assert!(result.layout_report.routed_candidates > 0);
        options.search.max_width = Some(w);
        options.search.max_height = Some(h);
        options.include_port_labels = true;
        let labeled = render(&options).unwrap();
        assert_eq!(labeled.production.bounds, result.production.bounds);
        assert!(labeled.production.entities < labeled.blueprint.entities.len());
        options.search.max_width = Some(1);
        let error = render(&options).unwrap_err();
        assert!(error.contains("限制"), "{error}");
    }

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
            profile_id: None,
            inferred_fuels: vec![],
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
                    &parts,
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
