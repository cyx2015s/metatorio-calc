//! Factorio 2.1 compact assembly and main bus synthesis.

pub mod belt_lanes;
pub mod boundary;
mod belt_routing;
pub mod bus_fabric;
pub mod bus_opt;
pub mod catalog;
pub mod compact;
pub mod dense;
pub mod extract;
pub mod floorplan;
pub mod fluid_ports;
pub mod layout;
mod pathfinder;
pub mod sandbox_io;
pub mod schema;
mod search;
mod segment_router;
use search::finish_blueprint;
mod selection;
pub use selection::{ClusteredLayoutComparison, LayoutDecision};
pub mod topology;
pub mod verify;

pub use bus_fabric::{BeltSpec, BusFabric};
pub use bus_opt::{BusOptimizationReport, BusTrack, SegmentFlowSummary};
pub use extract::{
    BandPressure, BusPlan, ColdStartLoop, ColdStartSeed, ConvertedTerrainMechanic, ExtractError,
    band_pressure, extract_bus_plan,
};
pub use fluid_ports::{FluidPortDef, FluidPortKind, FluidPortRegistry};
pub use layout::{BeltTier, LayoutError, LayoutOptions, LayoutReport, generate_main_bus_blueprint};
pub use schema::{
    Blueprint, CodecError, FACTORIO_2_1_VERSION, decode_blueprint_string, encode_blueprint_string,
};
pub use topology::ArmRateGap;
pub use verify::{
    VerificationReport, verify_blueprint, verify_blueprint_with_prototypes, verify_generated,
};

use metatorio_core::GameState;
use metatorio_data::store::PrototypeStore;
use metatorio_runtime::cluster::{
    SplitCostConfig, extract_factory_graph_with_game, fafp_ns_partition,
};
use metatorio_runtime::document::FactoryDocument;
use metatorio_runtime::solve::SolveStatus;

#[derive(Debug, Clone)]
pub struct GeneratedBlueprint {
    pub plan: BusPlan,
    pub blueprint: Blueprint,
    pub blueprint_string: String,
    pub layout_report: LayoutReport,
    pub verification: VerificationReport,
    /// The selected order balances parallel paths before applying geometry.
    pub balanced_bands: bool,
}

impl LayoutReport {
    fn compact_score(&self) -> (i64, usize, usize, usize) {
        (self.area(), self.total_machines, self.total_entities, self.total_poles)
    }

    fn has_fewer_risks_or_saves_area(&self, previous: &Self) -> bool {
        let rank = |r: &Self| (r.unmetered_inputs.len(), r.unsorted_exports.len(), r.area());
        rank(self) < rank(previous)
    }

    fn area(&self) -> i64 {
        let (x0, y0, x1, y1) = self.bounding_box;
        (i64::from(x1) - i64::from(x0) + 1) * (i64::from(y1) - i64::from(y0) + 1)
    }
}

