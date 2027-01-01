//! Numerical Factorio engine. A caller binds a frozen factory once, then may
//! solve, plan, analyse or replay it without owning a document or a workspace.
pub mod analysis;
mod boundary;
#[cfg(feature = "highs")]
pub mod column_gen;
mod combustion;
mod compile;
mod conversion;
pub mod delivery;
mod inputs;
pub mod planning;
mod report;
mod rockets;
mod routing;
mod support;

pub use compile::{
    TargetProgram, expand_located_mechanic, expand_located_mechanic_with_costs, prepare, solve,
};
pub use conversion::ResourceTransfer;
pub use planning::{AutoPlanReport, PlanMethod, PlanSummary};
pub use report::*;

use metatorio_core::{
    Context, DualVar,
    dual_var::role as port,
    resource::{FlowView, Resource},
};
use metatorio_data::store::{PrototypeGroup, PrototypeStore};
use metatorio_factorio_candidates::{Enumeration, FactoryInputs, MeasuredGrades};
use metatorio_factorio_model::{
    FactoryFrame, FactoryId, MechanicId, ProjectId, RuntimeError, check_solve_cancelled,
};
use metatorio_production::{BalanceModel, ProductionSolution};
use metatorio_solver::FailureReason;
use serde::{Deserialize, Serialize};
use std::sync::Arc;
pub(crate) type Prepared = metatorio_production::PreparedTargets<Resource, ExpandedVarId>;
/// Every Factorio operating point, including a shipment, expands to at
/// most one physical column. Conversions are a distinct namespace appended
/// after the physical prefix, in both scopes.
pub(crate) type PhysicalProblem = (BalanceModel<Resource, ExpandedVarId>, routing::Routing);

/// A missing shadow price is expected for unregulated indicators. The
/// balance builder and the quote reader must use the same classification.
pub(crate) fn unconstrained_flow(flow: &DualVar) -> bool {
    flow.is::<port::Pollution>()
}
/// Classify fully addressed ports before building the pricing cone.
fn classify_balances(
    problem: &mut BalanceModel<Resource, ExpandedVarId>,
    mut record: Option<&mut conversion::Connections>,
) -> metatorio_solver::AIndexSet<Resource> {
    let mut rocket_ports = metatorio_solver::AIndexSet::default();
    use metatorio_factorio_output::FlowChannel;
    let per_activity = record.is_some();
    let mut classify = |id: Option<ExpandedVarId>, item: &Resource| {
        let flow = item.flow();
        if flow.internal() {
            let lift = if let Some((weight, size)) =
                metatorio_core::expand::launch::batch_capacity(flow)
            {
                Some((
                    if weight {
                        DualVar::rocket_weight()
                    } else {
                        DualVar::rocket_slots()
                    },
                    FlowChannel::Batch(size),
                ))
            } else {
                metatorio_factorio_candidates::lifts::freight_capacity(flow)
                    .map(|size| (DualVar::rocket_weight(), FlowChannel::Freight(size)))
            };
            if let Some((capacity, channel)) = lift {
                let capacity = item.at_site(capacity);
                if let (Some(book), Some(ExpandedVarId::Mechanic(row))) = (&mut record, id) {
                    book.channels
                        .entry(row)
                        .or_default()
                        .push((capacity.clone(), channel));
                }
                rocket_ports.insert(capacity);
            }
            problem.exact_balance.insert(item.clone());
        } else if unconstrained_flow(flow) {
            problem.unconstrained.insert(item.clone());
        } else if flow.requires_energy_use() {
            problem.exact_balance.insert(item.clone());
        }
    };
    if per_activity {
        // Delivery needs the owner of each physical channel.
        for a in problem.activities.iter() {
            for (key, _) in a.terms() {
                classify(Some(*a.key), key);
            }
        }
    } else {
        for (key, _) in problem.activities.ports() {
            classify(None, key);
        }
    }
    for key in problem
        .sources
        .keys()
        .chain(problem.target.iter().flat_map(|t| t.coefficients.keys()))
    {
        classify(None, key);
    }
    rocket_ports
}

/// Price the same physical column for manual solve, enumeration, replay
/// and exact pricing. Do not reconstruct item handling from net LP rows.
#[inline]
pub(crate) fn local_cost<C, K: Eq + std::hash::Hash>(
    column: &metatorio_core::ExpandedVariable<C, K>,
    costs: &metatorio_factorio_model::OrbitalTransportCosts,
) -> f64 {
    metatorio_factorio_candidates::routes::device_cost(column.cost, column.items_per_second, costs)
}

mod cleanup;
pub use cleanup::{Usage, usage};

#[cfg(all(test, feature = "highs"))]
mod fixtures;
