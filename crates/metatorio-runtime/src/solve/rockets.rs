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
use super::routing::{Exit, Routing};
use crate::RuntimeError;
use crate::flow::FlowKey as Key;
use metatorio_core::{
    DualVar,
    expand::{launch::batch_port, launch_capacity},
};
use metatorio_data::{RocketSiloComponent, store::PrototypeStore};
use metatorio_production::{BalanceModel, FlowSpec};
use metatorio_solver::{AIndexSet, IndexKey, Sparse};

struct Freight;

pub(crate) fn freight(capacity: f64) -> DualVar {
    DualVar::private::<Freight>(capacity.to_bits())
}
pub(crate) fn freight_capacity(key: &DualVar) -> Option<f64> {
    key.private_key::<Freight>().map(f64::from_bits)
}

fn classes(store: &PrototypeStore, weight: bool) -> Vec<f64> {
    let mut values = store
        .query::<RocketSiloComponent>()
        .filter(|(_, silo)| silo.launch_to_space_platforms == weight)
        .map(|(_, silo)| launch_capacity(store, silo))
        .filter(|v| v.is_finite() && *v > 0.)
        .collect::<Vec<_>>();
    values.sort_unstable_by(f64::total_cmp);
    values.dedup();
    values
}
pub(crate) fn lift_classes(store: &PrototypeStore) -> Vec<f64> {
    classes(store, true)
}

/// The catalogue defines the eligible grades. Only actual physical columns
/// at this site produce them. Pending route pricing can start with no cargo.
pub(super) fn lower<K: Key, R: IndexKey + Copy>(
    store: &PrototypeStore,
    problem: &mut BalanceModel<K, R>,
    sites: AIndexSet<K>,
    routing: &mut Routing<K, R>,
    mut next: impl FnMut() -> R,
) -> Result<bool, RuntimeError> {
    let mut active = false;
    let mut grades = [None, None];
    for port in sites {
        super::check_solve_cancelled()?;
        let weight = matches!(port.flow(), DualVar::RocketWeightCapacity);
        let values = grades[usize::from(weight)].get_or_insert_with(|| classes(store, weight));
        if values.is_empty() {
            continue;
        }
        active = true;
        let mut emit = |coefficients: Sparse<K>| {
            for key in coefficients.keys().filter(|k| k.flow().internal()) {
                problem.exact_balance.insert(key.clone());
            }
            let id = next();
            let old = problem.flows.insert(
                id,
                FlowSpec {
                    coefficients,
                    cost: 0.,
                    fixed: None,
                },
            );
            assert!(old.is_none());
            id
        };
        let exit = routing.terminal(
            &mut problem.target,
            &port,
            1.,
            problem.strict_sink,
            &mut emit,
        );
        let mut previous = None;
        for &size in values.iter() {
            let batch = port.at_site(batch_port(weight, size));
            // An allocation has no public output. Actual purchases and
            // explicitly permitted imports are its only backing.
            emit([(batch.clone(), 1.)].into_iter().collect());
            if weight
                && port
                    .location()
                    .is_some_and(|l| matches!(l, metatorio_core::Location::Planet(_)))
            {
                let load = port.at_site(freight(size));
                // Every freight coordinate is exact. Summing them cancels
                // downgrades, so total entry equals total eligible exports.
                emit(
                    [
                        (batch.clone(), -1.),
                        (port.clone(), -1.),
                        (load.clone(), 1.),
                    ]
                    .into_iter()
                    .collect(),
                );
                if let Some(smaller) = previous.replace(load.clone()) {
                    emit([(load, -1.), (smaller, 1.)].into_iter().collect());
                }
            }
            match &exit {
                Exit::Closed => {}
                Exit::Target(net) => {
                    emit([(batch, -1.), (net.clone(), 1.)].into_iter().collect());
                }
                Exit::Discard => {
                    let discard = emit([(batch, -1.), (port.clone(), -1.)].into_iter().collect());
                    routing.vent.push((discard, port.clone(), 1.));
                }
            }
        }
    }
    Ok(active)
}