/// Compare the default routing with a cluster-seeded alternative.
/// Never trade static validity or increased parallel-route contention
/// for a smaller footprint.
pub fn build_clustered_factory_blueprint(
    factory: &FactoryDocument,
    status: &SolveStatus,
    store: &PrototypeStore,
    fluid_ports: &FluidPortRegistry,
    game: &GameState,
    options: &LayoutOptions,
) -> Result<(GeneratedBlueprint, ClusteredLayoutComparison), BlueprintPipelineError> {
    let baseline = build_factory_blueprint(factory, status, store, fluid_ports, game, options);
    let belt_speed = options.effective_belt_spec().items_per_sec;
    let candidate = (|| {
        if baseline.as_ref().is_ok_and(|bp| {
            !bp.plan.cold_start_loops.is_empty()
                && (bp.layout_report.additional_machines > 0 || !bp.plan.bus_opt.lines.is_empty())
        }) {
            // Clustering the original unrounded graph would undo fuel
            // headroom and reconnect isolated perishable return loops.
            return Err(LayoutDecision::NoAlternative);
        }
        let graph = extract_factory_graph_with_game(factory, status, store, game, belt_speed)
            .map_err(|_| LayoutDecision::BuildFailed)?;
        let partition = fafp_ns_partition(&graph, &SplitCostConfig::default(), false);
        let ranks = floorplan::cluster_branch_ranks(&graph, &partition)
            .ok_or(LayoutDecision::NoAlternative)?;
        let plan = extract::extract_with_branch_ranks(
            factory,
            status,
            store,
            fluid_ports,
            game,
            belt_speed,
            options,
            Some(&ranks),
        )
        .map_err(|_| LayoutDecision::BuildFailed)?
        .plan;
        // Different starting orders can converge to the same physical
        // problem. Ignore search cost metadata when comparing plans.
        if let Ok(base) = &baseline
            && same_layout_inputs(&base.plan, &plan)
        {
            return Err(LayoutDecision::SamePlan);
        }
        let mut bp = finish_blueprint(plan, store, fluid_ports, options, RoutingOrder::Compact)
            .map_err(|_| LayoutDecision::BuildFailed)?;
        layout::power::optimize(&mut bp, store, fluid_ports, options);
        if let Ok(base) = &baseline
            && base.verification.passed
            && boundary::measure(&base.plan, &base.layout_report, options).is_minimal()
            && !boundary::measure(&bp.plan, &bp.layout_report, options).is_minimal()
        {
            return Err(LayoutDecision::NoAlternative);
        }
        Ok(bp)
    })();
    let comparison = ClusteredLayoutComparison::evaluate(
        baseline.as_ref().ok(),
        candidate.as_ref().map_err(|reason| *reason),
    );
    if comparison.used_candidate
        && let Ok(bp) = candidate
    {
        return Ok((bp, comparison));
    }
    baseline.map(|bp| (bp, comparison))
}

fn same_layout_inputs(a: &BusPlan, b: &BusPlan) -> bool {
    // Both plans originate from the same solved factory and layout options.
    // Compare the ordered equipment, rates, active intervals and exit roles.
    a.branches == b.branches
        && a.bus_opt.item_tracks == b.bus_opt.item_tracks
        && a.bus_opt.fluid_tracks == b.bus_opt.fluid_tracks
        && a.bus_opt.segment_flows == b.bus_opt.segment_flows
        && a.overflow_items == b.overflow_items
        && a.overflow_fluids == b.overflow_fluids
}

#[derive(Debug)]
pub enum BlueprintPipelineError {
    Extract(ExtractError),
    Layout(LayoutError),
    Codec(CodecError),
}

impl std::fmt::Display for BlueprintPipelineError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Extract(e) => write!(f, "{e}"),
            Self::Layout(e) => write!(f, "{e}"),
            Self::Codec(e) => write!(f, "{e}"),
        }
    }
}

impl std::error::Error for BlueprintPipelineError {}

pub fn build_factory_blueprint(
    factory: &FactoryDocument,
    status: &SolveStatus,
    store: &PrototypeStore,
    fluid_ports: &FluidPortRegistry,
    game: &GameState,
    options: &LayoutOptions,
) -> Result<GeneratedBlueprint, BlueprintPipelineError> {
    let compact = dense::build(factory, status, store, fluid_ports, game, options);
    let bus = build_bus_blueprint(factory, status, store, fluid_ports, game, options);
    let Ok(candidate) = compact else { return bus };
    if bus.as_ref().is_ok_and(|bp| {
        bp.verification.passed
            && bp.layout_report.compact_score() < candidate.layout_report.compact_score()
            && boundary::measure(&bp.plan, &bp.layout_report, options).is_minimal()
    }) {
        bus
    } else {
        Ok(candidate)
    }
}

