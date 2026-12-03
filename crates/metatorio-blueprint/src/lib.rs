//! Factorio 2.1 Main Bus blueprint generator for `metatorio-calc`.

pub mod bus_fabric;
pub mod bus_opt;
pub mod catalog;
pub mod compact;
pub mod topology;
pub mod extract;
pub mod fluid_ports;
pub mod layout;
mod pathfinder;
pub mod sandbox_io;
pub mod schema;
pub mod verify;

pub use bus_fabric::{BeltSpec, BusFabric};
pub use bus_opt::{BusOptimizationReport, BusTrack, SegmentFlowSummary};
pub use extract::{BusPlan, ColdStartLoop, ConvertedTerrainMechanic, ExtractError, extract_bus_plan};
pub use fluid_ports::{FluidPortDef, FluidPortKind, FluidPortRegistry};
pub use layout::{BeltTier, LayoutError, LayoutOptions, LayoutReport, generate_main_bus_blueprint};
pub use schema::{
    Blueprint, CodecError, FACTORIO_2_1_VERSION, decode_blueprint_string, encode_blueprint_string,
};
pub use verify::{VerificationReport, verify_blueprint, verify_blueprint_with_prototypes};

use metatorio_core::GameState;
use metatorio_data::store::PrototypeStore;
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
    let (mut blueprint, mut layout_report) =
        generate_main_bus_blueprint(&plan, fluid_ports, options)
            .map_err(BlueprintPipelineError::Layout)?;
    if options.include_port_labels || options.include_sandbox_io {
        let catalog = LogisticsCatalog::from_store(store, fluid_ports, None);
        sandbox_io::attach_port_helpers(
            &mut blueprint,
            &mut layout_report,
            &plan,
            store,
            Some(&catalog),
            options,
        );
    }
    let verification = verify::verify_layout(
        &blueprint,
        options,
        Some((&plan, &layout_report)),
        Some(fluid_ports),
        Some(store),
    );
    if !verification.item_transport_errors.is_empty() {
        return Err(BlueprintPipelineError::Layout(LayoutError::ItemTopology(
            topology::describe_item_transport_errors(&verification.item_transport_errors),
        )));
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

#[cfg(test)]
mod tests;

pub use catalog::{BeltFamily, InserterSpec, LogisticsCatalog, PipeFamily, PoleSpec, TechBonuses};
