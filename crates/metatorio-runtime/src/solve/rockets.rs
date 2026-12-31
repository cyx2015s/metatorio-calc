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
use crate::RuntimeError;
use crate::flow::FlowKey as Key;
use metatorio_core::dual_var::role as port;
use metatorio_core::{
    DualVar,
    expand::{launch::batch_port, launch_capacity},
};
use metatorio_data::{RocketSiloComponent, store::PrototypeStore};
use metatorio_factorio_output::{BalanceTransfer, FlowChannel, ResourceTransfer};
use metatorio_production::{BalanceModel, FlowSpec};
use metatorio_solver::{AIndexSet, Sparse};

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

/// Compile one coordinate system for seeds, offers, physical expansion
/// and replay. If every batch of each unit is interchangeable and W
/// cannot be imported, all eligible weight can use W directly. Overweight
/// exports must then be zero. This is the projection of the exact model:
/// W = -sum(q_i) - H >= 0 forces both abstract draws and oversize to zero.
pub(crate) enum Lifts {
    Uniform(f64),
    Graded(Vec<f64>),
}

impl Lifts {
    pub(crate) fn compile(store: &PrototypeStore, frame: &crate::UniverseFrame) -> Self {
        let lifts = classes(store, true);
        if let [capacity] = lifts.as_slice()
            && frame.strict_source
            && !frame
                .balance_keys()
                .any(|v| v.flow.is::<port::RocketWeightCapacity>())
            && classes(store, false).len() <= 1
        {
            return Self::Uniform(*capacity);
        }
        Self::Graded(lifts)
    }

    pub(crate) fn context<'a>(
        &self,
        store: &'a PrototypeStore,
        game: &'a metatorio_core::GameState,
    ) -> metatorio_core::Context<'a> {
        let ctx = metatorio_core::Context::new(store, game);
        match self {
            Self::Uniform(_) => ctx,
            Self::Graded(_) => ctx.for_balance(),
        }
    }

    pub(crate) fn debit(&self, weight: f64) -> Debit {
        match self {
            Self::Uniform(max) if weight > *max => Debit::Blocked,
            Self::Uniform(_) => Debit::Public,
            Self::Graded(values) => values
                .get(values.partition_point(|&c| c < weight))
                .map_or(Debit::Public, |&v| Debit::Freight(v)),
        }
    }
}

struct Oversize;

#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) enum Debit {
    Public,
    Freight(f64),
    Blocked,
}

impl Debit {
    pub(crate) fn port(self) -> DualVar {
        match self {
            Self::Public => DualVar::rocket_weight(),
            Self::Freight(capacity) => freight(capacity),
            // Keep user-authored rows observable even if their value must
            // be zero. No physical producer can offer this coordinate.
            Self::Blocked => DualVar::private::<Oversize>(0),
        }
    }

    #[cfg(feature = "highs")]
    pub(crate) fn class(self) -> Option<f64> {
        match self {
            Self::Freight(v) => Some(v),
            _ => None,
        }
    }
}
pub(super) fn blocked(port: &DualVar) -> bool {
    port.private_key::<Oversize>().is_some()
}

/// The catalogue defines the eligible grades. Only actual physical columns
/// at this site produce them. Pending route pricing can start with no cargo.
pub(super) fn lower<K: Key>(
    store: &PrototypeStore,
    problem: &mut BalanceModel<K, ExpandedVarId>,
    sites: AIndexSet<K>,
    routing: &mut Routing<K>,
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
        let mut emit = |coefficients: Sparse<K>| {
            for key in coefficients.keys().filter(|k| k.flow().internal()) {
                problem.exact_balance.insert(key.clone());
            }
            let id = next();
            let old = problem
                .flows
                .insert(id, FlowSpec::variable(coefficients, 0.));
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
        let mut note = |id, from, to| {
            if let Some(entries) = &mut record {
                entries.push((
                    id,
                    ResourceTransfer {
                        location: port.location().cloned(),
                        transfer: BalanceTransfer {
                            from: port.flow().clone(),
                            to: port.flow().clone(),
                            from_channel: from,
                            to_channel: to,
                            amount: 1.,

                            heat: None,
                        },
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
            if weight
                && port
                    .location()
                    .is_some_and(|l| matches!(l, metatorio_core::Location::Planet(_)))
            {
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
