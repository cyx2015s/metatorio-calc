//! Factorio 2.1 Main Bus blueprint generator for `metatorio-calc`.

pub mod belt_lanes;
mod belt_routing;
pub mod bus_fabric;
pub mod bus_opt;
pub mod catalog;
pub mod compact;
pub mod extract;
pub mod floorplan;
pub mod fluid_ports;
pub mod layout;
mod pathfinder;
pub mod sandbox_io;
pub mod schema;
mod segment_router;
pub mod topology;
pub mod verify;

pub use bus_fabric::{BeltSpec, BusFabric};
pub use bus_opt::{BusOptimizationReport, BusTrack, SegmentFlowSummary};
pub use extract::{
    BusPlan, ColdStartLoop, ConvertedTerrainMechanic, ExtractError, extract_bus_plan,
};
pub use fluid_ports::{FluidPortDef, FluidPortKind, FluidPortRegistry};
pub use layout::{BeltTier, LayoutError, LayoutOptions, LayoutReport, generate_main_bus_blueprint};
pub use schema::{
    Blueprint, CodecError, FACTORIO_2_1_VERSION, decode_blueprint_string, encode_blueprint_string,
};
pub use verify::{VerificationReport, verify_blueprint, verify_blueprint_with_prototypes};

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
}

impl LayoutReport {
    fn area(&self) -> i64 {
        let (x0, y0, x1, y1) = self.bounding_box;
        (i64::from(x1) - i64::from(x0) + 1) * (i64::from(y1) - i64::from(y0) + 1)
    }
}

#[derive(Debug, Clone, Copy)]
pub struct ClusteredLayoutComparison {
    pub baseline_area: Option<i64>,
    pub candidate_area: Option<i64>,
    pub baseline_pipe_extent: Option<i32>,
    pub candidate_pipe_extent: Option<i32>,
    pub candidate_verified: bool,
    pub used_candidate: bool,
}

/// Try a cluster-seeded bus order. When both builds pass verification, it must
/// save area and improve the area weighted by the longest pipeline extent.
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
    let candidate = extract_factory_graph_with_game(factory, status, store, game, belt_speed)
        .ok()
        .and_then(|graph| {
            let partition = fafp_ns_partition(&graph, &SplitCostConfig::default(), false);
            floorplan::cluster_branch_ranks(&graph, &partition)
        })
        .and_then(|ranks| {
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
            .ok()?;
            finish_blueprint(plan, store, fluid_ports, options).ok()
        });

    let weighted_area = |bp: &GeneratedBlueprint| {
        i128::from(bp.layout_report.area()) * i128::from(bp.verification.max_pipe_extent.max(1))
    };
    let mut comparison = ClusteredLayoutComparison {
        baseline_area: baseline.as_ref().ok().map(|bp| bp.layout_report.area()),
        candidate_area: candidate.as_ref().map(|bp| bp.layout_report.area()),
        baseline_pipe_extent: baseline
            .as_ref()
            .ok()
            .map(|bp| bp.verification.max_pipe_extent),
        candidate_pipe_extent: candidate.as_ref().map(|bp| bp.verification.max_pipe_extent),
        candidate_verified: candidate.as_ref().is_some_and(|bp| bp.verification.passed),
        used_candidate: false,
    };
    if let Some(candidate) = candidate
        && candidate.verification.passed
        && !baseline.as_ref().is_ok_and(|bp| {
            bp.verification.passed
                && (bp.layout_report.area() <= candidate.layout_report.area()
                    || weighted_area(bp) <= weighted_area(&candidate))
        })
    {
        comparison.used_candidate = true;
        return Ok((candidate, comparison));
    }
    baseline.map(|bp| (bp, comparison))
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
    let plan = extract::extract_with_options(
        factory,
        status,
        store,
        fluid_ports,
        game,
        options.effective_belt_spec().items_per_sec,
        options,
    )
    .map_err(BlueprintPipelineError::Extract)?;
    finish_blueprint(plan, store, fluid_ports, options)
}

fn finish_blueprint(
    plan: BusPlan,
    store: &PrototypeStore,
    fluid_ports: &FluidPortRegistry,
    options: &LayoutOptions,
) -> Result<GeneratedBlueprint, BlueprintPipelineError> {
    let (blueprint, report) = generate_main_bus_blueprint(&plan, fluid_ports, options)
        .map_err(BlueprintPipelineError::Layout)?;
    let (mut blueprint, mut layout_report, mut verification) =
        finish_layout(blueprint, report, &plan, store, fluid_ports, options);
    for packing in layout::packing_candidates(&plan, fluid_ports, options) {
        let Ok((packed, report)) = layout::generate_rows(&plan, fluid_ports, options, packing) else {
            continue;
        };
        let (packed, report, check) =
            finish_layout(packed, report, &plan, store, fluid_ports, options);
        if check.passed && (!verification.passed || report.area() < layout_report.area()) {
            (blueprint, layout_report, verification) = (packed, report, check);
        }
    }
    let blueprint_string =
        encode_blueprint_string(&blueprint).map_err(BlueprintPipelineError::Codec)?;
    Ok(GeneratedBlueprint {
        plan,
        blueprint,
        blueprint_string,
        layout_report,
        verification,
    })
}

fn finish_layout(
    mut blueprint: Blueprint,
    mut layout_report: LayoutReport,
    plan: &BusPlan,
    store: &PrototypeStore,
    fluid_ports: &FluidPortRegistry,
    options: &LayoutOptions,
) -> (Blueprint, LayoutReport, VerificationReport) {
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
    let verification = verify::verify_layout(
        &blueprint,
        options,
        Some((plan, &layout_report)),
        Some(fluid_ports),
        Some(store),
    );
    (blueprint, layout_report, verification)
}

#[cfg(test)]
mod tests;

pub use catalog::{BeltFamily, InserterSpec, LogisticsCatalog, PipeFamily, PoleSpec, TechBonuses};
