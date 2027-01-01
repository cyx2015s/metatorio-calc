use crate::{FlowChannel, ResourceTransfer};
use metatorio_core::{Location, PlanColumn, Resource, expand::AddressedFlows};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

macro_rules! id_type {
    ($name:ident) => {
        #[cfg_attr(feature = "specta", derive(specta::Type))]
        #[derive(
            Debug,
            Clone,
            Copy,
            Default,
            PartialEq,
            Eq,
            Hash,
            PartialOrd,
            Ord,
            Serialize,
            Deserialize,
            JsonSchema,
        )]
        #[serde(transparent)]
        pub struct $name(pub u64);

        impl From<u64> for $name {
            fn from(value: u64) -> Self {
                Self(value)
            }
        }

        impl From<$name> for u64 {
            fn from(value: $name) -> Self {
                value.0
            }
        }
    };
}

id_type!(FactoryId);
id_type!(MechanicId);

#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FuelDraw {
    /// Enabled item conversion row, including the exact fuel quality.
    pub source: MechanicId,
    pub watts: f64,
    /// Signed totals per second, including pollutants absent in the unit preview.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub emission_delta: Vec<ResourceBalance>,
}

#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MechanicSolution {
    /// Present exactly when the row carries its own physical site.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub location: Option<Location>,
    /// Only non-shared physical ports, in this solution's coordinate system.
    /// The exposed flow keeps its public unit. A channel qualifies that
    /// same rate, never adds a second source or consumption.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub channels: Vec<(Resource, FlowChannel)>,
    /// None for a plain compatibility group. In a metered group only these
    /// draws may have a non-unit multiplier. The remainder burns at 1x.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fuel_draws: Option<Vec<FuelDraw>>,
    pub mechanic: MechanicId,
    pub amount: f64,
    /// Unit cost in the factory objective, before multiplying by load.
    pub cost: f64,
}

#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ResourceBalance {
    pub resource: Resource,
    pub amount: f64,
}

impl ResourceTransfer {
    /// Scale a physical assignment and all its outputs together.
    pub fn scaled(&self, load: f64) -> Self {
        let mut out = self.clone();
        out.amount *= load;
        if let Some((_, w)) = &mut out.heat {
            *w *= load;
        }
        out
    }
}

/// Realized physical ports. FuelDraw differences are already totals per second.
pub struct SolvedActivity<'a> {
    pub row: &'a MechanicSolution,
    pub definition: &'a PlanColumn,
    pub ports: AddressedFlows,
}

impl SolvedActivity<'_> {
    pub fn machines(&self) -> Option<f64> {
        self.definition
            .components()
            .machine
            .map(|_| self.row.amount)
    }
}
