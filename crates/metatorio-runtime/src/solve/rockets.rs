//! A public capacity is an aggregate, not evidence that an object fits.
//!
//! For each active site and unit let P_i be output of the i-th rocket
//! capacity, L_i local launches of that size and C the export weight.
//! Keep the ordinary balance W = sum(P_i - L_i) - C + purchases. Named
//! launches receive a second coefficient on the exact batch. Freight
//! receives one on the least class capable of holding one whole object.
//! Supply can pass to freight and then only down the ladder. A purchase
//! has no vehicle, so it may cover any deficit q_i.
//!
//! To see why this cannot relabel small physical rockets as large ones,
//! sum the private equalities. In an open surplus model, discarded private
//! amounts d_i must also be debited from W. Then W = purchases - sum(q_i)
//! minus exports too heavy for *every* silo. An exact row cannot discard.
//! A target instead permits physical withdrawals up to its net export.
//! Gross public flows are restored when decoding, including unused lift.
//!
//! Cargo remains a steady divisible weight rate, not a packing certificate.
use super::ExpandedVarId;
use super::routing::{Exit, Routing};
use metatorio_core::dual_var::role as port;
use metatorio_core::expand::launch::batch_port;
use metatorio_core::resource::{FlowView, Resource};
use metatorio_data::store::PrototypeStore;
use metatorio_factorio_candidates::lifts::{classes, freight};
use metatorio_factorio_output::{FlowChannel, ResourceTransfer};
use metatorio_factorio_project::RuntimeError;
use metatorio_production::BalanceModel;
use metatorio_solver::{AIndexSet, Sparse};

/// The catalogue defines the eligible grades. Only actual physical columns
/// at this site produce them. Pending route pricing can start with no cargo.
pub(super) fn lower(
    store: &PrototypeStore,
    problem: &mut BalanceModel<Resource, ExpandedVarId>,
    sites: AIndexSet<Resource>,
    routing: &mut Routing,
    mut record: Option<&mut Vec<(ExpandedVarId, ResourceTransfer)>>,
    mut next: impl FnMut() -> ExpandedVarId,
) -> Result<bool, RuntimeError> {
    let mut active = false;
    let mut grades = [None, None];
    for port in sites {
        super::check_solve_cancelled()?;
        let weight = port.flow().is::<port::RocketWeightCapacity>();
        let values = grades[usize::from(weight)].get_or_insert_with(|| classes(store, weight));
        if values.is_empty() {
            continue;
        }
        active = true;
        let mut emit = |coefficients: Sparse<Resource>| {
            for key in coefficients.keys().filter(|k| k.flow().internal()) {
                problem.exact_balance.insert(key.clone());
            }
            let id = next();
            problem
                .activities
                .activity(id, 0., coefficients)
                .expect("unique conversion id");
            id
        };
        let exit = routing.terminal(
            &mut problem.target,
            &port,
            1.,
            problem.strict_sink,
            &mut emit,
        );
        let mut note = |id, from, to| {
            if let Some(entries) = &mut record {
                entries.push((
                    id,
                    ResourceTransfer {
                        from: port.resource(),
                        to: port.resource(),
                        from_channel: from,
                        to_channel: to,
                        amount: 1.,
                        heat: None,
                    },
                ));
            }
        };
        let mut previous = None;
        for &size in values.iter() {
            let batch = port.at_site(batch_port(weight, size));
            // An allocation has no public output. Actual purchases and
            // explicitly permitted imports are its only backing.
            let assign = emit([(batch.clone(), 1.)].into_iter().collect());
            note(assign, FlowChannel::Shared, FlowChannel::Batch(size));
            if weight && port.location().is_some() {
                let load = port.at_site(freight(size));
                // Every freight coordinate is exact. Summing them cancels
                // downgrades, so total entry equals total eligible exports.
                let carry = emit(
                    [
                        (batch.clone(), -1.),
                        (port.clone(), -1.),
                        (load.clone(), 1.),
                    ]
                    .into_iter()
                    .collect(),
                );
                note(carry, FlowChannel::Batch(size), FlowChannel::Freight(size));
                if let Some((smaller, lower)) = previous.replace((load.clone(), size)) {
                    let step = emit([(load, -1.), (smaller, 1.)].into_iter().collect());
                    note(
                        step,
                        FlowChannel::Freight(size),
                        FlowChannel::Freight(lower),
                    );
                }
            }
            match &exit {
                Exit::Closed => {}
                Exit::Target(net) => {
                    let export = emit([(batch, -1.), (net.clone(), 1.)].into_iter().collect());
                    note(export, FlowChannel::Batch(size), FlowChannel::Outlet);
                }
                Exit::Discard => {
                    let discard = emit([(batch, -1.), (port.clone(), -1.)].into_iter().collect());
                    note(discard, FlowChannel::Batch(size), FlowChannel::Outlet);
                    routing.vent.push((discard, port.clone(), 1.));
                }
            }
        }
    }
    Ok(active)
}
