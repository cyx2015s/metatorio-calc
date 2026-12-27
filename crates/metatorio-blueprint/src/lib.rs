//! Factorio 2.1 production blueprints. A solved plan enters the layout search once.

pub mod belt_lanes;
mod belt_routing;
pub mod boundary;
pub mod catalog;
pub mod dense;
pub mod extract;
pub mod fluid_ports;
pub mod layout;
mod logistics_quality;
pub use logistics_quality::LogisticsQuality;
pub mod sandbox_io;
pub mod schema;
mod surface;
pub mod topology;
pub mod verify;

pub use catalog::RoboportSpec;
pub use dense::build as build_factory_blueprint;
pub use extract::{
    ColdStartLoop, ColdStartSeed, ConvertedTerrainMechanic, ExtractError, FactoryPlan,
};
pub use fluid_ports::{FluidPortDef, FluidPortKind, FluidPortRegistry};
pub use layout::{
    BeltSpec, BeltTier, InputSide, LayoutError, LayoutOptions, LayoutReport, OutputChest,
    ProductionPort, SearchLimits,
};
pub use schema::{
    Blueprint, CodecError, FACTORIO_2_1_VERSION, decode_blueprint_string, encode_blueprint_string,
};
pub use topology::ArmRateGap;
pub use verify::{
    VerificationReport, verify_blueprint, verify_blueprint_with_prototypes, verify_generated,
};

#[derive(Debug, Clone)]
pub struct GeneratedBlueprint {
    /// Measured before adding optional port labels and test fixtures.
    pub production: ProductionFootprint,
    pub plan: FactoryPlan,
    pub blueprint: Blueprint,
    pub blueprint_string: String,
    pub layout_report: LayoutReport,
    pub verification: VerificationReport,
}

#[derive(Debug, Clone, Copy)]
pub struct ProductionFootprint {
    pub bounds: (i32, i32, i32, i32),
    pub entities: usize,
    pub poles: usize,
    pub wires: usize,
}

impl GeneratedBlueprint {
    /// Only factory entities, each with (left, top, width, height) in tiles.
    /// Optional test equipment is appended after the production area is finalized.
    pub fn production_entities<'a>(
        &'a self,
        options: &LayoutOptions,
    ) -> impl Iterator<Item = (&'a schema::BlueprintEntity, (i32, i32, i32, i32))> {
        let geometry = topology::Geometry::new(&self.plan, options);
        self.blueprint
            .entities
            .iter()
            .take(self.production.entities)
            .map(move |entity| (entity, geometry.rect(entity)))
    }
}

impl LayoutReport {
    fn compact_score(&self) -> (i64, usize, usize, usize) {
        (
            self.area(),
            self.total_machines,
            self.total_entities,
            self.total_poles,
        )
    }

    pub fn dimensions(&self) -> (u32, u32) {
        let (x0, y0, x1, y1) = self.bounding_box;
        (x1.abs_diff(x0) + 1, y1.abs_diff(y0) + 1)
    }

    pub fn area(&self) -> i64 {
        let (x0, y0, x1, y1) = self.bounding_box;
        (i64::from(x1) - i64::from(x0) + 1) * (i64::from(y1) - i64::from(y0) + 1)
    }
}
#[cfg(test)]
mod tests;

pub use catalog::{BeltFamily, InserterSpec, LogisticsCatalog, PipeFamily, PoleSpec, TechBonuses};
