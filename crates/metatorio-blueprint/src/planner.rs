//! Strategy selection is independent of extraction. A planner chooses
//! what to place; the common verifier and exporter remain host-owned.
mod activity;
mod contract;
pub use contract::{EquipmentCheck, EquipmentContract, InstalledDevice};
mod effects;
pub use effects::{LayoutEffects, RecipeAllocation};
mod host;
pub(crate) mod material;
pub use host::{build, build_with_budget, build_with_planner, build_with_planners};
pub(crate) mod equipment;
mod utility;

use std::sync::Arc;

use metatorio_core::Mechanic;
use metatorio_runtime::{MechanicId, analysis::SolvedLoads};
use serde::Serialize;

use crate::{Blueprint, FactoryPlan, LayoutOptions, LayoutReport, ProductionDemand, dense};

pub use activity::{ActivityPort, BlueprintActivity, DeviceLoad, DevicePlacement};
pub use equipment::{AgingBank, SolarArray};
pub use utility::{FluidCircuit, FluidContact, FluidPower};

/// Return None only for a different kind of installation. A failed attempt
/// is an error, not permission to silently change the requested scope.
pub trait Planner: Send + Sync {
    fn id(&self) -> &str;
    fn label(&self) -> &str;
    fn propose<'a>(
        &self,
        demand: &'a ProductionDemand<'_>,
        options: &LayoutOptions,
    ) -> Result<Option<Proposal<'a>>, String>;
}

#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct PlannerInfo {
    pub id: String,
    pub label: String,
}

impl From<&dyn Planner> for PlannerInfo {
    fn from(p: &dyn Planner) -> Self {
        Self {
            id: p.id().into(),
            label: p.label().into(),
        }
    }
}

/// The host owns the selection and order. Preserve the production area as
/// the default on a mixed site. Every implementation can also be selected
/// on its own to build another part of the *same* solved plant.
pub fn standard_planners() -> Vec<Arc<dyn Planner>> {
    vec![
        Arc::new(Dense),
        Arc::new(FluidPower),
        Arc::new(SolarArray),
        Arc::new(AgingBank),
    ]
}

/// A proposal is tied to the immutable input frame, not a serialized
/// claim of success. Neither the static verdict nor the output string is
/// supplied by the planner.
pub struct Proposal<'a> {
    source: &'a ProductionDemand<'a>,
    blueprint: Blueprint,
    plan: FactoryPlan,
    layout: LayoutReport,
}

impl<'a> Proposal<'a> {
    /// Place the entire canonical material plan using a different algorithm.
    /// The host derives the original unsplit branches, their loads and the
    /// boundary from the solve, not from the proposed geometry.
    pub fn material(
        source: &'a ProductionDemand<'_>,
        options: &LayoutOptions,
        blueprint: Blueprint,
        layout: LayoutReport,
    ) -> Result<Self, String> {
        if !layout.beacon_adjustments.is_empty() {
            // A free-form multiplier is not a certificate. Only the bank
            // search currently supplies a re-expanded effect profile.
            return Err("外部物料布局须保留原始覆盖，不能声明未核对的信标倍率。".into());
        }
        let plan = source.material_plan(options).map_err(|e| e.to_string())?;
        Ok(Self::placed(source, blueprint, plan, layout))
    }

    /// Place independent equipment using a different arrangement and, for
    /// aging, a different accessible container. Counts, identities and tile
    /// sizes are recomputed on receipt.
    pub fn equipment(
        source: &'a ProductionDemand<'_>,
        container: Option<&str>,
        blueprint: Blueprint,
        placements: impl IntoIterator<Item = (MechanicId, u32)>,
    ) -> Result<Self, String> {
        let mut plan = source
            .equipment_plan(container)
            .map_err(|e| e.to_string())?;
        equipment::bind(&mut plan, &blueprint, placements)?;
        Ok(Self::installation(source, blueprint, plan))
    }

    /// The same independent-device witness with an explicit site boundary
    /// and per-entity loads (instead of equal sharing). Selecting a sub-site
    /// cannot remove loads or exempt any source from budget verification.
    pub fn assigned(
        source: &'a ProductionDemand<'_>,
        container: Option<&str>,
        onsite: impl IntoIterator<Item = MechanicId>,
        blueprint: Blueprint,
        placements: impl IntoIterator<Item = (MechanicId, DevicePlacement)>,
    ) -> Result<Self, String> {
        let mut plan = source
            .equipment_plan_for(container, onsite)
            .map_err(|e| e.to_string())?;
        equipment::assign(&mut plan, &blueprint, placements)?;
        Ok(Self::installation(source, blueprint, plan))
    }

    fn installation(
        source: &'a ProductionDemand<'_>,
        blueprint: Blueprint,
        plan: FactoryPlan,
    ) -> Self {
        let layout = LayoutReport {
            label: plan.name.clone(),
            routed_candidates: 1,
            ..Default::default()
        };
        Self::placed(source, blueprint, plan, layout)
    }

    fn placed(
        source: &'a ProductionDemand<'_>,
        blueprint: Blueprint,
        plan: FactoryPlan,
        layout: LayoutReport,
    ) -> Self {
        let loads = SolvedLoads::new(source.factory, source.status, source.context());
        Self::capture(source, blueprint, plan, layout, &loads)
    }

    pub(crate) fn capture(
        source: &'a ProductionDemand<'_>,
        blueprint: Blueprint,
        mut plan: FactoryPlan,
        layout: LayoutReport,
        loads: &SolvedLoads<'_>,
    ) -> Self {
        let result = if layout.beacon_adjustments.is_empty() {
            plan.check_loads(source, loads, &[])
        } else {
            dense::operating_point::check(source, loads, &plan, &layout)
        };
        if let Err(reason) = result {
            plan.unverified_production
                .push(if layout.beacon_adjustments.is_empty() {
                    reason
                } else {
                    format!("信标覆盖已调整，{reason}。请核对负载或固定原覆盖。")
                });
        }
        Self {
            source,
            blueprint,
            plan,
            layout,
        }
    }
}

/// Existing dense search, including its structured packers, feedback
/// circuits, free placement budget and material-equivalent alternatives.
pub struct Dense;

impl Planner for Dense {
    fn id(&self) -> &str {
        "factorio.dense"
    }
    fn label(&self) -> &str {
        "生产区 · 紧凑物流"
    }
    fn propose<'a>(
        &self,
        demand: &'a ProductionDemand<'_>,
        options: &LayoutOptions,
    ) -> Result<Option<Proposal<'a>>, String> {
        if !demand
            .activities()
            .any(|row| matches!(row.mechanic, Mechanic::Recipe(_)))
        {
            return Ok(None);
        }
        dense::search(demand, options).map(Some)
    }
}
