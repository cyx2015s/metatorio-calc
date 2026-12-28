//! A direct-contact alternative for power and process heat machines.
//! The producer and consumer load need not be one machine each. A planner
//! may choose different arrangements; the checker reconstructs the actual
//! independent fluid systems from oriented, facing fluid-box connections.
mod contacts;
mod strips;

use super::{Planner, Proposal};
use crate::{LayoutOptions, ProductionDemand};
pub(super) use contacts::circuits;
use metatorio_core::{DualVar, Mechanic};
use serde::{Deserialize, Serialize};

#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FluidContact {
    pub entity: u32,
    /// Hand-off tile adjacent to this entity. No pipe has been placed.
    pub tile: (i32, i32),
    /// Cardinal direction **outward** from the entity, irrespective of
    /// whether this box supplies or consumes fluid.
    pub direction: u8,
}

#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FluidCircuit {
    pub flow: DualVar,
    /// Signed external requirement of this connected component. Zero
    /// means its members can balance each other at the proposed loads.
    pub rate: f64,
    pub entities: Vec<u32>,
    pub links: Vec<(u32, u32)>,
    pub access: Option<FluidContact>,
}

pub struct FluidPower;

fn thermal(m: &Mechanic) -> bool {
    matches!(m, Mechanic::Boiler(_) | Mechanic::Generator(_))
}

impl Planner for FluidPower {
    fn id(&self) -> &str {
        "factorio.fluid-power"
    }
    fn label(&self) -> &str {
        "锅炉与发电机 · 直连设备"
    }
    fn propose<'a>(
        &self,
        d: &'a ProductionDemand<'_>,
        options: &LayoutOptions,
    ) -> Result<Option<Proposal<'a>>, String> {
        if !d.activities().any(|r| thermal(r.mechanic))
            || d.activities().any(|r| {
                !thermal(r.mechanic)
                    && !matches!(
                        r.mechanic,
                        Mechanic::TileExtract(_) | Mechanic::Mining(_) | Mechanic::ItemFuel(_)
                    )
            })
        {
            return Ok(None);
        }
        strips::pack(d, options).map(Some)
    }
}