/// Original bus engine, including partitioning. Keep it independently
/// callable for topology-specific regression tests and area comparisons.
pub fn build_bus_blueprint(
    factory: &FactoryDocument,
    status: &SolveStatus,
    store: &PrototypeStore,
    fluid_ports: &FluidPortRegistry,
    game: &GameState,
    options: &LayoutOptions,
) -> Result<GeneratedBlueprint, BlueprintPipelineError> {
    let mut bp = route_factory(factory, status, store, fluid_ports, game, options)?;
    layout::power::optimize(&mut bp, store, fluid_ports, options);
    Ok(bp)
}

fn route_factory(
    factory: &FactoryDocument,
    status: &SolveStatus,
    store: &PrototypeStore,
    fluid_ports: &FluidPortRegistry,
    game: &GameState,
    options: &LayoutOptions,
) -> Result<GeneratedBlueprint, BlueprintPipelineError> {
    let extract::Extracted{plan,raw} = extract::extract_with_options(
        factory,
        status,
        store,
        fluid_ports,
        game,
        options.effective_belt_spec().items_per_sec,
        options,
    )
    .map_err(BlueprintPipelineError::Extract)?;
    if let Some((mut line, copies)) = extract::renewal::isolate(&raw, &plan, fluid_ports, options) {
        extract::renewal::refresh_seeds(&mut line, store);
        let candidate = if copies == 1 {
            single_bus(line, store, fluid_ports, options, BusScope::Factory)
        } else {
            // All copies have the same geometry, even when the target
            // changes their common share. Route and certify it only once.
            let mut joint = plan.clone();
            joint.cold_start_loops.clone_from(&line.cold_start_loops);
            for seed in joint.cold_start_loops.iter_mut().flat_map(|c| &mut c.seeds) {
                seed.machines *= copies;
            }
            search::compose(
                joint,
                extract::lines::Partitions::copies(line, copies),
                store,
                fluid_ports,
                options,
            )
        };
        if let Ok(mut fresh) = candidate
            && fresh.verification.passed
            && fresh.layout_report.unmetered_inputs.is_empty()
            && fresh.layout_report.unsorted_exports.is_empty()
            && fresh
                .plan
                .cold_start_loops
                .iter()
                .all(|c| !c.seeds.is_empty())
        {
            let original = plan.branches.iter().map(|b| b.machine_count).sum();
            fresh.layout_report.additional_machines =
                fresh.layout_report.total_machines.saturating_sub(original);
            return Ok(fresh);
        }
    }
    let parallel = if options.single_bus || options.keep_bus_straight {
        None
    } else {
        (plan.target_outputs.len() > 1 && band_pressure(&plan).split_transfers >= 4)
            .then(|| extract::lines::partition(&raw, &plan, fluid_ports, options))
            .flatten()
            .or_else(|| extract::lines::equal_shares(&raw, &plan, fluid_ports, options))
    };
    match parallel {
        Some(parts) => search::compose(plan, parts, store, fluid_ports, options),
        None => single_bus(plan, store, fluid_ports, options, BusScope::Factory),
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum BusScope {
    Factory,
    Independent,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum RoutingOrder {
    Compact,
    Balanced(BusScope),
}

fn single_bus(
    plan: BusPlan,
    store: &PrototypeStore,
    fluid_ports: &FluidPortRegistry,
    options: &LayoutOptions,
    scope: BusScope,
) -> Result<GeneratedBlueprint, BlueprintPipelineError> {
    use extract::grouping::{self, Placement};
    // Dedicated short pickups can reduce the integer machine count
    // dramatically. Route the smaller bank first. The ordinary plan is
    // still available if the extra terminals cannot be connected.
    if let Some(individual) = grouping::individual(&plan, fluid_ports, options)
        && let Ok(bp) = finish_blueprint(
            individual,
            store,
            fluid_ports,
            options,
            RoutingOrder::Compact,
        )
        && bp.verification.passed
        && bp.layout_report.unmetered_inputs.is_empty()
        && bp.layout_report.unsorted_exports.is_empty()
    {
        return Ok(bp);
    }
    let placement = match scope {
        BusScope::Factory => Placement::Local,
        // With several full lanes of one intermediate, adjacent
        // producers avoid shipping each feed across the whole panel.
        BusScope::Independent if options.belt_stack_size > 1 => Placement::Local,
        BusScope::Independent => Placement::Parallel,
    };
    let alternative = grouping::proposed(&plan, fluid_ports, options, placement);
    let originally_installed = plan.branches.iter().map(|b| b.machine_count).sum::<usize>();
    let baseline = || ordinary_bus(plan, store, fluid_ports, options, scope);
    let Some(mut grouped) = alternative else {
        return baseline();
    };
    if scope == BusScope::Independent {
        extract::lines::reserve_shared_capacity(
            &mut grouped.branches,
            &grouped.external_items,
            options.effective_belt_spec().items_per_sec,
        );
        if grouped.bus_opt.allocation == bus_opt::Allocation::Dedicated {
            grouping::reserve_dedicated(&mut grouped, options.effective_belt_spec().items_per_sec);
        }
    }
    let (base, alternative) = rayon::join(baseline, || {
        finish_blueprint(
            grouped,
            store,
            fluid_ports,
            options,
            RoutingOrder::Balanced(scope),
        )
    });
    let Ok(mut alt) = alternative else {
        return base;
    };
    if !alt.verification.passed
        || !alt.layout_report.unmetered_inputs.is_empty()
        || !alt.layout_report.unsorted_exports.is_empty()
    {
        return base;
    }
    if let Ok(old) = &base
        && old.verification.passed
        && !selection::prefer_grouped(old, &alt, options)
    {
        return base;
    }
    alt.layout_report.additional_machines = alt
        .layout_report
        .total_machines
        .saturating_sub(originally_installed);
    Ok(alt)
}

fn ordinary_bus(
    mut plan: BusPlan,
    store: &PrototypeStore,
    fluid_ports: &FluidPortRegistry,
    options: &LayoutOptions,
    scope: BusScope,
) -> Result<GeneratedBlueprint, BlueprintPipelineError> {
    let reserve = |p: &mut BusPlan| {
        if scope == BusScope::Independent && p.cold_start_loops.is_empty() {
            extract::lines::reserve_shared_capacity(
                &mut p.branches,
                &p.external_items,
                options.effective_belt_spec().items_per_sec,
            );
        }
    };
    if let Some(mut balanced) = extract::upstream_candidate(
        &plan,
        fluid_ports,
        options.effective_belt_spec().items_per_sec,
    ) {
        reserve(&mut balanced);
        if let Ok(bp) = finish_blueprint(
            balanced,
            store,
            fluid_ports,
            options,
            RoutingOrder::Balanced(scope),
        ) && bp.verification.passed
        {
            return Ok(bp);
        }
    }
    reserve(&mut plan);
    finish_blueprint(plan, store, fluid_ports, options, RoutingOrder::Compact)
}

fn finish_layout(
    mut blueprint: Blueprint,
    mut layout_report: LayoutReport,
    plan: &BusPlan,
    store: &PrototypeStore,
    fluid_ports: &FluidPortRegistry,
    options: &LayoutOptions,
) -> (Blueprint, LayoutReport, VerificationReport) {
    layout::outlets::collect(&mut blueprint, &mut layout_report, plan, options);
    if options.include_port_labels || options.include_sandbox_io {
        let catalog = LogisticsCatalog::from_store(store, fluid_ports, None);
        sandbox_io::attach_port_helpers(
            &mut blueprint,
            &mut layout_report,
            plan,
            store,
            Some(&catalog),
            options,
        );
    }
    let verification = verify_generated(
        &blueprint,
        options,
        plan,
        &layout_report,
        store,
        fluid_ports,
    );
    (blueprint, layout_report, verification)
}

#[cfg(test)]
mod tests;

pub use catalog::{BeltFamily, InserterSpec, LogisticsCatalog, PipeFamily, PoleSpec, TechBonuses};
